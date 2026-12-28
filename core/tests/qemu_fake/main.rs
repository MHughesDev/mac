//! The QEMU backend's whole lifecycle, through the `Emulator` facade, against a fake QEMU: no QEMU needed.
//!
//! This binary is its own fake. Run by cargo, it copies itself into a temporary directory as
//! `qemu-system-x86_64` and `qemu-img` and runs the tests below with the backend pointed at that directory; run under
//! one of those names, it acts as that program (`fake_system`, `fake_img`). The tests run one at a time, since they
//! steer the fake through environment variables its processes inherit.

#[path = "../common/mod.rs"]
mod common;
mod fake_img;
mod fake_system;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use macos_emulator_core::backend::qemu::config::{exe_name, Firmware, QemuConfig};
use macos_emulator_core::backend::qemu::{QemuBackend, CLEAN_SNAPSHOT};
use macos_emulator_core::macos::diskimage::read_fat_image;
use macos_emulator_core::macos::osk::MemoryOskStore;
use macos_emulator_core::macos::secret::Secret;
use macos_emulator_core::macos::setup::SetupState;
use macos_emulator_core::macos::smbios::Smbios;
use macos_emulator_core::macos::ProvisionConfig;
use macos_emulator_core::rfb::{Rect, RfbClient};
use macos_emulator_core::GuestProbe;
use macos_emulator_core::{
    BackendKind, Device, DeviceSpec, DeviceState, DeviceStore, DisplayEvent, DisplaySession,
    Emulator, Error, ImageRef,
};

use common::fixtures::{FakeApple, FakeGithub};
use fake_img::FakeImage;

fn main() {
    let mut args = std::env::args();
    let argv0 = args.next().unwrap_or_default();
    let stem = Path::new(&argv0)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rest: Vec<String> = args.collect();
    if stem.starts_with("qemu-system") {
        return fake_system::main(rest);
    }
    if stem.starts_with("qemu-img") {
        return fake_img::main(rest);
    }

    type Test = (&'static str, fn());
    let tests: &[Test] = &[
        ("full_lifecycle", full_lifecycle),
        (
            "display_session_streams_and_forwards_input",
            display_session_streams_and_forwards_input,
        ),
        (
            "display_session_speaks_utf8_clipboard_and_cursor",
            display_session_speaks_utf8_clipboard_and_cursor,
        ),
        (
            "stop_escalates_to_quit_then_kill",
            stop_escalates_to_quit_then_kill,
        ),
        (
            "a_failed_start_reports_qemu_and_leaves_error",
            a_failed_start_reports_qemu_and_leaves_error,
        ),
        (
            "qmp_that_never_opens_times_out",
            qmp_that_never_opens_times_out,
        ),
        (
            "create_builds_the_files_that_make_the_disks_a_mac",
            create_builds_the_files_that_make_the_disks_a_mac,
        ),
        (
            "start_needs_the_osk_and_gives_qemu_the_identity",
            start_needs_the_osk_and_gives_qemu_the_identity,
        ),
        (
            "setup_goes_required_in_progress_done_and_takes_the_clean_baseline",
            setup_goes_required_in_progress_done_and_takes_the_clean_baseline,
        ),
        (
            "the_person_can_complete_setup_without_the_agent",
            the_person_can_complete_setup_without_the_agent,
        ),
        (
            "reset_before_setup_is_done_starts_over",
            reset_before_setup_is_done_starts_over,
        ),
        (
            "a_disk_image_device_needs_no_setup",
            a_disk_image_device_needs_no_setup,
        ),
        (
            "downloading_recovery_ahead_of_time_is_reused",
            downloading_recovery_ahead_of_time_is_reused,
        ),
        (
            "a_failed_download_keeps_no_device",
            a_failed_download_keeps_no_device,
        ),
        (
            "reset_returns_to_the_clean_snapshot",
            reset_returns_to_the_clean_snapshot,
        ),
        ("cpus_are_clamped_to_the_host", cpus_are_clamped_to_the_host),
        (
            "quarantined_devices_restart_or_reset",
            quarantined_devices_restart_or_reset,
        ),
        (
            "a_qemu_left_by_an_earlier_run_is_stopped",
            a_qemu_left_by_an_earlier_run_is_stopped,
        ),
        (
            "the_disk_grows_but_never_shrinks",
            the_disk_grows_but_never_shrinks,
        ),
        (
            "a_disk_image_becomes_a_backing_file",
            a_disk_image_becomes_a_backing_file,
        ),
        (
            "a_port_taken_before_qemu_binds_it_is_picked_again",
            a_port_taken_before_qemu_binds_it_is_picked_again,
        ),
        (
            "duplicate_makes_an_independent_full_copy",
            duplicate_makes_an_independent_full_copy,
        ),
        (
            "reset_on_a_duplicate_returns_to_the_duplicate_time_state",
            reset_on_a_duplicate_returns_to_the_duplicate_time_state,
        ),
        (
            "duplicate_flattens_an_overlay",
            duplicate_flattens_an_overlay,
        ),
        (
            "duplicate_needs_free_space_and_a_stopped_device",
            duplicate_needs_free_space_and_a_stopped_device,
        ),
        (
            "a_failed_duplicate_keeps_nothing",
            a_failed_duplicate_keeps_nothing,
        ),
        (
            "missing_qemu_is_reported_and_nothing_is_kept",
            missing_qemu_is_reported_and_nothing_is_kept,
        ),
        (
            "snapshot_names_and_unknown_snapshots",
            snapshot_names_and_unknown_snapshots,
        ),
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
        std::env::remove_var("FAKE_QEMU_SCENARIO");
        let result = std::panic::catch_unwind(test);
        std::env::remove_var("FAKE_QEMU_SCENARIO");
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

/// The directory holding the fake programs and firmware, made once per run.
fn fake_dir() -> &'static Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let me = std::env::current_exe().unwrap();
        for name in ["qemu-system-x86_64", "qemu-img"] {
            std::fs::copy(&me, dir.path().join(exe_name(name))).unwrap();
        }
        std::fs::write(dir.path().join("code.fd"), vec![0u8; 4096]).unwrap();
        std::fs::write(dir.path().join("vars.fd"), vec![0u8; 1024]).unwrap();
        std::fs::write(dir.path().join("agent.pkg"), b"AGENT-PKG-BYTES").unwrap();
        dir
    })
    .path()
}

/// The fake GitHub and Apple servers, alive for the whole run.
struct Fakes {
    github: FakeGithub,
    apple: FakeApple,
}

fn fakes() -> &'static Fakes {
    static FAKES: OnceLock<Fakes> = OnceLock::new();
    FAKES.get_or_init(|| Fakes {
        github: FakeGithub::start(),
        apple: FakeApple::start(),
    })
}

/// A key-shaped string that is not the real key.
const FAKE_OSK: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ";

