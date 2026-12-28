//! The Virtualization backend's whole lifecycle, through the `Emulator` facade, against a fake `vz-helper`: no Mac
//! needed. This binary is its own fake (see `fake_helper.rs`): copied as `vz-helper` it acts as the helper; run by
//! cargo it runs the tests below one at a time (they steer the fake through environment variables).

mod fake_helper;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use macos_emulator_core::backend::vz::config::VzConfig;
use macos_emulator_core::backend::vz::{VzBackend, CLEAN_SNAPSHOT, INSTALLED_SNAPSHOT};
use macos_emulator_core::backend::{
    Backend, InputEvent, KeyPress, PointerAction, PointerButton, StopOptions, VmExit,
};
use macos_emulator_core::{
    BackendKind, Device, DeviceSpec, DeviceState, DeviceStore, Emulator, ImageRef,
};
use serde_json::Value;
use tungstenite::Message;

fn main() {
    let mut args = std::env::args();
    let argv0 = args.next().unwrap_or_default();
    let stem = Path::new(&argv0)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rest: Vec<String> = args.collect();
    if stem.starts_with("vz-helper") {
        return fake_helper::main(rest);
    }

    type Test = (&'static str, fn());
    let tests: &[Test] = &[
        ("install_and_full_lifecycle", install_and_full_lifecycle),
        ("desktop_restore_and_boot", desktop_restore_and_boot),
        ("desktop_folder_grants", desktop_folder_grants),
        ("live_restore_rechecks_folder", live_restore_rechecks_folder),
        ("invalid_and_stale_folders", invalid_and_stale_folders),
        #[cfg(unix)]
        (
            "folder_replaced_during_confirmation",
            folder_replaced_during_confirmation,
        ),
        (
            "the_latest_macos_is_downloaded_once",
            the_latest_macos_is_downloaded_once,
        ),
        (
            "input_reaches_the_helper_as_key_codes",
            input_reaches_the_helper_as_key_codes,
        ),
        ("snapshots_live_and_stopped", snapshots_live_and_stopped),
        (
            "reset_returns_to_the_baseline",
            reset_returns_to_the_baseline,
        ),
        (
            "without_memory_saving_a_running_snapshot_is_refused",
            without_memory_saving_a_running_snapshot_is_refused,
        ),
        (
            "a_graceful_stop_escalates_to_a_force_stop",
            a_graceful_stop_escalates_to_a_force_stop,
        ),
        (
            "a_guest_that_shuts_down_is_noticed",
            a_guest_that_shuts_down_is_noticed,
        ),
        (
            "a_duplicate_has_its_own_identity_and_baseline",
            a_duplicate_has_its_own_identity_and_baseline,
        ),
        (
            "reset_on_a_duplicate_returns_to_the_duplicate_time_state",
            reset_on_a_duplicate_returns_to_the_duplicate_time_state,
        ),
        (
            "a_duplicate_that_cannot_get_an_identity_keeps_nothing",
            a_duplicate_that_cannot_get_an_identity_keeps_nothing,
        ),
        ("failures_name_the_helper", failures_name_the_helper),
        ("check_says_what_is_missing", check_says_what_is_missing),
    ];
    let filter: Option<String> = rest.iter().find(|a| !a.starts_with('-')).cloned();
    if rest.iter().any(|a| a == "--list") {
        for (name, _) in tests {
            println!("{name}: test");
        }
        return;
    }
    let mut failed = Vec::new();
    let mut ran = 0;
    for (name, test) in tests {
        if filter.as_deref().is_some_and(|f| !name.contains(f)) {
            continue;
        }
        ran += 1;
        std::env::remove_var("FAKE_VZ_SCENARIO");
        let result = std::panic::catch_unwind(test);
        std::env::remove_var("FAKE_VZ_SCENARIO");
        match result {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(*name);
            }
        }
    }
    println!(
        "\ntest result: {}. {} passed; {} failed",
        if failed.is_empty() { "ok" } else { "FAILED" },
        ran - failed.len(),
        failed.len()
    );
    if !failed.is_empty() {
        println!("failures: {failed:?}");
        std::process::exit(1);
    }
}

// ----- harness ---------------------------------------------------------------------------------------------------

fn fake_helper_path() -> &'static Path {
    static DIR: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) {
            "vz-helper.exe"
        } else {
            "vz-helper"
        };
        let path = dir.path().join(name);
        std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        (dir, path)
    })
    .1
}

struct Harness {
    tmp: tempfile::TempDir,
    emu: Emulator,
    store: DeviceStore,
}

impl Drop for Harness {
    /// No fake helper outlives its test, even a failed one.
    fn drop(&mut self) {
        for d in self.emu.list().unwrap_or_default() {
            let _ = self.emu.stop_with(&d.id, StopOptions::FORCE);
        }
    }
}

fn config(tmp: &Path) -> VzConfig {
    VzConfig {
        helper: Some(fake_helper_path().to_path_buf()),
        ipsw_dir: Some(tmp.join("ipsw")),
        start_timeout: Duration::from_secs(10),
        stop_timeout: Duration::from_secs(2),
        frame_interval: Duration::from_millis(20),
        ..Default::default()
    }
}

