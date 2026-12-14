//! A fake `qemu-system-x86_64`: a scripted QMP server and a small RFB server, behaving like QEMU as far as the
//! backend can tell.
//!
//! - `-accel help` lists `FAKE_QEMU_ACCELS` (default `tcg`).
//! - It writes its arguments to `fake-qemu.argv` and every QMP command to `fake-qemu.log`, in its working
//!   directory (the device's), and its pid to the `-pidfile`.
//! - `FAKE_QEMU_SCENARIO` (comma-separated) changes its behaviour: `exit_at_start` (fail like a QEMU that cannot
//!   initialise its accelerator), `no_qmp` (never open QMP), `ignore_powerdown` (the guest ignores the power
//!   button), `ignore_quit` (only a kill ends it).
//! - `savevm`, `loadvm` and `delvm` change the snapshots in the fake disk (see `fake_img`).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use macos_emulator_core::rfb::vnc_auth_response;
use serde_json::{json, Value};

use crate::fake_img::{now, FakeImage, FakeSnapshot};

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
    });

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
    let mut init = Vec::new();
    init.extend_from_slice(&FB_W.to_be_bytes());
    init.extend_from_slice(&FB_H.to_be_bytes());
    init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    let name = b"fake";
    init.extend_from_slice(&(name.len() as u32).to_be_bytes());
    init.extend_from_slice(name);
    s.write_all(&init)?;
    // Input the client sent that the screen has not answered yet, and whether an incremental request waits.
    let mut dirty: Option<u8> = None;
    let mut waiting = false;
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
            }
            3 => {
                let mut rest = [0u8; 9];
                s.read_exact(&mut rest)?;
                if rest[0] == 1 {
                    // Incremental: nothing changed until the client sends input.
                    waiting = true;
                } else {
                    let mut msg = vec![0u8, 0, 0, 1];
                    for v in [0u16, 0, FB_W, FB_H] {
                        msg.extend_from_slice(&v.to_be_bytes());
                    }
                    msg.extend_from_slice(&0i32.to_be_bytes());
                    for i in 0..(usize::from(FB_W) * usize::from(FB_H)) {
                        msg.extend_from_slice(&[(i % 256) as u8, 0x40, 0x80, 0]);
                    }
                    // A bell first: the client must skip it.
                    s.write_all(&[2])?;
                    s.write_all(&msg)?;
                }
            }
            4 => {
                let mut rest = [0u8; 7];
                s.read_exact(&mut rest)?;
                let keysym = u32::from_be_bytes([rest[3], rest[4], rest[5], rest[6]]);
                st.log(&format!(
                    "rfb key {keysym} {}",
                    if rest[0] == 1 { "down" } else { "up" }
                ));
                dirty = Some(rest[6]);
            }
            5 => {
                let mut rest = [0u8; 5];
                s.read_exact(&mut rest)?;
                let x = u16::from_be_bytes([rest[1], rest[2]]);
                let y = u16::from_be_bytes([rest[3], rest[4]]);
                st.log(&format!("rfb pointer {x},{y} buttons {}", rest[0]));
                dirty = Some(rest[0]);
            }
            6 => {
                let mut hdr = [0u8; 7];
                s.read_exact(&mut hdr)?;
                let n = u32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]) as usize;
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
        // Input changes the screen: a 2x2 patch at the top-left, coloured by the input.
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