fn provision() -> ProvisionConfig {
    let f = fakes();
    let dir = fake_dir();
    ProvisionConfig {
        cache_dir: None,
        manifest: f.github.manifest.clone(),
        recovery_url: f.apple.url().to_string(),
        recovery_key: Some(common::fixtures::test_key().0),
        osk: Arc::new(MemoryOskStore::with(Secret::new(FAKE_OSK))),
        agent_pkg: Some(dir.join("agent.pkg")),
        kexts: true,
        progress: None,
    }
}

fn config() -> QemuConfig {
    let dir = fake_dir();
    QemuConfig {
        qemu_dir: Some(dir.to_path_buf()),
        firmware: Some(Firmware {
            code: dir.join("code.fd"),
            vars_template: dir.join("vars.fd"),
        }),
        accel: None,
        provision: provision(),
        start_timeout: Duration::from_secs(10),
        powerdown_timeout: Duration::from_secs(2),
        quit_timeout: Duration::from_secs(2),
        ..Default::default()
    }
}

/// The guest agent, as the test plays it.
#[derive(Debug, Default)]
struct Probe(std::sync::atomic::AtomicBool);

impl GuestProbe for Probe {
    fn agent_ready(&self, _: &Device, _: &Path) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    store: DeviceStore,
    emu: Emulator,
    probe: Arc<Probe>,
}

impl Drop for Harness {
    /// No fake QEMU outlives its test, even a failed one.
    fn drop(&mut self) {
        std::env::remove_var("FAKE_QEMU_SCENARIO");
        for d in self.emu.list().unwrap_or_default() {
            if self.emu.runtime(&d.id).ok().flatten().is_some() {
                let _ = self.emu.stop(&d.id);
            }
        }
    }
}

fn harness_with(cfg: QemuConfig) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let store = DeviceStore::open(tmp.path()).unwrap();
    let probe = Arc::new(Probe::default());
    let emu = Emulator::new(store.clone(), Box::new(QemuBackend::with_config(cfg)))
        .with_guest_probe(probe.clone());
    Harness {
        _tmp: tmp,
        store,
        emu,
        probe,
    }
}

fn harness() -> Harness {
    harness_with(config())
}

fn spec() -> DeviceSpec {
    let mut s = DeviceSpec::new("Fake Mac", BackendKind::Qemu);
    s.cpus = 1;
    s
}

impl Harness {
    fn dir(&self, d: &Device) -> PathBuf {
        self.store.device_dir(&d.id).unwrap()
    }
    fn qmp_log(&self, d: &Device) -> Vec<String> {
        std::fs::read_to_string(self.dir(d).join("fake-qemu.log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
    fn tools_log(&self, d: &Device) -> String {
        std::fs::read_to_string(self.dir(d).join("fake-tools.log")).unwrap_or_default()
    }
    fn argv(&self, d: &Device) -> Vec<String> {
        serde_json::from_slice(&std::fs::read(self.dir(d).join("fake-qemu.argv")).unwrap()).unwrap()
    }
    fn disk(&self, d: &Device) -> FakeImage {
        FakeImage::load(&self.dir(d).join("disk.qcow2")).expect("a fake qcow2 disk")
    }
    fn state(&self, d: &Device) -> DeviceState {
        self.emu.get(&d.id).unwrap().state
    }
    fn setup(&self, d: &Device) -> SetupState {
        self.emu.get(&d.id).unwrap().setup
    }
    /// Plays the installer writing macOS to the system disk.
    fn install(&self, d: &Device, bytes: u64) {
        let path = self.dir(d).join("disk.qcow2");
        let mut img = FakeImage::load(&path).unwrap();
        img.actual_size = bytes;
        img.save(&path);
    }
    fn has(&self, d: &Device, file: &str) -> bool {
        self.dir(d).join(file).exists()
    }
    fn drives(&self, d: &Device) -> Vec<String> {
        arg_after(&self.argv(d), "-drive")
            .iter()
            .map(|s| s.to_string())
            .collect()
    }
}

fn all_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(root).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(all_files(&p));
        } else {
            out.push(p);
        }
    }
    out
}

fn contains(path: &Path, needle: &str) -> bool {
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).contains(needle))
        .unwrap_or(false)
}

fn scenario(s: &str) {
    std::env::set_var("FAKE_QEMU_SCENARIO", s);
}

fn arg_after<'a>(argv: &'a [String], flag: &str) -> Vec<&'a str> {
    argv.windows(2)
        .filter(|w| w[0] == flag)
        .map(|w| w[1].as_str())
        .collect()
}

// ----- tests -----------------------------------------------------------------------------------------------------

