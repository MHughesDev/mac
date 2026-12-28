//! A fake `qemu-system-x86_64`: a scripted QMP server and a small RFB server, behaving like QEMU as far as the
//! backend can tell.
//!
//! - `-accel help` lists `FAKE_QEMU_ACCELS` (default `tcg`).
//! - It writes its arguments to `fake-qemu.argv` and every QMP command to `fake-qemu.log`, in its working
//!   directory (the device's), and its pid to the `-pidfile`.
//! - `FAKE_QEMU_SCENARIO` (comma-separated) changes its behaviour: `quiet_incremental` (answer incremental update requests only after input), `exit_at_start` (fail like a QEMU that cannot
//!   initialise its accelerator), `no_qmp` (never open QMP), `ignore_powerdown` (the guest ignores the power
//!   button), `ignore_quit` (only a kill ends it).
//! - `savevm`, `loadvm` and `delvm` change the snapshots in the fake disk (see `fake_img`).
//! - The RFB framebuffer has the size the VGA device asks for (`xres`, `yres`; 64x48 without them), and follows a
//!   `set_display_size` the fake guest agent receives.
//! - A `-chardev socket,id=devicelab-guest,...,server=on` is the guest channel: the fake listens on its port and
//!   answers `devicelab-guest/1` as a minimal agent holding the token in `guest-token` (`hello`, `health`,
//!   `set_display_size`, `open_url`; scenario `no_guest` leaves the channel with nobody behind it).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use macos_emulator_core::rfb::vnc_auth_response;
use serde_json::{json, Value};

use crate::fake_img::{now, FakeImage, FakeSnapshot};

/// The framebuffer of a VGA device that names no size.
pub const FB_W: u16 = 64;
pub const FB_H: u16 = 48;

struct State {
    scenario: Vec<String>,
    cpus: usize,
    memory_mib: u64,
    disk: PathBuf,
    vnc_port: u16,
    password: Mutex<Option<String>>,
    log: Mutex<fs::File>,
    unix_socket: Option<PathBuf>,
    /// The framebuffer's size now.
    fb: Mutex<(u16, u16)>,
    clipboard: Mutex<Option<String>>,
}

impl State {
    fn has(&self, s: &str) -> bool {
        self.scenario.iter().any(|x| x == s)
    }
    fn log(&self, line: &str) {
        let mut f = self.log.lock().unwrap();
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
    fn exit(&self, code: i32) -> ! {
        if let Some(p) = &self.unix_socket {
            let _ = fs::remove_file(p);
        }
        std::process::exit(code)
    }
}

fn opt<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn key<'a>(value: &'a str, k: &str) -> Option<&'a str> {
    value
        .split(',')
        .find_map(|part| part.strip_prefix(&format!("{k}=")))
}