fn harness_with(f: impl FnOnce(&mut VzConfig)) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let store = DeviceStore::open(tmp.path()).unwrap();
    let mut cfg = config(tmp.path());
    f(&mut cfg);
    let emu = Emulator::new(store.clone(), Box::new(VzBackend::with_config(cfg)));
    Harness { tmp, emu, store }
}

fn harness() -> Harness {
    harness_with(|_| {})
}

fn spec(version: &str) -> DeviceSpec {
    let mut s = DeviceSpec::new("Fake ARM Mac", BackendKind::Vz);
    s.image = ImageRef::Recovery {
        version: version.into(),
    };
    s.cpus = 1;
    s.display.width = 800;
    s.display.height = 640;
    s
}

impl Harness {
    fn dir(&self, d: &Device) -> PathBuf {
        self.store.device_dir(&d.id).unwrap()
    }
    fn helper_log(&self, d: &Device) -> Vec<String> {
        std::fs::read_to_string(self.dir(d).join("fake-vz.log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
    /// A device made and installed from a local restore image, with its guest token written.
    fn installed(&self) -> Device {
        std::fs::create_dir_all(self.tmp.path().join("ipsw")).unwrap();
        std::fs::write(
            self.tmp
                .path()
                .join("ipsw/UniversalMac_15.2_24C101_Restore.ipsw"),
            b"ipsw",
        )
        .unwrap();
        let d = self.emu.create(spec("15.2")).unwrap();
        std::fs::write(
            self.dir(&d).join("guest-token"),
            "test-guest-token-0123456789",
        )
        .unwrap();
        self.emu.install(&d.id, &|_, _| {}).unwrap();
        d
    }
}

fn jpeg_size(b: &[u8]) -> (u32, u32) {
    assert_eq!(&b[..2], &[0xff, 0xd8], "a JPEG");
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] == 0xff && (0xc0..=0xc2).contains(&b[i + 1]) {
            let h = u32::from(u16::from_be_bytes([b[i + 5], b[i + 6]]));
            let w = u32::from(u16::from_be_bytes([b[i + 7], b[i + 8]]));
            return (w, h);
        }
        let len = usize::from(u16::from_be_bytes([b[i + 2], b[i + 3]]));
        i += 2 + len;
    }
    panic!("no start-of-frame marker");
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {what}");
}

// ----- tests -----------------------------------------------------------------------------------------------------

fn install_and_full_lifecycle() {
    let h = harness();
    let d = h.emu.create(spec("15.2")).unwrap();
    assert_eq!(d.state, DeviceState::Stopped);
    // Not installed yet: it cannot start.
    let err = h.emu.start(&d.id).unwrap_err().to_string();
    assert!(err.contains("not installed"), "{err}");
    assert_eq!(h.emu.get(&d.id).unwrap().state, DeviceState::Error);

    let tmp = harness();
    let d = tmp.installed();
    let dir = tmp.dir(&d);
    assert!(dir.join("Disk.img").is_file() && dir.join("HardwareModel").is_file());
    let names: Vec<_> = tmp
        .emu
        .snapshots(&d.id)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, [INSTALLED_SNAPSHOT]);