/// MAC-E9: against a server that speaks the Extended Clipboard and sends a pointer shape, the clipboard is UTF-8
/// in both directions and the cursor arrives as an event.
fn display_session_speaks_utf8_clipboard_and_cursor() {
    scenario("quiet_incremental,ext_clipboard,cursor");
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    h.emu.start(&d.id).unwrap();
    let vnc = h.emu.runtime(&d.id).unwrap().unwrap().vnc.unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let session = DisplaySession::start(&vnc, Duration::from_secs(5), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    let wait = Duration::from_secs(5);
    let mut cursor = None;
    while cursor.is_none() {
        if let DisplayEvent::Cursor {
            hot_x,
            hot_y,
            width,
            height,
            rgba,
        } = rx.recv_timeout(wait).unwrap()
        {
            cursor = Some((hot_x, hot_y, width, height, rgba));
        }
    }
    assert_eq!(
        cursor.unwrap(),
        (1, 0, 2, 1, vec![3, 2, 1, 255, 6, 5, 4, 0]),
        "BGR pixels become RGBA, the cleared mask bit transparent"
    );
    // The server's capabilities arrive on the reader thread; wait until the session has answered them.
    let start = std::time::Instant::now();
    while !session.utf8_clipboard() {
        assert!(start.elapsed() < wait, "no extended clipboard");
        std::thread::sleep(Duration::from_millis(10));
    }
    session.cut_text("caf\u{e9} \u{1f600} ok").unwrap();
    let mut heard = None;
    while let Ok(e) = rx.recv_timeout(wait) {
        if let DisplayEvent::CutText(t) = e {
            heard = Some(t);
            break;
        }
    }
    assert_eq!(heard.as_deref(), Some("CAF\u{c9} \u{1f600} OK"));
    let log = h.qmp_log(&d);
    assert!(log.iter().any(|l| l == "rfb ext caps"), "{log:?}");
    assert!(
        log.iter()
            .any(|l| l == "rfb cuttext-utf8 caf\u{e9} \u{1f600} ok"),
        "{log:?}"
    );
    session.close();
}

/// The window's screen path: a `DisplaySession` over the fake QEMU's VNC server gets the size and the first frame,
/// forwards keys, the pointer and clipboard text, hears the guest's clipboard, and ends cleanly.
fn display_session_streams_and_forwards_input() {
    scenario("quiet_incremental");
    let h = harness();
    let mut spec = spec();
    spec.display.width = 640;
    spec.display.height = 640;
    let d = h.emu.create(spec).unwrap();
    h.emu.start(&d.id).unwrap();
    let vnc = h.emu.runtime(&d.id).unwrap().unwrap().vnc.unwrap();
    let (fb_w, fb_h) = (640u16, 640u16);

    let (tx, rx) = std::sync::mpsc::channel();
    let session = DisplaySession::start(&vnc, Duration::from_secs(5), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    assert_eq!(
        session.size(),
        (fb_w, fb_h),
        "the size is known as soon as the session starts"
    );
    let wait = Duration::from_secs(5);
    assert_eq!(
        rx.recv_timeout(wait).unwrap(),
        DisplayEvent::Size {
            width: fb_w,
            height: fb_h
        }
    );
    match rx.recv_timeout(wait).unwrap() {
        DisplayEvent::Frame { rect, rgba } => {
            let full = Rect {
                x: 0,
                y: 0,
                w: fb_w,
                h: fb_h,
            };
            assert_eq!(rect, full);
            assert_eq!(rgba.len(), usize::from(rect.w) * usize::from(rect.h) * 4);
            assert!(rgba.chunks_exact(4).all(|p| p[3] == 255), "opaque");
            // The fake draws [i % 256, 0x40, 0x80] as blue, green, red: red 0x80 comes out first.
            assert_eq!(&rgba[..4], &[0x80, 0x40, 0, 255]);
            assert_eq!(&rgba[4..8], &[0x80, 0x40, 1, 255]);
        }
        other => panic!("{other:?}"),
    }

    // Input reaches QEMU, and each key changes the screen (an incremental update comes back).
    session.key(0xffeb, true).unwrap(); // Super_L: Command
    match rx.recv_timeout(wait).unwrap() {
        DisplayEvent::Frame { rect, rgba } => {
            assert_eq!(
                rect,
                Rect {
                    x: 0,
                    y: 0,
                    w: 2,
                    h: 2
                }
            );
            assert_eq!(&rgba[..4], &[0xeb, 0xeb, 0xeb, 255]);
        }
        other => panic!("{other:?}"),
    }
    session.key(0xffeb, false).unwrap();
    session.pointer(320, 200, 1).unwrap();
    // The guest's clipboard comes back, and non-Latin-1 text is replaced on the way out.
    session.cut_text("copy \u{1f600}").unwrap();
    let mut heard = None;
    while let Ok(e) = rx.recv_timeout(wait) {
        if let DisplayEvent::CutText(t) = e {
            heard = Some(t);
            break;
        }
    }
    assert_eq!(heard.as_deref(), Some("COPY ?"));
    let log = h.qmp_log(&d);
    for want in [
        "rfb key down=1 sym=0xffeb",
        "rfb key down=0 sym=0xffeb",
        "rfb pointer buttons=0x01 x=320 y=200",
        "rfb cuttext copy ?",
    ] {
        assert!(log.iter().any(|l| l == want), "{want} in {log:?}");
    }

    // Closing ends the stream with a Closed event, last.
    session.close();
    let mut last = None;
    while let Ok(e) = rx.try_recv() {
        last = Some(e);
    }
    assert!(matches!(last, Some(DisplayEvent::Closed(_))), "{last:?}");
    assert!(session.key(0x61, true).is_err(), "no input after close");

    // The VM stopping also ends a session.
    let (tx, rx) = std::sync::mpsc::channel();
    let _live = DisplaySession::start(&vnc, Duration::from_secs(5), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    h.emu.stop(&d.id).unwrap();
    let mut closed = false;
    while let Ok(e) = rx.recv_timeout(wait) {
        if matches!(e, DisplayEvent::Closed(_)) {
            closed = true;
            break;
        }
    }
    assert!(closed, "the session ends when QEMU goes away");
}

fn full_lifecycle() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    assert_eq!(d.state, DeviceState::Stopped);
    let dir = h.dir(&d);
    assert_eq!(h.disk(&d).virtual_size, 80 << 30);
    assert!(
        FakeImage::load(&dir.join("efi-vars.qcow2")).is_some(),
        "UEFI variables as qcow2"
    );
    assert_eq!(h.emu.runtime(&d.id).unwrap(), None);

    assert_eq!(h.emu.start(&d.id).unwrap().state, DeviceState::Running);
    let rt = h.emu.runtime(&d.id).unwrap().expect("runtime info");
    assert_eq!(rt.accelerator, "tcg");
    assert!(rt.slow);
    assert!(
        rt.accelerator_reason.contains("slow"),
        "{}",
        rt.accelerator_reason
    );
    assert_eq!(
        (rt.applied.cpus, rt.applied.memory_mib, rt.applied.disk_gib),
        (1, 8192, 80)
    );
    assert!(rt.pid.is_some());
    let vnc = rt.vnc.clone().unwrap();
    assert_eq!(vnc.host, "127.0.0.1");
    assert_eq!(vnc.password.len(), 8);

    // The machine QEMU was given.
    let argv = h.argv(&d);
    assert_eq!(arg_after(&argv, "-machine"), ["q35"]);
    assert_eq!(arg_after(&argv, "-accel"), ["tcg,thread=multi"]);
    assert_eq!(
        arg_after(&argv, "-vnc"),
        ["127.0.0.1:0,to=99,password=on,share=ignore"]
    );
    // The guest channel: the port the runtime info names is the one QEMU listens on, on loopback.
    let channel = rt.guest_channel.expect("a guest channel");
    assert!(
        argv.iter().any(|a| a.contains(&format!(
            "socket,id=devicelab-guest,host=127.0.0.1,port={channel},server=on"
        ))),
        "{argv:?}"
    );
    assert_eq!(
        arg_after(&argv, "-smp"),
        ["cpus=1,sockets=1,cores=1,threads=1"]
    );
    assert!(!argv.join(" ").contains("0.0.0.0"));

    // The password is set before anything reads the VNC endpoint.
    let log = h.qmp_log(&d);
    let pos = |what: &str| {
        log.iter()
            .position(|l| l == what)
            .unwrap_or_else(|| panic!("{what} in {log:?}"))
    };
    assert!(pos("set_password vnc") < pos("query-vnc"), "{log:?}");

    // The screen: the right password logs in and reads the framebuffer; a wrong one is refused.
    let t = Duration::from_secs(5);
    let mut c = RfbClient::connect(&vnc.host, vnc.port, Some(&vnc.password), t).unwrap();
    let fb = c.update(false).unwrap();
    // The fake's screen has the size the VGA device was asked for: the device's display.
    assert_eq!(
        (u32::from(fb.width), u32::from(fb.height)),
        (d.spec.display.width, d.spec.display.height)
    );
    assert!(!fb.is_blank());
    drop(c);
    assert!(RfbClient::connect(&vnc.host, vnc.port, Some("nope"), t).is_err());

    // Snapshots while running: savevm, loadvm, delvm.
    h.emu.snapshot(&d.id, "s1").unwrap();
    let snaps = h.emu.snapshots(&d.id).unwrap();
    assert_eq!(snaps.len(), 1);
    assert!(snaps[0].includes_memory);
    h.emu.restore_snapshot(&d.id, "s1").unwrap();
    h.emu.delete_snapshot(&d.id, "s1").unwrap();
    assert!(h.emu.snapshots(&d.id).unwrap().is_empty());
    let log = h.qmp_log(&d);
    for want in ["hmp savevm s1", "hmp loadvm s1", "hmp delvm s1"] {
        assert!(log.iter().any(|l| l == want), "{want} in {log:?}");
    }

    // Stop: the guest honours the power button, so QEMU is never told to quit.
    assert_eq!(h.emu.stop(&d.id).unwrap().state, DeviceState::Stopped);
    let log = h.qmp_log(&d);
    assert!(log.iter().any(|l| l == "system_powerdown"));
    assert!(!log.iter().any(|l| l == "quit"), "{log:?}");
    assert_eq!(h.emu.runtime(&d.id).unwrap(), None);
    assert!(!dir.join("runtime.json").exists());

    // Snapshots while stopped: qemu-img, disks only.
    h.emu.snapshot(&d.id, "off").unwrap();
    let snaps = h.emu.snapshots(&d.id).unwrap();
    assert!(!snaps[0].includes_memory);
    h.emu.snapshot(&d.id, "off").unwrap();
    assert_eq!(
        h.emu.snapshots(&d.id).unwrap().len(),
        1,
        "the same name replaces"
    );
    h.emu.restore_snapshot(&d.id, "off").unwrap();
    assert!(h.tools_log(&d).contains("snapshot -a off"));

    // Reset without a clean snapshot: a blank disk, snapshots gone.
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
    assert!(h.emu.snapshots(&d.id).unwrap().is_empty());

    h.emu.delete(&d.id).unwrap();
    assert!(h.emu.list().unwrap().is_empty());
}

fn stop_escalates_to_quit_then_kill() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    scenario("ignore_powerdown");
    h.emu.start(&d.id).unwrap();
    assert_eq!(h.emu.stop(&d.id).unwrap().state, DeviceState::Stopped);
    let log = h.qmp_log(&d);
    let p = log
        .iter()
        .position(|l| l == "system_powerdown")
        .expect("powerdown first");
    let q = log.iter().position(|l| l == "quit").expect("then quit");
    assert!(p < q);

    let _ = std::fs::remove_file(h.dir(&d).join("fake-qemu.log"));
    scenario("ignore_powerdown,ignore_quit");
    h.emu.start(&d.id).unwrap();
    let pid = h.emu.runtime(&d.id).unwrap().unwrap().pid.unwrap();
    assert_eq!(h.emu.stop(&d.id).unwrap().state, DeviceState::Stopped);
    assert!(h.qmp_log(&d).iter().any(|l| l == "quit"));
    assert_eq!(h.emu.runtime(&d.id).unwrap(), None, "pid {pid} was killed");
}

fn a_failed_start_reports_qemu_and_leaves_error() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    scenario("exit_at_start");
    let err = h.emu.start(&d.id).unwrap_err().to_string();
    assert!(
        err.contains("failed to initialize kvm"),
        "QEMU's own message: {err}"
    );
    assert_eq!(h.state(&d), DeviceState::Error);
    assert!(!h.dir(&d).join("runtime.json").exists());
    scenario("");
    assert_eq!(h.emu.stop(&d.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(h.emu.start(&d.id).unwrap().state, DeviceState::Running);
    h.emu.stop(&d.id).unwrap();
}

fn qmp_that_never_opens_times_out() {
    let h = harness_with(QemuConfig {
        start_timeout: Duration::from_secs(1),
        ..config()
    });
    let d = h.emu.create(spec()).unwrap();
    scenario("no_qmp");
    let err = h.emu.start(&d.id).unwrap_err().to_string();
    assert!(err.contains("QMP did not answer"), "{err}");
    assert_eq!(h.state(&d), DeviceState::Error);
    // The hung QEMU was killed with the failed start.
    let pid: u32 = std::fs::read_to_string(h.dir(&d).join("qemu.pid"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    assert!(pid == 0 || !process_alive(pid), "pid {pid} still alive");
}

fn process_alive(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        // A zombie is dead for this purpose.
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|s| !s.contains(") Z "))
            .unwrap_or(false)
    } else {
        false
    }
}

fn reset_returns_to_the_clean_snapshot() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    h.emu.start(&d.id).unwrap();
    h.emu.snapshot(&d.id, CLEAN_SNAPSHOT).unwrap();
    h.emu.snapshot(&d.id, "later").unwrap();
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Running);
    assert!(h.qmp_log(&d).iter().any(|l| l == "hmp loadvm clean"));
    assert_eq!(
        h.emu.snapshots(&d.id).unwrap().len(),
        2,
        "reset keeps the snapshots"
    );
    h.emu.stop(&d.id).unwrap();
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
    assert!(h.tools_log(&d).contains("snapshot -a clean"));
}