pub fn main(args: Vec<String>) {
    if opt(&args, "-accel") == Some("help") {
        println!("Accelerators supported in QEMU binary:");
        let accels = std::env::var("FAKE_QEMU_ACCELS").unwrap_or_else(|_| "tcg".into());
        for a in accels.split(',') {
            println!("{a}");
        }
        return;
    }
    fs::write("fake-qemu.argv", serde_json::to_vec(&args).unwrap()).unwrap();
    let scenario: Vec<String> = std::env::var("FAKE_QEMU_SCENARIO")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if scenario.iter().any(|s| s == "exit_at_start") {
        eprintln!("qemu-system-x86_64: -accel kvm: failed to initialize kvm: Permission denied");
        std::process::exit(1);
    }
    if let Some(p) = opt(&args, "-pidfile") {
        fs::write(p, format!("{}\n", std::process::id())).unwrap();
    }
    if scenario.iter().any(|s| s == "no_qmp") {
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    let smp = opt(&args, "-smp").unwrap_or("cpus=1");
    let cpus = key(smp, "cpus").and_then(|n| n.parse().ok()).unwrap_or(1);
    let memory_mib = opt(&args, "-m")
        .and_then(|m| key(m, "size"))
        .and_then(|m| m.trim_end_matches('M').parse().ok())
        .unwrap_or(128);
    let disk = args
        .iter()
        .find(|a| a.starts_with("id=disk0,"))
        .and_then(|d| key(d, "file"))
        .map(PathBuf::from)
        .expect("a disk0 drive");
    let vga = args
        .iter()
        .find(|a| a.starts_with("VGA,"))
        .map(String::as_str)
        .unwrap_or("");
    let fb = (
        key(vga, "xres")
            .and_then(|v| v.parse().ok())
            .unwrap_or(FB_W),
        key(vga, "yres")
            .and_then(|v| v.parse().ok())
            .unwrap_or(FB_H),
    );
    let guest_port: Option<u16> = args
        .iter()
        .find(|a| a.contains("id=devicelab-guest"))
        .and_then(|a| key(a, "port"))
        .and_then(|p| p.parse().ok());
    let vnc = opt(&args, "-vnc").expect("-vnc");
    assert!(
        vnc.starts_with("127.0.0.1:"),
        "VNC must be on loopback: {vnc}"
    );
    let rfb = TcpListener::bind("127.0.0.1:0").unwrap();
    let qmp_arg = opt(&args, "-qmp").expect("-qmp").to_string();

    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-qemu.log")
        .unwrap();
    let unix_socket = qmp_arg
        .strip_prefix("unix:")
        .map(|v| PathBuf::from(v.split(',').next().unwrap()));
    let state = Arc::new(State {
        scenario,
        cpus,
        memory_mib,
        disk,
        vnc_port: rfb.local_addr().unwrap().port(),
        password: Mutex::new(None),
        log: Mutex::new(log),
        unix_socket: unix_socket.clone(),
        fb: Mutex::new(fb),
        clipboard: Mutex::new(None),
    });

    if let Some(marker) = std::env::var_os("FAKE_QEMU_PORT_BUSY_ONCE").map(PathBuf::from) {
        // Another process took the port between the host picking it and QEMU binding it: the first start only.
        if !marker.exists() {
            fs::write(&marker, b"busy").unwrap();
            eprintln!("qemu-system-x86_64: Failed to bind socket: Address already in use");
            std::process::exit(1);
        }
    }
    if let Some(port) = guest_port {
        let l = TcpListener::bind(("127.0.0.1", port)).expect("the guest channel port");
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let st = st.clone();
                std::thread::spawn(move || {
                    let _ = serve_guest(&st, conn);
                });
            }
        });
    }

    let st = state.clone();
    std::thread::spawn(move || {
        for conn in rfb.incoming().flatten() {
            let st = st.clone();
            std::thread::spawn(move || {
                let _ = serve_rfb(&st, conn);
            });
        }
    });

    if let Some(rest) = qmp_arg.strip_prefix("tcp:") {
        let addr = rest.split(',').next().unwrap();
        assert!(
            addr.starts_with("127.0.0.1:"),
            "QMP must be on loopback: {addr}"
        );
        let l = TcpListener::bind(addr).unwrap();
        // QEMU serves one QMP client at a time.
        for conn in l.incoming().flatten() {
            let reader = conn.try_clone().unwrap();
            let _ = serve_qmp(&state, BufReader::new(reader), conn);
        }
    } else {
        #[cfg(unix)]
        {
            let path = unix_socket.unwrap();
            let l = std::os::unix::net::UnixListener::bind(&path).unwrap();
            for conn in l.incoming().flatten() {
                let reader = conn.try_clone().unwrap();
                let _ = serve_qmp(&state, BufReader::new(reader), conn);
            }
        }
        #[cfg(not(unix))]
        panic!("unix QMP on a non-unix host: {qmp_arg}");
    }
}

