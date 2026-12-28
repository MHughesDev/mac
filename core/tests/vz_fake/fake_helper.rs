//! A fake `vz-helper`: the same command line and the same JSON lines as the Swift helper (`vz-helper/README.md`),
//! with no virtual machine behind them. Used by the core's tests and the CLI's conformance runner, so the Rust
//! `vz` backend runs on Linux CI.
//!
//! - `probe`, `latest-ipsw`, `fetch`, `install` are scripted one-shots. `install` makes the bundle's files.
//!   `machine-id --out F` writes a fresh (never repeated) machine identifier to F.
//! - `run` serves the stdin protocol. `frame` answers a real JPEG of the screen's size (a gradient, so it is never
//!   blank); `pointer`, `scroll`, `key` and `keys` are appended to `fake-vz.log` in the bundle; `display` resizes;
//!   `save_state` writes a small file while paused; `boot {restore}` fails when the state file is missing.
//! - The guest channel is a loopback listener with a minimal `devicelab-guest/1` agent behind it (token in the
//!   bundle's `guest-token`: `hello`, `health`, `set_display_size`).
//! - `FAKE_VZ_SCENARIO` (comma separated): `no_save_restore` (the probe and `ready` say memory cannot be saved),
//!   `install_fails`, `machine_id_fails`, `exit_at_start`, `no_ready`, `boot_fails`, `ignore_stop` (a graceful
//!   stop does nothing), `ignore_force` (only a kill ends it), `no_guest` (nobody answers on the guest channel),
//!   `revoke_folder_on_halt` (the host removes the desktop grant during a live restore).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};

fn scenario(name: &str) -> bool {
    std::env::var("FAKE_VZ_SCENARIO")
        .unwrap_or_default()
        .split(',')
        .any(|s| s == name)
}