fn cpus_are_clamped_to_the_host() {
    let h = harness();
    let mut s = spec();
    s.cpus = 64;
    let d = h.emu.create(s).unwrap();
    h.emu.start(&d.id).unwrap();
    let host = std::thread::available_parallelism().unwrap().get() as u32;
    let rt = h.emu.runtime(&d.id).unwrap().unwrap();
    assert_eq!(rt.applied.cpus, host.min(64));
    if host < 64 {
        assert!(
            rt.notes.iter().any(|n| n.contains("64 CPUs asked for")),
            "{:?}",
            rt.notes
        );
    }
    h.emu.stop(&d.id).unwrap();
}

fn quarantined_devices_restart_or_reset() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    h.emu.start(&d.id).unwrap();
    let quarantine = || {
        let mut q = h.emu.get(&d.id).unwrap();
        q.state = DeviceState::Quarantined;
        h.store.save(&q).unwrap();
    };
    // A restart replaces the running QEMU.
    quarantine();
    let old = h.emu.runtime(&d.id).unwrap().unwrap();
    assert_eq!(h.emu.start(&d.id).unwrap().state, DeviceState::Running);
    let new = h.emu.runtime(&d.id).unwrap().unwrap();
    assert_ne!(old.pid, new.pid);
    assert_ne!(
        old.vnc.unwrap().password,
        new.vnc.unwrap().password,
        "a fresh password each start"
    );
    // A reset of a quarantined device ends stopped, with its QEMU gone.
    quarantine();
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(h.emu.runtime(&d.id).unwrap(), None);
}