fn serve_qmp<R: Read, W: Write>(st: &State, mut r: BufReader<R>, mut w: W) -> std::io::Result<()> {
    let send = |w: &mut W, v: Value| -> std::io::Result<()> {
        w.write_all(format!("{v}\r\n").as_bytes())?;
        w.flush()
    };
    send(
        &mut w,
        json!({"QMP": {"version": {"qemu": {"major": 8, "minor": 2, "micro": 0}, "package": "fake"}, "capabilities": []}}),
    )?;
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let req: Value = match serde_json::from_str(line.trim()) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let cmd = req["execute"].as_str().unwrap_or("").to_string();
        let args = req.get("arguments").cloned().unwrap_or(json!({}));
        st.log(&match cmd.as_str() {
            "human-monitor-command" => {
                format!("hmp {}", args["command-line"].as_str().unwrap_or(""))
            }
            "set_password" => format!("set_password {}", args["protocol"].as_str().unwrap_or("")),
            _ => cmd.clone(),
        });
        let ret = |v: Value| json!({"return": v, "id": id});
        let reply = match cmd.as_str() {
            "qmp_capabilities" | "cont" | "stop" | "system_reset" => ret(json!({})),
            "query-status" => ret(json!({"running": true, "status": "running"})),
            "set_password" => {
                *st.password.lock().unwrap() = args["password"].as_str().map(String::from);
                ret(json!({}))
            }
            "query-vnc" => ret(json!({
                "enabled": true, "host": "127.0.0.1", "service": st.vnc_port.to_string(),
                "family": "ipv4", "auth": "vnc", "clients": []
            })),
            "query-cpus-fast" => ret(Value::Array(
                (0..st.cpus)
                    .map(|i| json!({"cpu-index": i, "target": "x86_64"}))
                    .collect(),
            )),
            "query-memory-size-summary" => ret(json!({"base-memory": st.memory_mib * 1024 * 1024})),
            "system_powerdown" => {
                send(&mut w, ret(json!({})))?;
                if !st.has("ignore_powerdown") {
                    // The client may have gone already; the guest powers off all the same.
                    let _ = send(
                        &mut w,
                        json!({"event": "POWERDOWN", "timestamp": {"seconds": 0, "microseconds": 0}}),
                    );
                    std::thread::sleep(Duration::from_millis(200));
                    st.exit(0);
                }
                continue;
            }
            "quit" => {
                let _ = send(&mut w, ret(json!({})));
                if !st.has("ignore_quit") {
                    st.exit(0);
                }
                continue;
            }
            "human-monitor-command" => ret(Value::String(hmp(
                st,
                args["command-line"].as_str().unwrap_or(""),
            ))),
            other => {
                json!({"error": {"class": "CommandNotFound", "desc": format!("The command {other} has not been found")}, "id": id})
            }
        };
        send(&mut w, reply)?;
    }
}

fn hmp(st: &State, line: &str) -> String {
    let mut parts = line.split_whitespace();
    let (Some(cmd), Some(name)) = (parts.next(), parts.next()) else {
        return format!("unknown command: '{line}'\r\n");
    };
    let Some(mut img) = FakeImage::load(&st.disk) else {
        return "Error: the disk is not a qcow2 image\r\n".into();
    };
    let has = img.snapshots.iter().any(|s| s.name == name);
    let out = match cmd {
        "savevm" => {
            img.snapshots.retain(|s| s.name != name);
            img.snapshots.push(FakeSnapshot {
                name: name.into(),
                vm_state_size: st.memory_mib * 1024 * 1024 / 4,
                date_sec: now(),
                content: img.content.clone(),
            });
            String::new()
        }
        "loadvm" if has => String::new(),
        "loadvm" => format!("Error: Snapshot '{name}' does not exist in one or more devices\r\n"),
        "delvm" if has => {
            img.snapshots.retain(|s| s.name != name);
            String::new()
        }
        "delvm" => format!("Error: Snapshot '{name}' not found\r\n"),
        _ => format!("unknown command: '{cmd}'\r\n"),
    };
    img.save(&st.disk);
    out
}