fn opt<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn num(args: &[String], flag: &str, default: u64) -> u64 {
    opt(args, flag)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn say(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

pub fn main(args: Vec<String>) {
    match args.first().map(String::as_str) {
        Some("--version") => println!("fake"),
        Some("probe") if scenario("probe_missing_support") => say(json!({"arm64": true})),
        Some("probe") if scenario("probe_invalid_support") => {
            say(json!({"arm64": true, "virtualization": "false"}))
        }
        Some("probe") if scenario("probe_intel") => {
            say(json!({"arm64": false, "virtualization": true}))
        }
        Some("probe") if scenario("probe_unavailable") => {
            say(json!({"arm64": true, "virtualization": false, "reason": "disabled"}))
        }
        Some("probe") => say(json!({
            "version": "fake", "macos": "15.0", "arm64": true, "virtualization": true,
            "save_restore": !scenario("no_save_restore"),
        })),
        Some("latest-ipsw") => say(json!({
            "url": "https://example.invalid/UniversalMac_99.0_99A1_Restore.ipsw",
            "build": "99A1", "os_version": "99.0",
        })),
        Some("fetch") => {
            let out = opt(&args, "--out").expect("--out");
            say(json!({"progress": 0.5}));
            fs::write(out, b"fake ipsw").unwrap();
            say(json!({"progress": 1.0}));
            say(json!({"done": true}));
        }
        Some("install") => install(&args),
        Some("machine-id") => machine_id(&args),
        Some("run") => run(&args),
        _ => {
            eprintln!("fake vz-helper: unknown command");
            std::process::exit(2);
        }
    }
}

/// A fresh machine identifier at `--out` (never the same twice, as the real one's random bytes are not).
fn machine_id(args: &[String]) {
    if scenario("machine_id_fails") {
        say(json!({"error": "could not write the machine identifier"}));
        std::process::exit(1);
    }
    let out = opt(args, "--out").expect("--out");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    fs::write(out, format!("fake-id-{}-{nanos}", std::process::id())).unwrap();
    say(json!({"done": true}));
}

fn install(args: &[String]) {
    if scenario("install_fails") {
        say(json!({"error": "macOS installation failed: the restore image is damaged"}));
        std::process::exit(1);
    }
    let bundle = PathBuf::from(opt(args, "--bundle").expect("--bundle"));
    let ipsw = opt(args, "--ipsw").expect("--ipsw");
    assert!(fs::metadata(ipsw).is_ok(), "the restore image exists");
    fs::create_dir_all(&bundle).unwrap();
    for (f, body) in [
        ("Disk.img", &b"fake-disk"[..]),
        ("AuxiliaryStorage", b"fake-aux"),
        ("HardwareModel", b"fake-model"),
        ("MachineIdentifier", b"fake-id"),
    ] {
        fs::write(bundle.join(f), body).unwrap();
    }
    fs::write(
        bundle.join("config.json"),
        json!({"mac_address": "02:00:00:00:00:01"}).to_string(),
    )
    .unwrap();
    say(json!({"os_version": "99.0.0", "build": "99A1"}));
    for p in [0.25, 0.5, 1.0] {
        say(json!({"progress": p}));
    }
    say(json!({"done": true}));
}

#[derive(Clone, Copy, PartialEq)]
enum Vm {
    Off,
    Running,
    Paused,
}

struct State {
    vm: Vm,
    width: u32,
    height: u32,
    cpus: u64,
    memory_mib: u64,
    jpeg: Option<((u32, u32), Vec<u8>)>,
}

fn run(args: &[String]) {
    if scenario("exit_at_start") {
        eprintln!("fake vz-helper: cannot set up the VM");
        std::process::exit(1);
    }
    let bundle = PathBuf::from(opt(args, "--bundle").expect("--bundle"));
    assert!(bundle.join("Disk.img").is_file(), "an installed bundle");
    let state = Arc::new(Mutex::new(State {
        vm: Vm::Off,
        width: num(args, "--width", 1920) as u32,
        height: num(args, "--height", 1080) as u32,
        cpus: num(args, "--cpus", 4),
        memory_mib: num(args, "--memory-mb", 8192),
        jpeg: None,
    }));
    let guest = TcpListener::bind("127.0.0.1:0").unwrap();
    let guest_port = guest.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let clipboard = Arc::new(Mutex::new(None));
        for c in guest.incoming().flatten() {
            let clipboard = clipboard.clone();
            std::thread::spawn(move || {
                let _ = serve_guest(c, &clipboard);
            });
        }
    });
    if scenario("no_ready") {
        std::thread::sleep(Duration::from_secs(600));
    }
    let mode = opt(args, "--user-share-mode");
    let setting = match (mode, opt(args, "--user-share")) {
        (Some(m), Some(path)) if matches!(m, "ro" | "rw") => {
            assert!(std::path::Path::new(path).is_dir());
            format!("{m} {path}")
        }
        (None, None) => "none".to_string(),
        _ => panic!("invalid user share flags"),
    };
    fs::write(bundle.join("fake-share"), setting).unwrap();
    say(json!({
        "user_share_mode": mode,
        "event": "ready", "version": "fake", "guest_port": guest_port,
        "save_restore": !scenario("no_save_restore"),
    }));
    let log = |line: &str| {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(bundle.join("fake-vz.log"))
            .unwrap();
        let _ = writeln!(f, "{line}");
    };
    let stdin = std::io::stdin();
    for line in BufReader::new(stdin.lock()).lines().map_while(|l| l.ok()) {
        let Ok(Value::Object(req)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let cmd = req
            .get("cmd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut st = state.lock().unwrap();
        let ok = |extra: Value| {
            let mut m: Map<String, Value> = extra.as_object().cloned().unwrap_or_default();
            m.insert("id".into(), id.clone());
            m.insert("ok".into(), json!(true));
            say(Value::Object(m));
        };
        let fail = |code: &str, msg: &str| {
            say(json!({"id": id, "ok": false, "error": msg, "code": code}));
        };
        match cmd.as_str() {
            "boot" => {
                if scenario("boot_fails") {
                    fail("failed", "the VM did not start: the disk is locked");
                    continue;
                }
                if let Some(path) = req.get("restore").and_then(Value::as_str) {
                    if !std::path::Path::new(path).is_file() {
                        fail("failed", "the saved state is missing");
                        continue;
                    }
                    log(&format!(
                        "boot restore {}",
                        fs::read_to_string(path).unwrap_or_default()
                    ));
                } else {
                    log("boot");
                }
                st.vm = Vm::Running;
                ok(
                    json!({"cpus": st.cpus, "memory_mib": st.memory_mib, "width": st.width, "height": st.height}),
                );
            }
            "halt" => {
                st.vm = Vm::Off;
                log("halt");
                if scenario("revoke_folder_on_halt") {
                    fs::remove_file(bundle.join("desktop-share.json")).unwrap();
                }
                ok(json!({}));
            }
            "pause" if st.vm == Vm::Running => {
                st.vm = Vm::Paused;
                log("pause");
                ok(json!({}));
            }
            "resume" if st.vm == Vm::Paused => {
                st.vm = Vm::Running;
                log("resume");
                ok(json!({}));
            }
            "pause" | "resume" => fail("busy", "the VM is not in a state that allows that"),
            "save_state" => {
                let path = req["path"].as_str().unwrap_or("");
                if st.vm != Vm::Paused {
                    fail("busy", "the VM must be paused to save its state");
                } else {
                    fs::write(path, format!("state of {}x{}", st.width, st.height)).unwrap();
                    log("save_state");
                    ok(json!({}));
                }
            }
            "state" => ok(json!({"state": match st.vm {
                Vm::Off => "stopped", Vm::Running => "running", Vm::Paused => "paused" }})),
            "frame" => {
                if st.vm == Vm::Off {
                    fail("busy", "the VM is not running");
                    continue;
                }
                let full = (st.width, st.height);
                let max = req.get("max_width").and_then(Value::as_u64).unwrap_or(0) as u32;
                let (w, h) = if max > 0 && max < full.0 {
                    (
                        max,
                        ((u64::from(full.1) * u64::from(max)) / u64::from(full.0)).max(1) as u32,
                    )
                } else {
                    full
                };
                if st.jpeg.as_ref().map(|j| j.0) != Some((w, h)) {
                    st.jpeg = Some(((w, h), make_jpeg(w, h)));
                }
                let bytes = st.jpeg.as_ref().unwrap().1.clone();
                let mut out = std::io::stdout().lock();
                let head = json!({"id": id, "ok": true, "width": w, "height": h, "format": "jpeg", "bytes": bytes.len()});
                let _ = writeln!(out, "{head}");
                let _ = out.write_all(&bytes);
                let _ = out.flush();
            }
            "pointer" | "scroll" | "key" | "keys" => {
                if st.vm == Vm::Off {
                    fail("busy", "the VM is not running");
                    continue;
                }
                let mut line = req.clone();
                line.remove("id");
                log(&Value::Object(line).to_string());
                ok(json!({}));
            }
            "display" => {
                let (w, h) = (
                    req["width"].as_u64().unwrap_or(0),
                    req["height"].as_u64().unwrap_or(0),
                );
                if !(640..=8192).contains(&w) || !(480..=8192).contains(&h) {
                    fail("bad_request", "unsupported display size");
                } else {
                    st.width = w as u32;
                    st.height = h as u32;
                    st.jpeg = None;
                    ok(json!({"width": w, "height": h}));
                }
            }
            "stop" => {
                let force = req.get("force").and_then(Value::as_bool).unwrap_or(false);
                ok(json!({}));
                if (force && !scenario("ignore_force")) || (!force && !scenario("ignore_stop")) {
                    say(json!({"event": "state", "state": "stopped"}));
                    std::thread::sleep(Duration::from_millis(100));
                    std::process::exit(0);
                }
            }
            "show" => ok(json!({})),
            "quit" => {
                ok(json!({}));
                std::process::exit(0);
            }
            other => fail("unknown_command", &format!("unknown command {other}")),
        }
    }
    // The emulator went away: the VM goes with it.
}

fn make_jpeg(w: u32, h: u32) -> Vec<u8> {
    let (w16, h16) = (w.min(65535) as u16, h.min(65535) as u16);
    let mut pixels = Vec::with_capacity(usize::from(w16) * usize::from(h16) * 3);
    for y in 0..h16 {
        for x in 0..w16 {
            pixels.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, 0x80]);
        }
    }
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 60)
        .encode(&pixels, w16, h16, jpeg_encoder::ColorType::Rgb)
        .expect("a JPEG");
    out
}