fn a_qemu_left_by_an_earlier_run_is_stopped() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    h.emu.start(&d.id).unwrap();
    // A second emulator over the same data directory (as after the window was closed and opened again).
    let emu2 = Emulator::new(
        h.store.clone(),
        Box::new(QemuBackend::with_config(config())),
    );
    let rt = emu2.runtime(&d.id).unwrap().expect("sees the running VM");
    assert!(rt.vnc.is_some());
    assert!(emu2.start(&d.id).is_err(), "running already");
    assert_eq!(emu2.stop(&d.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(h.emu.runtime(&d.id).unwrap(), None);
}

fn the_disk_grows_but_never_shrinks() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    let mut grown = h.emu.get(&d.id).unwrap();
    grown.spec.disk_gib = 100;
    h.store.save(&grown).unwrap();
    h.emu.start(&d.id).unwrap();
    assert_eq!(h.emu.runtime(&d.id).unwrap().unwrap().applied.disk_gib, 100);
    assert!(h.tools_log(&d).contains("resize"));
    h.emu.stop(&d.id).unwrap();

    let mut shrunk = h.emu.get(&d.id).unwrap();
    shrunk.spec.disk_gib = 40;
    h.store.save(&shrunk).unwrap();
    let err = h.emu.start(&d.id).unwrap_err().to_string();
    assert!(err.contains("cannot shrink"), "{err}");
    assert_eq!(h.disk(&d).virtual_size, 100 << 30);
}

fn a_disk_image_becomes_a_backing_file() {
    let h = harness();
    let image = h.store.root().join("my-mac.qcow2");
    FakeImage::new(40 << 30).save(&image);
    let mut s = spec();
    s.image = ImageRef::Disk {
        path: image.clone(),
    };
    let d = h.emu.create(s).unwrap();
    let disk = h.disk(&d);
    let (backing, format) = disk.backing.expect("an overlay");
    assert_eq!(Path::new(&backing), std::fs::canonicalize(&image).unwrap());
    assert_eq!(format, "qcow2");
    assert_eq!(disk.virtual_size, 80 << 30);
    assert_eq!(
        FakeImage::load(&image).unwrap().virtual_size,
        40 << 30,
        "untouched"
    );

    FakeImage::new(200 << 30).save(&image);
    let mut s = spec();
    s.image = ImageRef::Disk { path: image };
    let err = h.emu.create(s).unwrap_err();
    assert!(matches!(err, Error::InvalidSpec(_)), "{err}");
    assert_eq!(
        h.emu.list().unwrap().len(),
        1,
        "the refused device is not kept"
    );
}

fn missing_qemu_is_reported_and_nothing_is_kept() {
    let empty = tempfile::tempdir().unwrap();
    let h = harness_with(QemuConfig {
        qemu_dir: Some(empty.path().to_path_buf()),
        ..config()
    });
    let err = h.emu.create(spec()).unwrap_err();
    assert!(matches!(err, Error::MissingTool { .. }), "{err}");
    assert!(
        err.to_string().contains("qemu-system-x86_64 was not found"),
        "{err}"
    );
    assert!(h.emu.list().unwrap().is_empty());
}

fn snapshot_names_and_unknown_snapshots() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    let err = h.emu.snapshot(&d.id, "x; quit").unwrap_err();
    assert!(matches!(err, Error::InvalidSpec(_)), "{err}");
    let err = h
        .emu
        .restore_snapshot(&d.id, "nope")
        .unwrap_err()
        .to_string();
    assert!(err.contains("no snapshot named nope"), "{err}");
    h.emu.start(&d.id).unwrap();
    let err = h
        .emu
        .delete_snapshot(&d.id, "nope")
        .unwrap_err()
        .to_string();
    assert!(err.contains("no snapshot named nope"), "{err}");
    // A disks-only snapshot cannot be loaded into a running VM.
    h.emu.stop(&d.id).unwrap();
    h.emu.snapshot(&d.id, "off").unwrap();
    h.emu.start(&d.id).unwrap();
    let err = h
        .emu
        .restore_snapshot(&d.id, "off")
        .unwrap_err()
        .to_string();
    assert!(err.contains("taken while stopped"), "{err}");
    assert_eq!(
        h.state(&d),
        DeviceState::Running,
        "snapshot errors leave the state alone"
    );
    h.emu.stop(&d.id).unwrap();
}

// ----- MAC-E3: getting macOS -------------------------------------------------------------------------------------