/// RFB 3.8 with VNC Authentication against the password set over QMP; a 64x48 Raw framebuffer that is never blank.
fn serve_rfb(st: &State, mut s: TcpStream) -> std::io::Result<()> {
    s.write_all(b"RFB 003.008\n")?;
    let mut v = [0u8; 12];
    s.read_exact(&mut v)?;
    s.write_all(&[1, 2])?; // one type: VNC Authentication
    let mut t = [0u8; 1];
    s.read_exact(&mut t)?;
    let challenge: [u8; 16] = std::array::from_fn(|i| (i as u8).wrapping_mul(37).wrapping_add(11));
    s.write_all(&challenge)?;
    let mut resp = [0u8; 16];
    s.read_exact(&mut resp)?;
    let ok = st
        .password
        .lock()
        .unwrap()
        .as_deref()
        .is_some_and(|p| vnc_auth_response(p, &challenge) == resp);
    if !ok {
        let why = b"Authentication failed";
        s.write_all(&1u32.to_be_bytes())?;
        s.write_all(&(why.len() as u32).to_be_bytes())?;
        s.write_all(why)?;
        return Ok(());
    }
    s.write_all(&0u32.to_be_bytes())?;
    let mut shared = [0u8; 1];
    s.read_exact(&mut shared)?;
    let (fb_w, fb_h) = *st.fb.lock().unwrap();
    let mut init = Vec::new();
    init.extend_from_slice(&fb_w.to_be_bytes());
    init.extend_from_slice(&fb_h.to_be_bytes());
    init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    let name = b"fake";
    init.extend_from_slice(&(name.len() as u32).to_be_bytes());
    init.extend_from_slice(name);
    s.write_all(&init)?;
    // Input the client sent that the screen has not answered yet, and whether an incremental request waits.
    let mut dirty: Option<u8> = None;
    let mut waiting = false;
    // What the client asked for in SetEncodings: the guest's pointer shape (scenario `cursor`).
    let mut cursor_pending = false;
    loop {
        let mut kind = [0u8; 1];
        if s.read(&mut kind)? == 0 {
            return Ok(());
        }
        match kind[0] {
            0 => {
                let mut rest = [0u8; 19];
                s.read_exact(&mut rest)?;
            }
            2 => {
                let mut hdr = [0u8; 3];
                s.read_exact(&mut hdr)?;
                let n = u16::from_be_bytes([hdr[1], hdr[2]]) as usize;
                let mut encs = vec![0u8; n * 4];
                s.read_exact(&mut encs)?;
                let offers = |e: i32| encs.chunks_exact(4).any(|c| c == e.to_be_bytes());
                if st.has("cursor") && offers(-239) {
                    cursor_pending = true;
                }
                // The Extended Clipboard (scenario `ext_clipboard`): a server that speaks it announces its
                // capabilities (text; request, notify and provide) as soon as the client asks.
                if st.has("ext_clipboard") && offers(0xC0A1_E5CEu32 as i32) {
                    s.write_all(&ext_clipboard(
                        0x0100_0000 | 0x1000_0000 | 0x0200_0000 | 0x0800_0000 | 1,
                        &[0, 16, 0, 0],
                    ))?;
                }
            }
            3 => {
                let mut rest = [0u8; 9];
                s.read_exact(&mut rest)?;
                if rest[0] == 1 && st.has("quiet_incremental") {
                    // Incremental: nothing changed until the client sends input.
                    waiting = true;
                } else {
                    let mut msg = vec![0u8, 0, 0, 1 + u8::from(cursor_pending)];
                    let (w, h) = (fb_w, fb_h);
                    for v in [0u16, 0, w, h] {
                        msg.extend_from_slice(&v.to_be_bytes());
                    }
                    msg.extend_from_slice(&0i32.to_be_bytes());
                    msg.reserve(usize::from(w) * usize::from(h) * 4);
                    for i in 0..(usize::from(w) * usize::from(h)) {
                        msg.extend_from_slice(&[(i % 256) as u8, 0x40, 0x80, 0]);
                    }
                    if std::mem::take(&mut cursor_pending) {
                        // The pointer: a 2x1 image, hot spot (1, 0), the second pixel masked out.
                        for v in [1u16, 0, 2, 1] {
                            msg.extend_from_slice(&v.to_be_bytes());
                        }
                        msg.extend_from_slice(&(-239i32).to_be_bytes());
                        msg.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0, 0b1000_0000]);
                    }
                    // A bell first: the client must skip it.
                    s.write_all(&[2])?;
                    s.write_all(&msg)?;
                }
            }
            // SetEncodings is 2 above; KeyEvent, PointerEvent and ClientCutText, which a client may send too.
            4 => {
                let mut rest = [0u8; 7];
                s.read_exact(&mut rest)?;
                st.log(&format!(
                    "rfb key down={} sym={:#x}",
                    rest[0],
                    u32::from_be_bytes([rest[3], rest[4], rest[5], rest[6]])
                ));
                dirty = Some(rest[6]);
            }
            5 => {
                let mut rest = [0u8; 5];
                s.read_exact(&mut rest)?;
                st.log(&format!(
                    "rfb pointer buttons={:#04x} x={} y={}",
                    rest[0],
                    u16::from_be_bytes([rest[1], rest[2]]),
                    u16::from_be_bytes([rest[3], rest[4]])
                ));
                dirty = Some(rest[0]);
            }
            6 => {
                let mut hdr = [0u8; 7];
                s.read_exact(&mut hdr)?;
                let signed = i32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]);
                if signed < 0 {
                    // Extended Clipboard: the client's capabilities, or text it provides (zlib, UTF-8).
                    let mut body = vec![0u8; signed.unsigned_abs() as usize];
                    s.read_exact(&mut body)?;
                    let flags = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                    if flags & 0x0100_0000 != 0 {
                        st.log("rfb ext caps");
                    } else if flags & 0x1000_0000 != 0 {
                        let mut plain = Vec::new();
                        flate2::read::ZlibDecoder::new(&body[4..]).read_to_end(&mut plain)?;
                        let len =
                            u32::from_be_bytes([plain[0], plain[1], plain[2], plain[3]]) as usize;
                        let text = String::from_utf8_lossy(&plain[4..4 + len]);
                        let text = text.trim_end_matches('\0').replace("\r\n", "\n");
                        st.log(&format!("rfb cuttext-utf8 {text}"));
                        // The guest's clipboard echoes it back, upper-cased.
                        let up = format!("{}\0", text.to_uppercase());
                        let mut plain = (up.len() as u32).to_be_bytes().to_vec();
                        plain.extend_from_slice(up.as_bytes());
                        let mut z = flate2::write::ZlibEncoder::new(
                            Vec::new(),
                            flate2::Compression::default(),
                        );
                        z.write_all(&plain)?;
                        s.write_all(&ext_clipboard(0x1000_0001, &z.finish()?))?;
                    }
                    continue;
                }
                let n = signed as usize;
                let mut text = vec![0u8; n];
                s.read_exact(&mut text)?;
                st.log(&format!("rfb cuttext {}", String::from_utf8_lossy(&text)));
                // The guest's clipboard echoes it back, upper-cased.
                let up = text.to_ascii_uppercase();
                let mut msg = vec![3u8, 0, 0, 0];
                msg.extend_from_slice(&(up.len() as u32).to_be_bytes());
                msg.extend_from_slice(&up);
                s.write_all(&msg)?;
            }
            _ => return Ok(()),
        }
        // With `quiet_incremental`, input changes the screen: a 2x2 patch at the top-left, coloured by the input.
        if let (true, Some(shade)) = (waiting, dirty) {
            let mut msg = vec![0u8, 0, 0, 1];
            for v in [0u16, 0, 2, 2] {
                msg.extend_from_slice(&v.to_be_bytes());
            }
            msg.extend_from_slice(&0i32.to_be_bytes());
            for _ in 0..4 {
                msg.extend_from_slice(&[shade, shade, shade, 0]);
            }
            s.write_all(&msg)?;
            waiting = false;
            dirty = None;
        }
    }
}