    assert_eq!(tmp.emu.start(&d.id).unwrap().state, DeviceState::Running);
    let rt = tmp
        .emu
        .runtime(&d.id)
        .unwrap()
        .expect("a running device has a runtime");
    assert_eq!(rt.accelerator, "vz");
    assert!(
        rt.vnc.is_none(),
        "the Virtualization framework has no RFB screen"
    );
    assert_eq!(
        (rt.applied.cpus, rt.applied.memory_mib, rt.applied.disk_gib),
        (1, 8192, 80)
    );
    assert!(rt.pid.is_some());
    // The guest channel is the helper's loopback port, with the agent behind it.
    let channel = rt.guest_channel.expect("a guest channel");
    let mut c = TcpStream::connect(("127.0.0.1", channel)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(c, r#"{{"id":1,"method":"hello","params":{{"protocol":"devicelab-guest/1","token":"test-guest-token-0123456789"}}}}"#).unwrap();
    let mut line = String::new();
    BufReader::new(c.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("devicelab-guest/1"), "{line}");

    // The screen: pictures over a loopback WebSocket with its own token.
    let ep = tmp.emu.frames(&d.id).unwrap().expect("a frames screen");
    assert_eq!(ep.host, "127.0.0.1");
    assert_eq!(ep.encodings, ["jpeg"]);
    let ws_connect = |token: Option<&str>| {
        use tungstenite::client::IntoClientRequest;
        let mut req = format!("ws://127.0.0.1:{}/screen/x?encoding=jpeg", ep.port)
            .into_client_request()
            .unwrap();
        if let Some(t) = token {
            req.headers_mut()
                .insert("authorization", format!("Bearer {t}").parse().unwrap());
        }
        let s = TcpStream::connect(("127.0.0.1", ep.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        tungstenite::client(req, s)
            .map(|(w, _)| w)
            .map_err(|e| e.to_string())
    };
    assert!(ws_connect(None).is_err());
    let mut ws = ws_connect(Some(&ep.token)).unwrap_or_else(|e| panic!("{e}"));
    let Message::Text(head) = ws.read().unwrap() else {
        panic!("header first")
    };
    let head: Value = serde_json::from_str(head.as_str()).unwrap();
    assert_eq!(
        (head["width"].clone(), head["height"].clone()),
        (800.into(), 640.into())
    );
    let Message::Binary(pic) = ws.read().unwrap() else {
        panic!("a picture")
    };
    assert_eq!(jpeg_size(&pic), (800, 640));
    // The window's seam gets the same pictures.
    let sub = tmp
        .emu
        .subscribe_frames(&d.id)
        .unwrap()
        .expect("a subscription");
    let f = sub.frames.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!((f.width, f.height), (800, 640));
    assert_eq!(tmp.emu.screen_size(&d.id).unwrap(), Some((800, 640)));

    // Live display change: the next pictures have the new size, and a size message announces it.
    assert_eq!(
        tmp.emu.set_display_live(&d.id, 1024, 768).unwrap(),
        (1024, 768)
    );
    let mut saw = false;
    for _ in 0..200 {
        match ws.read().unwrap() {
            Message::Text(t) if t.as_str().contains("\"size\"") => {
                assert!(t.as_str().contains("1024"));
                saw = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw, "a size message");
    drop((ws, sub));

    assert_eq!(tmp.emu.device_health(&d.id).unwrap(), None);
    assert_eq!(tmp.emu.stop(&d.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(tmp.emu.runtime(&d.id).unwrap(), None);
    assert!(tmp.emu.frames(&d.id).unwrap().is_none());
    assert!(
        TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], ep.port)),
            Duration::from_millis(300)
        )
        .is_err(),
        "the frames socket closed with the device"
    );

    tmp.emu.delete(&d.id).unwrap();
    assert!(!dir.join("Disk.img").exists());
    assert!(tmp.emu.list().unwrap().is_empty());
}

fn desktop_restore_and_boot() {
    let h = harness_with(|cfg| cfg.ipsw_dir = None);
    let ipsw = h.tmp.path().join("ipsw");
    std::fs::create_dir_all(&ipsw).unwrap();
    std::fs::write(ipsw.join("UniversalMac_15.2_24C101_Restore.ipsw"), b"ipsw").unwrap();
    let device = h
        .emu
        .create_prepared(spec("15.2"), &|_, _| {
            assert!(h.emu.list().unwrap().is_empty());
        })
        .unwrap();
    assert_eq!(h.emu.get(&device.id).unwrap(), device);
    assert!(h.dir(&device).join("Disk.img").is_file());
    assert!(h
        .dir(&device)
        .join("snapshots/installed/Disk.img")
        .is_file());
    assert_eq!(h.emu.start(&device.id).unwrap().state, DeviceState::Running);
    let ready = h.emu.complete_setup(&device.id).unwrap();
    assert_eq!(ready.state, DeviceState::Stopped);
    let copy = h
        .emu
        .duplicate(&device.id, "Desktop copy", &|_| {})
        .unwrap();
    assert_eq!(copy.setup, macos_emulator_core::SetupState::Done);
    assert_eq!(h.emu.start(&copy.id).unwrap().setup, ready.setup);
    h.emu.stop(&copy.id).unwrap();
}

fn the_latest_macos_is_downloaded_once() {
    let h = harness();
    let d = h.emu.create(spec("latest")).unwrap();
    let seen = Mutex::new(Vec::<(String, Option<f64>)>::new());
    h.emu
        .install(&d.id, &|stage, f| {
            seen.lock().unwrap().push((stage.to_string(), f))
        })
        .unwrap();
    let seen = seen.into_inner().unwrap();
    let stages: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
    for want in [
        "finding the newest macOS",
        "downloading macOS",
        "installing macOS",
    ] {
        assert!(stages.contains(&want), "{want} in {stages:?}");
    }
    assert!(
        seen.iter()
            .any(|(s, f)| s == "installing macOS" && *f == Some(0.5)),
        "{seen:?}"
    );
    let file = h
        .tmp
        .path()
        .join("ipsw/UniversalMac_99.0_99A1_Restore.ipsw");
    assert!(file.is_file(), "the image is kept for the next device");
    assert!(!h
        .tmp
        .path()
        .join("ipsw/UniversalMac_99.0_99A1_Restore.ipsw.part")
        .exists());

    // A second device finds it and downloads nothing.
    let d2 = h.emu.create(spec("latest")).unwrap();
    let seen2 = Mutex::new(Vec::<String>::new());
    h.emu
        .install(&d2.id, &|stage, _| {
            seen2.lock().unwrap().push(stage.to_string())
        })
        .unwrap();
    assert!(!seen2
        .into_inner()
        .unwrap()
        .iter()
        .any(|s| s == "downloading macOS"));
    // An image nobody has is refused with a sentence that names the folder.
    let d3 = h.emu.create(spec("13.6")).unwrap();
    let err = h.emu.install(&d3.id, &|_, _| {}).unwrap_err().to_string();
    assert!(
        err.contains("no restore image for macOS 13.6") && err.contains("ipsw"),
        "{err}"
    );
}

fn input_reaches_the_helper_as_key_codes() {
    let h = harness();
    let d = h.installed();
    h.emu.start(&d.id).unwrap();
    let ptr = |action, x, y| InputEvent::Pointer {
        action,
        x,
        y,
        button: PointerButton::Left,
        dx: 0,
        dy: 0,
        modifiers: vec![],
    };
    h.emu
        .send_input(&d.id, &ptr(PointerAction::Click, 10, 20))
        .unwrap();
    h.emu
        .send_input(&d.id, &ptr(PointerAction::DoubleClick, 5, 6))
        .unwrap();
    h.emu
        .send_input(
            &d.id,
            &InputEvent::Pointer {
                action: PointerAction::Scroll,
                x: 1,
                y: 2,
                button: PointerButton::Left,
                dx: 0,
                dy: 3,
                modifiers: vec![],
            },
        )
        .unwrap();
    h.emu
        .send_input(&d.id, &InputEvent::Text("Hi!".into()))
        .unwrap();
    h.emu
        .send_input(
            &d.id,
            &InputEvent::Key {
                keysym: 0x63,
                press: KeyPress::Press,
                modifiers: vec![0xffeb],
            },
        )
        .unwrap();
    let log = h.helper_log(&d).join("\n");
    assert!(
        log.contains(r#""action":"down""#) && log.contains(r#""clicks":2"#),
        "{log}"
    );
    assert!(
        log.contains(r#""cmd":"scroll""#) && log.contains(r#""dy":3"#),
        "{log}"
    );
    // "Hi!" = shift+h, i, shift+1 (key codes 4, 34, 18), then Command+C = 55 down, 8 down, 8 up, 55 up.
    assert!(
        log.contains(
            "[56,true,\"\"],[4,true,\"H\"],[4,false,\"H\"],[56,false,\"\"],[34,true,\"i\"]"
        ),
        "{log}"
    );
    assert!(
        log.contains("[55,true,\"\"],[8,true,\"c\"],[8,false,\"c\"],[55,false,\"\"]"),
        "{log}"
    );
    // A character with no key on a US keyboard goes as a characters-only stroke (code 65535).
    h.emu
        .send_input(&d.id, &InputEvent::Text("\u{e9}".into()))
        .unwrap();
    let log = std::fs::read_to_string(h.dir(&d).join("fake-vz.log")).unwrap();
    assert!(log.contains("[65535,true,\"\u{e9}\"]"), "{log}");

    // A display left over from the previous boot cannot release inputs into the new one.
    let old = h.emu.desktop_display(&d.id).unwrap().unwrap();
    let event = ptr(PointerAction::Move, 12, 15);
    (old.input)(&event).unwrap();
    h.emu.stop(&d.id).unwrap();
    h.emu.start(&d.id).unwrap();
    let current = h.emu.desktop_display(&d.id).unwrap().unwrap();
    assert!((old.input)(&event).is_err());
    (current.input)(&event).unwrap();
    h.emu.stop(&d.id).unwrap();
}

fn snapshots_live_and_stopped() {
    let h = harness();
    let d = h.installed();
    let dir = h.dir(&d);
    // Stopped: the disk only.
    h.emu.snapshot(&d.id, "off").unwrap();
    let snaps = h.emu.snapshots(&d.id).unwrap();
    assert!(snaps.iter().all(|s| !s.includes_memory));
    // Running: memory too, taken with the VM paused and resumed after.
    h.emu.start(&d.id).unwrap();
    std::fs::write(dir.join("Disk.img"), b"after boot").unwrap();
    h.emu.snapshot(&d.id, "live").unwrap();
    let log = h.helper_log(&d);
    let at = |w: &str| {
        log.iter()
            .position(|l| l == w)
            .unwrap_or_else(|| panic!("{w} in {log:?}"))
    };
    assert!(
        at("pause") < at("save_state") && at("save_state") < at("resume"),
        "{log:?}"
    );
    let live = h
        .emu
        .snapshots(&d.id)
        .unwrap()
        .into_iter()
        .find(|s| s.name == "live")
        .unwrap();
    assert!(live.includes_memory);
    assert_eq!(h.emu.get(&d.id).unwrap().state, DeviceState::Running);

    // A snapshot made while stopped cannot be restored into a running VM; a live one can, and keeps the process.
    let err = h
        .emu
        .restore_snapshot(&d.id, "off")
        .unwrap_err()
        .to_string();
    assert!(err.contains("taken while stopped"), "{err}");
    let rt = h.emu.runtime(&d.id).unwrap().unwrap();
    std::fs::write(dir.join("Disk.img"), b"scribbled").unwrap();
    h.emu.restore_snapshot(&d.id, "live").unwrap();
    assert_eq!(std::fs::read(dir.join("Disk.img")).unwrap(), b"after boot");
    assert_eq!(h.emu.runtime(&d.id).unwrap().unwrap().pid, rt.pid);
    assert_eq!(
        h.emu.runtime(&d.id).unwrap().unwrap().guest_channel,
        rt.guest_channel
    );
    assert!(h
        .helper_log(&d)
        .iter()
        .any(|l| l.starts_with("boot restore state of")));

    h.emu.stop(&d.id).unwrap();
    h.emu.restore_snapshot(&d.id, "off").unwrap();
    assert_eq!(std::fs::read(dir.join("Disk.img")).unwrap(), b"fake-disk");
    h.emu.delete_snapshot(&d.id, "live").unwrap();
    assert!(h.emu.delete_snapshot(&d.id, "live").is_err());
    assert!(h.emu.restore_snapshot(&d.id, "nope").is_err());
    assert!(h.emu.snapshot(&d.id, "bad name").is_err());
}

fn reset_returns_to_the_baseline() {
    let h = harness();
    let d = h.installed();
    let dir = h.dir(&d);
    // No clean baseline yet: the freshly installed disk.
    std::fs::write(dir.join("Disk.img"), b"person was here").unwrap();
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(std::fs::read(dir.join("Disk.img")).unwrap(), b"fake-disk");

    // With a clean snapshot taken while stopped, reset returns to it, and a running device is restarted.
    std::fs::write(dir.join("Disk.img"), b"set up").unwrap();
    h.emu.snapshot(&d.id, CLEAN_SNAPSHOT).unwrap();
    std::fs::write(dir.join("Disk.img"), b"messed up").unwrap();
    h.emu.start(&d.id).unwrap();
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Running);
    assert_eq!(std::fs::read(dir.join("Disk.img")).unwrap(), b"set up");
    assert!(h.emu.runtime(&d.id).unwrap().is_some());

    // With a clean snapshot that holds memory, a running device goes back in place.
    h.emu.snapshot(&d.id, CLEAN_SNAPSHOT).unwrap();
    let before = h.emu.runtime(&d.id).unwrap().unwrap();
    std::fs::write(dir.join("Disk.img"), b"messed up again").unwrap();
    h.emu.reset(&d.id).unwrap();
    assert_eq!(std::fs::read(dir.join("Disk.img")).unwrap(), b"set up");
    assert_eq!(
        h.emu.runtime(&d.id).unwrap().unwrap().pid,
        before.pid,
        "the same helper"
    );
}

fn a_duplicate_has_its_own_identity_and_baseline() {
    let h = harness();
    let d = h.installed();
    let src = h.dir(&d);
    std::fs::write(src.join("Disk.img"), b"set up").unwrap();
    h.emu.snapshot(&d.id, "mine").unwrap();
    let seen = std::cell::RefCell::new(Vec::new());
    let copy = h
        .emu
        .duplicate(&d.id, "Fake copy", &|f| seen.borrow_mut().push(f))
        .unwrap();
    let dst = h.dir(&copy);
    assert_eq!(copy.state, DeviceState::Stopped);
    assert_eq!(std::fs::read(dst.join("Disk.img")).unwrap(), b"set up");
    for f in ["AuxiliaryStorage", "HardwareModel", "vz.json"] {
        assert_eq!(
            std::fs::read(dst.join(f)).unwrap(),
            std::fs::read(src.join(f)).unwrap(),
            "{f}"
        );
    }
    // A fresh machine identifier from the helper, not the source's.
    let (id_src, id_dst) = (
        std::fs::read(src.join("MachineIdentifier")).unwrap(),
        std::fs::read(dst.join("MachineIdentifier")).unwrap(),
    );
    assert!(!id_dst.is_empty());
    assert_ne!(id_dst, id_src, "two copies must not share an identifier");
    assert!(!dst.join("config.json").exists(), "a new NAT address");
    // None of the source's snapshots, but its own `clean` baseline.
    let names: Vec<_> = h
        .emu
        .snapshots(&copy.id)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, [CLEAN_SNAPSHOT]);
    assert_eq!(
        h.emu.snapshots(&d.id).unwrap().len(),
        2,
        "the source keeps its own"
    );
    assert_eq!(seen.borrow().last(), Some(&1.0));
    // Each copy gets its own identifier.
    let other = h.emu.duplicate(&d.id, "Another", &|_| {}).unwrap();
    assert_ne!(
        std::fs::read(h.dir(&other).join("MachineIdentifier")).unwrap(),
        id_dst
    );
    // The copy and the source are independent.
    std::fs::write(dst.join("Disk.img"), b"changed").unwrap();
    assert_eq!(std::fs::read(src.join("Disk.img")).unwrap(), b"set up");
}

fn reset_on_a_duplicate_returns_to_the_duplicate_time_state() {
    let h = harness();
    let d = h.installed();
    std::fs::write(h.dir(&d).join("Disk.img"), b"set up").unwrap();
    let copy = h.emu.duplicate(&d.id, "Copy", &|_| {}).unwrap();
    let dir = h.dir(&copy);
    // The source moves on and so does the copy; reset undoes only the copy's changes, back to duplicate time (not
    // to the freshly installed disk, which is what a device with no baseline falls back to).
    std::fs::write(h.dir(&d).join("Disk.img"), b"source moved on").unwrap();
    std::fs::write(dir.join("Disk.img"), b"copy messed up").unwrap();
    assert_eq!(h.emu.reset(&copy.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(std::fs::read(dir.join("Disk.img")).unwrap(), b"set up");
    // And a running copy is restarted on it.
    std::fs::write(dir.join("Disk.img"), b"messed up again").unwrap();
    h.emu.start(&copy.id).unwrap();
    assert_eq!(h.emu.reset(&copy.id).unwrap().state, DeviceState::Running);
    assert_eq!(std::fs::read(dir.join("Disk.img")).unwrap(), b"set up");
    h.emu.stop(&copy.id).unwrap();
}

fn a_duplicate_that_cannot_get_an_identity_keeps_nothing() {
    let h = harness();
    let d = h.installed();
    std::env::set_var("FAKE_VZ_SCENARIO", "machine_id_fails");
    let err = h.emu.duplicate(&d.id, "Broken", &|_| {}).unwrap_err();
    assert!(err.to_string().contains("machine identifier"), "{err}");
    assert_eq!(h.emu.list().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_dir(h.tmp.path().join("devices"))
            .unwrap()
            .count(),
        1,
        "no half-made directory"
    );
}

fn without_memory_saving_a_running_snapshot_is_refused() {
    std::env::set_var("FAKE_VZ_SCENARIO", "no_save_restore");
    let h = harness();
    assert_eq!(h.emu.check().live_snapshots, Some(false));
    let d = h.installed();
    h.emu.start(&d.id).unwrap();
    let err = h.emu.snapshot(&d.id, "x").unwrap_err().to_string();
    assert!(err.contains("cannot save a running VM's memory"), "{err}");
    assert_eq!(h.emu.get(&d.id).unwrap().state, DeviceState::Running);
    let rt = h.emu.runtime(&d.id).unwrap().unwrap();
    assert!(rt
        .notes
        .iter()
        .any(|n| n.contains("snapshots need the device stopped")));
    h.emu.stop(&d.id).unwrap();
    h.emu.snapshot(&d.id, "x").unwrap();
}

fn a_graceful_stop_escalates_to_a_force_stop() {
    std::env::set_var("FAKE_VZ_SCENARIO", "ignore_stop");
    let h = harness();
    let d = h.installed();
    h.emu.start(&d.id).unwrap();
    let t = Instant::now();
    h.emu
        .stop_with(
            &d.id,
            StopOptions {
                force: false,
                timeout: Some(Duration::from_millis(400)),
            },
        )
        .unwrap();
    assert!(
        t.elapsed() >= Duration::from_millis(400),
        "it waited for the guest first"
    );
    assert!(h.emu.runtime(&d.id).unwrap().is_none());

    // A helper that ignores even a forced stop is killed.
    std::env::set_var("FAKE_VZ_SCENARIO", "ignore_stop,ignore_force");
    let d2 = h.installed();
    h.emu.start(&d2.id).unwrap();
    h.emu.stop_with(&d2.id, StopOptions::FORCE).unwrap();
    assert!(h.emu.runtime(&d2.id).unwrap().is_none());
}

fn a_guest_that_shuts_down_is_noticed() {
    let h = harness();
    let d = h.installed();
    h.emu.start(&d.id).unwrap();
    // The helper exits on its own (the guest shut itself down, or crashed).
    let rt = h.emu.runtime(&d.id).unwrap().unwrap();
    kill_process(rt.pid.unwrap());
    wait_for("the helper's end to be noticed", || {
        h.emu.runtime(&d.id).unwrap().is_none()
    });
    // `runtime` noticed it; the way it ended is handed over once, by `reconcile`.
    let exit = h.emu.reconcile(&d.id).unwrap();
    assert!(matches!(exit, Some(VmExit::Crashed(_))), "{exit:?}");
    assert_eq!(h.emu.get(&d.id).unwrap().state, DeviceState::Error);
    assert_eq!(h.emu.reconcile(&d.id).unwrap(), None);
}

#[cfg(unix)]
fn kill_process(pid: u32) {
    let _ = std::process::Command::new("kill")
        .arg("-9")
        .arg(pid.to_string())
        .status();
}
#[cfg(not(unix))]
fn kill_process(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .status();
}

fn failures_name_the_helper() {
    // The helper dies while setting up: the error says so and carries the helper's own words.
    let h = harness();
    let d = h.installed();
    std::env::set_var("FAKE_VZ_SCENARIO", "exit_at_start");
    let err = h.emu.start(&d.id).unwrap_err().to_string();
    assert!(
        err.contains("vz-helper") && err.contains("cannot set up the VM"),
        "{err}"
    );
    assert_eq!(h.emu.get(&d.id).unwrap().state, DeviceState::Error);
    assert!(h.emu.runtime(&d.id).unwrap().is_none());

    // The guest does not boot: nothing is left running.
    std::env::set_var("FAKE_VZ_SCENARIO", "boot_fails");
    let err = h.emu.start(&d.id).unwrap_err().to_string();
    assert!(err.contains("the disk is locked"), "{err}");
    assert!(h.emu.runtime(&d.id).unwrap().is_none());

    // A helper that never gets ready times out.
    std::env::remove_var("FAKE_VZ_SCENARIO");
    let slow = harness_with(|c| c.start_timeout = Duration::from_millis(300));
    let d2 = slow.installed();
    std::env::set_var("FAKE_VZ_SCENARIO", "no_ready");
    let err = slow.emu.start(&d2.id).unwrap_err().to_string();
    assert!(err.contains("not ready"), "{err}");

    // The install fails: the device is not marked installed.
    std::env::set_var("FAKE_VZ_SCENARIO", "install_fails");
    let d3 = slow.emu.create(spec("15.2")).unwrap();
    let err = slow
        .emu
        .install(&d3.id, &|_, _| {})
        .unwrap_err()
        .to_string();
    assert!(err.contains("restore image is damaged"), "{err}");
    std::env::remove_var("FAKE_VZ_SCENARIO");
    assert!(slow
        .emu
        .start(&d3.id)
        .unwrap_err()
        .to_string()
        .contains("not installed"));

    // A disk image cannot be booted: it has no hardware model.
    let mut s = spec("15.2");
    s.image = ImageRef::Disk {
        path: "x.img".into(),
    };
    assert!(slow
        .emu
        .create(s)
        .unwrap_err()
        .to_string()
        .contains("restore image"));
}

fn check_says_what_is_missing() {
    let nothing = VzBackend::with_config(VzConfig {
        helper: Some(PathBuf::from("/definitely/not/here/vz-helper")),
        ..Default::default()
    });
    let c = nothing.check();
    assert!(
        c.problem.unwrap().contains("vz-helper"),
        "a missing helper is named"
    );
    for (scenario, reason) in [
        ("probe_missing_support", "Virtualization"),
        ("probe_invalid_support", "Virtualization"),
        ("probe_intel", "Apple-silicon"),
        ("probe_unavailable", "disabled"),
    ] {
        std::env::set_var("FAKE_VZ_SCENARIO", scenario);
        let backend = VzBackend::with_config(config(Path::new("/tmp")));
        let check = backend.check();
        assert!(check.problem.unwrap().contains(reason), "{scenario}");
        assert_eq!(check.live_snapshots, None);
    }
    std::env::remove_var("FAKE_VZ_SCENARIO");
    let fine = VzBackend::with_config(config(Path::new("/tmp")));
    let c = fine.check();
    assert_eq!(c.problem, None);
    assert_eq!(c.live_snapshots, Some(true));
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        let unnamed = VzBackend::with_config(VzConfig::default());
        assert!(unnamed.check().problem.unwrap().contains("Apple-silicon"));
    }
}

fn desktop_harness() -> Harness {
    let mut h = harness();
    let backend = VzBackend::with_config(config(h.tmp.path())).with_desktop_shares();
    h.emu = Emulator::new(h.store.clone(), Box::new(backend));
    h
}

fn desktop_folder_grants() {
    let h = desktop_harness();
    let d = h.installed();
    let user = tempfile::Builder::new()
        .prefix("Share space ")
        .tempdir()
        .unwrap();
    let selected = user.path().canonicalize().unwrap();
    assert!(h.emu.shared_folder(&d.id).unwrap().is_none());
    for write in [false, true] {
        let proposed = h.emu.prepare_shared_folder(&selected, write).unwrap();
        let grant = h
            .emu
            .set_shared_folder(&d.id, Some(proposed))
            .unwrap()
            .unwrap();
        assert_eq!(grant.path, selected);
        assert_eq!(grant.writable, write);
        h.emu.start(&d.id).unwrap();
        assert!(h.emu.set_shared_folder(&d.id, None).is_err());
        let mode = if write { "rw" } else { "ro" };
        let args = std::fs::read_to_string(h.dir(&d).join("fake-share")).unwrap();
        assert_eq!(args, format!("{mode} {}", selected.display()));
        assert!(h.dir(&d).join("share/INSTALL.txt").exists());
        h.emu.stop(&d.id).unwrap();
    }
    let duplicate = h.emu.duplicate(&d.id, "Private", &|_| {}).unwrap();
    assert!(h.emu.shared_folder(&duplicate.id).unwrap().is_none());
    // Headless clients never pick up the desktop's saved grant.
    let other = Emulator::new(
        h.store.clone(),
        Box::new(VzBackend::with_config(config(h.tmp.path()))),
    );
    other.start(&d.id).unwrap();
    assert_eq!(
        std::fs::read_to_string(h.dir(&d).join("fake-share")).unwrap(),
        "none"
    );
    other.stop(&d.id).unwrap();
    h.emu.snapshot(&d.id, "before").unwrap();
    h.emu.set_shared_folder(&d.id, None).unwrap();
    h.emu.restore_snapshot(&d.id, "before").unwrap();
    h.emu.start(&d.id).unwrap();
    assert_eq!(
        std::fs::read_to_string(h.dir(&d).join("fake-share")).unwrap(),
        "none"
    );
    h.emu.stop(&d.id).unwrap();
    assert!(user.path().is_dir());
}

fn invalid_and_stale_folders() {
    let h = desktop_harness();
    let d = h.installed();
    let user = tempfile::Builder::new().prefix("User").tempdir().unwrap();
    let folder = user.path().join("Personal");
    std::fs::create_dir(&folder).unwrap();
    for bad in [
        h.tmp.path(),
        h.dir(&d).as_path(),
        h.tmp.path().parent().unwrap(),
        Path::new("relative"),
    ] {
        assert!(h.emu.prepare_shared_folder(bad, false).is_err());
    }
    if let Some(base) = directories::BaseDirs::new() {
        assert!(h.emu.prepare_shared_folder(base.home_dir(), false).is_err());
    }
    let approved = h.emu.prepare_shared_folder(&folder, true).unwrap();
    h.emu.set_shared_folder(&d.id, Some(approved)).unwrap();
    std::fs::rename(&folder, user.path().join("old")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(h.tmp.path(), &folder).unwrap();
    assert!(h.emu.start(&d.id).is_err());
    assert!(h.emu.shared_folder(&d.id).unwrap().is_some());
    h.emu.set_shared_folder(&d.id, None).unwrap();
    h.emu.start(&d.id).unwrap();
    h.emu.stop(&d.id).unwrap();
}

#[cfg(unix)]
fn folder_replaced_during_confirmation() {
    let h = desktop_harness();
    let d = h.installed();
    let user = tempfile::Builder::new().prefix("User").tempdir().unwrap();
    let original = user.path().join("Original");
    let selected = user.path().join("Selected");
    std::fs::create_dir(&original).unwrap();
    std::fs::create_dir(&selected).unwrap();
    let previous = h.emu.prepare_shared_folder(&original, false).unwrap();
    let previous = h.emu.set_shared_folder(&d.id, Some(previous)).unwrap();

    // Replacing the directory at the same path must not inherit the consent.
    let pending = h.emu.prepare_shared_folder(&selected, true).unwrap();
    std::fs::rename(&selected, user.path().join("Moved")).unwrap();
    std::fs::create_dir(&selected).unwrap();
    assert!(h.emu.set_shared_folder(&d.id, Some(pending)).is_err());
    assert_eq!(h.emu.shared_folder(&d.id).unwrap(), previous);

    // Nor may a symlink redirect consent to an otherwise valid folder.
    let pending = h.emu.prepare_shared_folder(&selected, true).unwrap();
    std::fs::remove_dir(&selected).unwrap();
    std::os::unix::fs::symlink(&original, &selected).unwrap();
    assert!(h.emu.set_shared_folder(&d.id, Some(pending)).is_err());
    assert_eq!(h.emu.shared_folder(&d.id).unwrap(), previous);
}

fn live_restore_rechecks_folder() {
    let h = desktop_harness();
    let d = h.installed();
    let user = tempfile::Builder::new().prefix("User").tempdir().unwrap();
    let folder = user.path().join("Shared");
    let moved = user.path().join("Moved");
    std::fs::create_dir(&folder).unwrap();
    let approved = h.emu.prepare_shared_folder(&folder, true).unwrap();
    h.emu.set_shared_folder(&d.id, Some(approved)).unwrap();
    h.emu.start(&d.id).unwrap();
    h.emu.snapshot(&d.id, "live").unwrap();
    let disk = h.dir(&d).join("Disk.img");
    std::fs::write(&disk, b"unsaved").unwrap();

    // A stale directory or a revoked grant must leave the running VM alone.
    std::fs::rename(&folder, &moved).unwrap();
    assert!(h.emu.restore_snapshot(&d.id, "live").is_err());
    std::fs::rename(&moved, &folder).unwrap();
    let record = h.dir(&d).join("desktop-share.json");
    let grant = std::fs::read(&record).unwrap();
    std::fs::remove_file(&record).unwrap();
    assert!(h.emu.restore_snapshot(&d.id, "live").is_err());
    assert!(!h.helper_log(&d).iter().any(|line| line == "halt"));
    assert_eq!(h.emu.device_health(&d.id).unwrap(), None);
    assert_eq!(std::fs::read(&disk).unwrap(), b"unsaved");

    std::fs::write(&record, grant).unwrap();
    h.emu.restore_snapshot(&d.id, "live").unwrap();
    assert_eq!(std::fs::read(&disk).unwrap(), b"fake-disk");
    h.emu.stop(&d.id).unwrap();

    // A revocation during restore must prevent the next boot as well.
    std::env::set_var("FAKE_VZ_SCENARIO", "revoke_folder_on_halt");
    h.emu.start(&d.id).unwrap();
    assert!(h.emu.restore_snapshot(&d.id, "live").is_err());
    assert!(h.emu.runtime(&d.id).unwrap().is_none());
    assert_eq!(h.helper_log(&d).last().unwrap(), "halt");
    h.emu.stop(&d.id).unwrap();
}