fn create_builds_the_files_that_make_the_disks_a_mac() {
    let h = harness();
    let d = h.emu.create_prepared(spec(), &|_, _| {}).unwrap();
    assert_eq!(d.setup, SetupState::Required);
    assert_eq!(d.spec.model.0, "MacPro7,1");
    assert_eq!(d.guest_token.expose().len(), 64);
    let dir = h.dir(&d);

    // The identity, and the same one in OpenCore's config.plist.
    let smbios: Smbios =
        serde_json::from_slice(&std::fs::read(dir.join("smbios.json")).unwrap()).unwrap();
    smbios.validate().unwrap();
    assert_eq!(smbios.model, "MacPro7,1");
    assert_eq!(
        smbios.rom_text(),
        macos_emulator_core::backend::qemu::machine::mac_address(&d.id.0),
        "the ROM is the NIC's address"
    );

    // The OpenCore disk: a qcow2 whose FAT volume has OpenCore, the drivers, the kexts and the config.
    assert!(FakeImage::load(&dir.join("opencore.qcow2")).is_some());
    let files = read_fat_image(&dir.join("opencore.qcow2.raw")).unwrap();
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    for want in [
        "EFI/BOOT/BOOTx64.efi",
        "EFI/OC/OpenCore.efi",
        "EFI/OC/Drivers/OpenRuntime.efi",
        "EFI/OC/Drivers/OpenHfsPlus.efi",
        "EFI/OC/Kexts/Lilu.kext/Contents/MacOS/Lilu",
        "EFI/OC/Kexts/RestrictEvents.kext/Contents/Info.plist",
        "EFI/OC/config.plist",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    assert!(names.iter().all(|n| !n.contains("dSYM")), "{names:?}");
    let config = &files
        .iter()
        .find(|(n, _)| n == "EFI/OC/config.plist")
        .unwrap()
        .1;
    let config = String::from_utf8_lossy(config);
    assert!(
        config.contains(&smbios.serial)
            && config.contains(&smbios.mlb)
            && config.contains(&smbios.uuid)
    );

    // The installer: an overlay on the downloaded and converted recovery image, which is cached.
    let installer = FakeImage::load(&dir.join("installer.qcow2")).expect("an installer disk");
    let (backing, format) = installer.backing.expect("an overlay");
    assert_eq!(format, "qcow2");
    assert!(
        Path::new(&backing).ends_with("cache/recovery/26/BaseSystem.qcow2"),
        "{backing}"
    );
    assert!(Path::new(&backing).is_file());
    assert!(h
        .store
        .root()
        .join("cache/recovery/26/recovery.json")
        .is_file());
    assert_eq!(
        installer.virtual_size,
        FakeImage::load(Path::new(&backing)).unwrap().virtual_size
    );

    // The provisioning disk: the package, the token, the scripts.
    assert!(FakeImage::load(&dir.join("provision.qcow2")).is_some());
    let prov = read_fat_image(&dir.join("provision.qcow2.raw")).unwrap();
    let get = |n: &str| prov.iter().find(|(p, _)| p == n).map(|(_, b)| b.clone());
    assert_eq!(get("DeviceLabGuestAgent.pkg").unwrap(), b"AGENT-PKG-BYTES");
    assert_eq!(
        get("guest-token").unwrap(),
        format!("{}\n", d.guest_token.expose()).into_bytes()
    );
    assert!(get("stage-for-first-boot.sh").is_some() && get("install-agent.command").is_some());

    // The token is on the device record and the provisioning disk, and nowhere else.
    let holders: Vec<String> = all_files(h.store.root())
        .into_iter()
        .filter(|p| contains(p, d.guest_token.expose()))
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    let mut holders = holders;
    holders.sort();
    assert_eq!(
        holders,
        ["device.json", "provision.qcow2.raw"],
        "{holders:?}"
    );

    // Each device has its own identity and token.
    let d2 = h.emu.create(spec()).unwrap();
    let smbios2: Smbios =
        serde_json::from_slice(&std::fs::read(h.dir(&d2).join("smbios.json")).unwrap()).unwrap();
    assert_ne!(smbios.serial, smbios2.serial);
    assert_ne!(smbios.uuid, smbios2.uuid);
    assert_ne!(d.guest_token, d2.guest_token);

    // Deleting removes it all.
    h.emu.delete(&d.id).unwrap();
    assert!(!dir.exists());
}

fn start_needs_the_osk_and_gives_qemu_the_identity() {
    let store = Arc::new(MemoryOskStore::new());
    let h = harness_with(QemuConfig {
        provision: ProvisionConfig {
            osk: store,
            ..provision()
        },
        ..config()
    });
    let d = h.emu.create(spec()).unwrap();
    assert!(!h.emu.osk_stored().unwrap());
    // Without the key the device stays as it was: stopped, setup required.
    let err = h.emu.start(&d.id).unwrap_err();
    assert!(matches!(err, Error::OskRequired), "{err}");
    assert_eq!(h.state(&d), DeviceState::Stopped);
    assert_eq!(h.setup(&d), SetupState::Required);
    // A key in the wrong format is refused and not stored; the message never repeats it.
    let err = h.emu.set_osk("too short to be a key").unwrap_err();
    assert!(matches!(err, Error::InvalidOsk(_)), "{err}");
    assert!(!err.to_string().contains("too short to be a key"));
    assert!(!h.emu.osk_stored().unwrap());

    h.emu.set_osk(&format!("  {FAKE_OSK}\n")).unwrap();
    assert!(h.emu.osk_stored().unwrap());
    let started = h.emu.start(&d.id).unwrap();
    assert_eq!(started.state, DeviceState::Running);
    assert_eq!(
        started.setup,
        SetupState::InProgress,
        "booting the installer starts setup"
    );

    let argv = h.argv(&d);
    let devices = arg_after(&argv, "-device");
    assert!(devices.contains(&format!("isa-applesmc,osk={FAKE_OSK}").as_str()));
    assert!(devices.contains(&"ide-hd,bus=sata.0,drive=oc0,bootindex=1"));
    assert!(devices.contains(&"ide-hd,bus=sata.2,drive=inst0,bootindex=3"));
    assert!(devices.contains(&"ide-hd,bus=sata.3,drive=prov0"));
    let smbios: Smbios =
        serde_json::from_slice(&std::fs::read(h.dir(&d).join("smbios.json")).unwrap()).unwrap();
    let sm = arg_after(&argv, "-smbios");
    assert!(
        sm[0].contains(&format!("serial={}", smbios.serial))
            && sm[0].contains("product=MacPro7,,1")
    );
    assert!(sm[1].contains(&format!("serial={}", smbios.mlb)));
    let drives = h.drives(&d);
    assert!(drives[0].starts_with("id=disk0,"));
    assert!(drives
        .iter()
        .all(|d| d.contains("format=qcow2") || d.contains("readonly=on")));

    // The key is in the keychain and QEMU's arguments, and in no file the emulator wrote.
    let leaked: Vec<PathBuf> = all_files(h.store.root())
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n != "fake-qemu.argv"))
        .filter(|p| contains(p, FAKE_OSK))
        .collect();
    assert!(leaked.is_empty(), "the OSK key was written to {leaked:?}");
    let rt = h.emu.runtime(&d.id).unwrap().unwrap();
    assert!(!format!("{rt:?}").contains(FAKE_OSK));
    h.emu.stop(&d.id).unwrap();
}

fn setup_goes_required_in_progress_done_and_takes_the_clean_baseline() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    assert_eq!(h.setup(&d), SetupState::Required);
    assert_eq!(
        h.emu.poll_setup(&d.id).unwrap(),
        SetupState::Required,
        "nothing to poll yet"
    );

    h.emu.start(&d.id).unwrap();
    assert_eq!(h.setup(&d), SetupState::InProgress);
    let st = h.emu.setup_status(&d.id).unwrap();
    assert_eq!(st.state, SetupState::InProgress);
    assert!(!st.installed_hint && !st.signals.agent_ready);
    assert_eq!(h.emu.poll_setup(&d.id).unwrap(), SetupState::InProgress);

    // The installer copies macOS: the hint turns on, but setup waits for the first boot.
    h.install(&d, 15 << 30);
    assert!(h.emu.setup_status(&d.id).unwrap().installed_hint);
    assert_eq!(h.emu.poll_setup(&d.id).unwrap(), SetupState::InProgress);
    assert_eq!(h.state(&d), DeviceState::Running);

    // The installed macOS boots and its agent answers: setup is done.
    h.probe.0.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(h.emu.poll_setup(&d.id).unwrap(), SetupState::Done);
    assert_eq!(h.setup(&d), SetupState::Done);
    assert_eq!(
        h.state(&d),
        DeviceState::Stopped,
        "stopped to take the baseline"
    );
    let snaps = h.emu.snapshots(&d.id).unwrap();
    assert_eq!(
        snaps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        [CLEAN_SNAPSHOT]
    );
    assert!(h.tools_log(&d).contains("snapshot -c clean"));
    // The installer and the disk that carried the token are gone; OpenCore stays.
    assert!(!h.has(&d, "installer.qcow2") && !h.has(&d, "provision.qcow2"));
    assert!(h.has(&d, "opencore.qcow2"));

    // From now on the machine has no installer, and reset returns to the baseline.
    h.emu.start(&d.id).unwrap();
    assert_eq!(h.setup(&d), SetupState::Done);
    assert_eq!(h.drives(&d).len(), 4);
    assert!(!h.argv(&d).join(" ").contains("installer.qcow2"));
    h.emu.stop(&d.id).unwrap();
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
    assert!(h.tools_log(&d).contains("snapshot -a clean"));
    assert_eq!(h.setup(&d), SetupState::Done);
    // A device whose setup is done is not polled.
    assert_eq!(h.emu.poll_setup(&d.id).unwrap(), SetupState::Done);
}