/// A server cut-text message in the Extended Clipboard framing: negative length, then flags and payload.
fn ext_clipboard(flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut body = flags.to_be_bytes().to_vec();
    body.extend_from_slice(payload);
    let mut msg = vec![3u8, 0, 0, 0];
    msg.extend_from_slice(&(-(body.len() as i32)).to_be_bytes());
    msg.extend_from_slice(&body);
    msg
}

/// The fake guest agent behind the guest channel: `devicelab-guest/1`, JSON lines, a token in `guest-token`.
fn serve_guest(st: &State, conn: TcpStream) -> std::io::Result<()> {
    let mut w = conn.try_clone()?;
    let mut r = BufReader::new(conn);
    if st.has("no_guest") {
        // Nobody answers: read until the host goes away.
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
                *st.clipboard.lock().unwrap() = Some(params["text"].as_str().unwrap().to_owned());
                json!({"id":id, "result":{}})
            }
            ("clipboard_get", true) => {
                json!({"id":id, "result":{"text": st.clipboard.lock().unwrap().clone()}})
            }
            ("open_url", true) => match params["url"].as_str() {
                Some(u) if u.contains(':') => json!({"id": id, "result": {}}),
                _ => err("bad_params", "url"),
            },
            ("set_display_size", true) => {
                let w16 = |k: &str| params[k].as_u64().map(|v| v.min(4096) as u16);
                match (w16("width"), w16("height")) {
                    (Some(width), Some(height)) if width > 0 && height > 0 => {
                        *st.fb.lock().unwrap() = (width, height);
                        st.log(&format!("guest set_display_size {width}x{height}"));
                        json!({"id": id, "result": {"width": width, "height": height}})
                    }
                    _ => err("bad_params", "width and height"),
                }
            }
            _ => err("unknown_method", "no such method"),
        };
        writeln!(w, "{reply}")?;
        w.flush()?;
    }
}