fn serve_guest(conn: TcpStream, clipboard: &Mutex<Option<String>>) -> std::io::Result<()> {
    let mut w = conn.try_clone()?;
    let mut r = BufReader::new(conn);
    if scenario("no_guest") {
        let mut sink = Vec::new();
        r.read_to_end(&mut sink)?;
        return Ok(());
    }
    let token = fs::read_to_string("guest-token")
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut authed = false;
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req["method"].as_str().unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(json!({}));
        let err =
            |code: &str, msg: &str| json!({"id": id, "error": {"code": code, "message": msg}});
        let reply = match (method, authed) {
            ("hello", false) => {
                if params["token"].as_str() != Some(token.as_str()) || token.is_empty() {
                    let _ = writeln!(w, "{}", err("unauthorized", "wrong token"));
                    return Ok(());
                }
                authed = true;
                json!({"id": id, "result": {
                    "protocol": "devicelab-guest/1",
                    "guest": {"name": "devicelab-guest-agent", "version": "fake"},
                    "capabilities": ["open_url", "set_display_size", "clipboard_get", "clipboard_set"]}})
            }
            ("hello", true) => err("bad_params", "already said hello"),
            (_, false) => err("unauthorized", "say hello first"),
            ("health", true) => json!({"id": id, "result": {"ok": true}}),
            ("clipboard_set", true) => {
                *clipboard.lock().unwrap() = Some(params["text"].as_str().unwrap().to_owned());
                json!({"id":id, "result":{}})
            }
            ("clipboard_get", true) => {
                json!({"id":id, "result":{"text": clipboard.lock().unwrap().clone()}})
            }
            ("open_url", true) => match params["url"].as_str() {
                Some(u) if u.contains(':') => json!({"id": id, "result": {}}),
                _ => err("bad_params", "url"),
            },
            _ => err("unknown_method", "no such method"),
        };
        writeln!(w, "{reply}")?;
        w.flush()?;
    }
}