fn the_person_can_complete_setup_without_the_agent() {
    let h = harness();
    let d = h.emu.create_prepared(spec(), &|_, _| {}).unwrap();
    assert_eq!(h.emu.get(&d.id).unwrap(), d);
    let err = h.emu.complete_setup(&d.id).unwrap_err().to_string();
    assert!(
        err.contains("required") && err.contains("in progress"),
        "{err}"
    );
    h.emu.start(&d.id).unwrap();
    h.install(&d, 12 << 30);
    let done = h.emu.complete_setup(&d.id).unwrap();
    assert_eq!(done.setup, SetupState::Done);
    assert_eq!(done.state, DeviceState::Stopped);
    assert_eq!(h.emu.snapshots(&d.id).unwrap().len(), 1);
    assert!(!h.has(&d, "provision.qcow2"));
    let copy = h.emu.duplicate(&d.id, "Ready Mac", &|_| {}).unwrap();
    assert_eq!(copy.setup, SetupState::Done);
    assert!(h.has(&copy, "smbios.json") && h.has(&copy, "opencore.qcow2"));
    assert!(!h.has(&copy, "installer.qcow2") && !h.has(&copy, "provision.qcow2"));
    assert_eq!(h.emu.start(&copy.id).unwrap().setup, SetupState::Done);
    h.emu.stop(&copy.id).unwrap();
    assert!(
        h.emu.complete_setup(&d.id).is_err(),
        "only an in-progress setup can be completed"
    );
}

fn reset_before_setup_is_done_starts_over() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    h.emu.start(&d.id).unwrap();
    h.install(&d, 5 << 30);
    // A running reset reboots into the installer on a blank disk.
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Running);
    assert_eq!(h.setup(&d), SetupState::InProgress);
    assert!(h.has(&d, "installer.qcow2") && h.has(&d, "provision.qcow2"));
    assert_eq!(h.disk(&d).actual_size, 0, "a blank disk");
    h.emu.stop(&d.id).unwrap();
    assert_eq!(h.emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(h.setup(&d), SetupState::Required);
    assert!(h.emu.snapshots(&d.id).unwrap().is_empty());
}

fn a_disk_image_device_needs_no_setup() {
    let h = harness();
    let image = h.store.root().join("my-mac.qcow2");
    FakeImage::new(40 << 30).save(&image);
    let asks = fakes().apple.asks.load(std::sync::atomic::Ordering::SeqCst);
    let mut s = spec();
    s.image = ImageRef::Disk { path: image };
    let d = h.emu.create(s).unwrap();
    assert_eq!(d.setup, SetupState::Done);
    assert_eq!(
        fakes().apple.asks.load(std::sync::atomic::Ordering::SeqCst),
        asks,
        "nothing downloaded"
    );
    assert!(!h.has(&d, "installer.qcow2"));
    assert!(h.has(&d, "opencore.qcow2") && h.has(&d, "provision.qcow2"));
    assert_eq!(h.emu.start(&d.id).unwrap().setup, SetupState::Done);
    let argv = h.argv(&d);
    assert!(!argv.join(" ").contains("installer.qcow2"));
    assert!(
        argv.join(" ").contains("provision.qcow2"),
        "the agent can still be installed by hand"
    );
    h.emu.stop(&d.id).unwrap();
}

fn downloading_recovery_ahead_of_time_is_reused() {
    let h = harness();
    let asks = || fakes().apple.asks.load(std::sync::atomic::Ordering::SeqCst);
    let before = asks();
    h.emu.download_recovery("15").unwrap();
    assert_eq!(asks(), before + 1);
    assert!(h
        .store
        .root()
        .join("cache/recovery/15/BaseSystem.qcow2")
        .is_file());
    let mut s = spec();
    s.image = ImageRef::Recovery {
        version: "15.4".into(),
    };
    let d1 = h.emu.create(s.clone()).unwrap();
    let d2 = h.emu.create(s).unwrap();
    assert_eq!(asks(), before + 1, "devices reuse the download");
    for d in [&d1, &d2] {
        let (backing, _) = FakeImage::load(&h.dir(d).join("installer.qcow2"))
            .unwrap()
            .backing
            .unwrap();
        assert!(
            backing.ends_with("recovery/15/BaseSystem.qcow2"),
            "{backing}"
        );
    }
    let err = h.emu.download_recovery("27").unwrap_err();
    assert!(matches!(err, Error::InvalidSpec(_)), "{err}");
}

fn a_failed_download_keeps_no_device() {
    let h = harness_with(QemuConfig {
        provision: ProvisionConfig {
            recovery_url: "http://127.0.0.1:1".into(),
            ..provision()
        },
        ..config()
    });
    let err = h.emu.create(spec()).unwrap_err();
    assert!(matches!(err, Error::Download { .. }), "{err}");
    assert!(h.emu.list().unwrap().is_empty());
}

// ----- duplicate -------------------------------------------------------------------------------------------------

/// Sets an environment variable the fake `qemu-img` reads, and removes it again.
struct EnvGuard(&'static str);

impl EnvGuard {
    fn set(name: &'static str, value: &str) -> EnvGuard {
        std::env::set_var(name, value);
        EnvGuard(name)
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        std::env::remove_var(self.0);
    }
}

fn duplicate_makes_an_independent_full_copy() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    h.emu.snapshot(&d.id, "before").unwrap();
    assert_eq!(h.disk(&d).snapshots.len(), 1);

    let seen = std::cell::RefCell::new(Vec::new());
    let copy = h
        .emu
        .duplicate(&d.id, "Fake Mac copy", &|f| seen.borrow_mut().push(f))
        .unwrap();
    assert_ne!(copy.id, d.id);
    assert_eq!(copy.spec.name, "Fake Mac copy");
    assert_eq!(copy.setup, SetupState::Required);
    let identity = |dev: &Device| -> Smbios {
        serde_json::from_slice(&std::fs::read(h.dir(dev).join("smbios.json")).unwrap()).unwrap()
    };
    let new_identity = identity(&copy);
    assert_ne!(new_identity.uuid, identity(&d).uuid);
    let boot = read_fat_image(&h.dir(&copy).join("opencore.qcow2.raw")).unwrap();
    assert!(boot.iter().any(|(name, data)| name == "EFI/OC/config.plist"
        && String::from_utf8_lossy(data).contains(&new_identity.uuid)));
    assert!(FakeImage::load(&h.dir(&copy).join("installer.qcow2"))
        .unwrap()
        .backing
        .is_none());
    let provision = read_fat_image(&h.dir(&copy).join("provision.qcow2.raw")).unwrap();
    assert_ne!(copy.guest_token, d.guest_token);
    assert!(provision.iter().any(|(name, data)| name == "guest-token"
        && data == format!("{}\n", copy.guest_token.expose()).as_bytes()));
    assert_eq!(copy.state, DeviceState::Stopped);
    assert_eq!(h.emu.list().unwrap().len(), 2);

    // Its own disk file: a full qcow2, not an overlay, and without the source's snapshots.
    assert_ne!(h.dir(&copy), h.dir(&d));
    let disk = h.disk(&copy);
    assert!(disk.backing.is_none(), "{disk:?}");
    // ... but with its own `clean` baseline (the source's other snapshots stay behind).
    let names: Vec<_> = disk.snapshots.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, [CLEAN_SNAPSHOT], "{disk:?}");
    assert_eq!(disk.virtual_size, h.disk(&d).virtual_size);
    assert!(h.dir(&copy).join("efi-vars.qcow2").exists());
    assert_eq!(
        h.disk(&d).snapshots.len(),
        1,
        "the source keeps its snapshots"
    );
    let snaps = h.emu.snapshots(&copy.id).unwrap();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].name, CLEAN_SNAPSHOT);

    // Changing one does not touch the other.
    let mut grown = h.disk(&copy);
    grown.virtual_size *= 2;
    grown.save(&h.dir(&copy).join("disk.qcow2"));
    assert_ne!(h.disk(&d).virtual_size, h.disk(&copy).virtual_size);

    // It ran `qemu-img convert -p` (progress) without `-l` (snapshots) or `-B` (backing).
    let log = h.tools_log(&copy);
    let line = log
        .lines()
        .find(|l| l.contains("convert") && l.contains("disk.qcow2"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(line.contains(" -p "), "{line}");
    assert!(
        !line.split(' ').any(|a| a == "-l" || a == "-B" || a == "-b"),
        "{line}"
    );

    let seen = seen.into_inner();
    assert!(seen.len() >= 4, "{seen:?}");
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert_eq!(seen.last(), Some(&1.0));
    assert!(seen.iter().any(|f| *f > 0.0 && *f < 1.0), "{seen:?}");
}

fn reset_on_a_duplicate_returns_to_the_duplicate_time_state() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    // The source's disk, as it is when duplicated.
    let mut disk = h.disk(&d);
    disk.content = "at duplicate time".into();
    disk.save(&h.dir(&d).join("disk.qcow2"));
    let copy = h.emu.duplicate(&d.id, "Copy", &|_| {}).unwrap();
    assert_eq!(h.disk(&copy).content, "at duplicate time");
    assert!(h
        .dir(&copy)
        .join("efi-vars.qcow2")
        .metadata()
        .is_ok_and(|m| m.len() > 0));

    // The copy changes, and so does the source; resetting the copy undoes only the copy's changes.
    for (dev, content) in [(&copy, "the copy changed"), (&d, "the source changed")] {
        let mut disk = h.disk(dev);
        disk.content = content.into();
        disk.save(&h.dir(dev).join("disk.qcow2"));
    }
    assert_eq!(h.emu.reset(&copy.id).unwrap().state, DeviceState::Stopped);
    assert!(h.tools_log(&copy).contains("snapshot -a clean"));
    assert_eq!(h.disk(&copy).content, "at duplicate time");
    assert_eq!(h.disk(&d).content, "the source changed");
}

fn duplicate_flattens_an_overlay() {
    let h = harness();
    let image = h.store.root().join("my-mac.qcow2");
    FakeImage::new(40 << 30).save(&image);
    let mut s = spec();
    s.image = ImageRef::Disk { path: image };
    let d = h.emu.create(s).unwrap();
    assert!(h.disk(&d).backing.is_some());
    let copy = h.emu.duplicate(&d.id, "Overlay copy", &|_| {}).unwrap();
    let disk = h.disk(&copy);
    assert!(
        disk.backing.is_none(),
        "the copy needs nothing outside itself: {disk:?}"
    );
    assert_eq!(disk.virtual_size, 80 << 30);
}

fn duplicate_needs_free_space_and_a_stopped_device() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    {
        // The source's disk takes more bytes than any drive has free.
        let _g = EnvGuard::set("FAKE_IMG_ACTUAL_SIZE", &(u64::MAX / 2).to_string());
        let err = h.emu.duplicate(&d.id, "Too big", &|_| {}).unwrap_err();
        assert!(matches!(err, Error::InsufficientSpace { .. }), "{err}");
        let msg = err.to_string();
        assert!(
            msg.contains("not enough free disk space") && msg.contains("GiB"),
            "{msg}"
        );
    }
    assert_eq!(h.emu.list().unwrap().len(), 1, "nothing was kept");
    assert_eq!(
        std::fs::read_dir(h.store.root().join("devices"))
            .unwrap()
            .count(),
        1
    );

    h.emu.start(&d.id).unwrap();
    let err = h.emu.duplicate(&d.id, "Live copy", &|_| {}).unwrap_err();
    assert!(matches!(err, Error::InvalidSpec(_)), "{err}");
    assert!(err.to_string().contains("stop the device"), "{err}");
    h.emu.stop(&d.id).unwrap();
    h.emu.duplicate(&d.id, "Now fine", &|_| {}).unwrap();
}

fn a_failed_duplicate_keeps_nothing() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    {
        let _g = EnvGuard::set("FAKE_IMG_CONVERT_FAILS", "1");
        let err = h.emu.duplicate(&d.id, "Broken", &|_| {}).unwrap_err();
        assert!(err.to_string().contains("qemu-img convert failed"), "{err}");
    }
    assert_eq!(h.emu.list().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_dir(h.store.root().join("devices"))
            .unwrap()
            .count(),
        1,
        "no half-made directory"
    );
    assert_eq!(h.state(&d), DeviceState::Stopped);
}

fn a_port_taken_before_qemu_binds_it_is_picked_again() {
    let h = harness();
    let d = h.emu.create(spec()).unwrap();
    let marker = h.store.root().join("busy-once");
    let _g = EnvGuard::set("FAKE_QEMU_PORT_BUSY_ONCE", marker.to_str().unwrap());
    let started = h.emu.start(&d.id).unwrap();
    assert_eq!(started.state, DeviceState::Running);
    assert!(marker.exists(), "the first QEMU found its port taken");
    h.emu.stop(&d.id).unwrap();
}
