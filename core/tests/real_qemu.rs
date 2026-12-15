//! The QEMU backend against real QEMU: boots the UEFI firmware (no macOS) with the real OpenCore disk, logs in to the VNC
//! screen with the device's password and reads a framebuffer the firmware drew at the spec's resolution, then takes, restores and deletes
//! a snapshot of the running VM and stops it.
//!
//! Needs `qemu-system-x86_64`, `qemu-img` and OVMF; skipped unless `MACOS_EMULATOR_REAL_QEMU=1`. CI's `qemu` job
//! runs it on Ubuntu, with KVM when the runner exposes it and TCG otherwise.

use std::sync::Arc;
use std::time::{Duration, Instant};

use macos_emulator_core::backend::qemu::config::QemuConfig;
use macos_emulator_core::backend::qemu::QemuBackend;
use macos_emulator_core::macos::osk::MemoryOskStore;
use macos_emulator_core::macos::secret::Secret;
use macos_emulator_core::macos::ProvisionConfig;
use macos_emulator_core::rfb::RfbClient;
use macos_emulator_core::{BackendKind, DeviceSpec, DeviceState, DeviceStore, Emulator, ImageRef};

#[test]
fn boots_the_firmware_and_shows_a_screen() {
    if std::env::var_os("MACOS_EMULATOR_REAL_QEMU").is_none() {
        eprintln!("skipped: set MACOS_EMULATOR_REAL_QEMU=1 to run against real QEMU");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let store = DeviceStore::open(tmp.path()).unwrap();
    let config = QemuConfig {
        // The firmware ignores the ACPI power button: the stop goes on to quit quickly.
        powerdown_timeout: Duration::from_secs(5),
        start_timeout: Duration::from_secs(60),
        provision: ProvisionConfig {
            // A key-shaped string that is not the real key, in memory: no keychain on a CI runner.
            osk: Arc::new(MemoryOskStore::with(Secret::new(
                "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ",
            ))),
            ..ProvisionConfig::from_env()
        },
        ..QemuConfig::from_env()
    };
    let emu = Emulator::new(store, Box::new(QemuBackend::with_config(config)));

    // An empty disk image the person "brought": no macOS download, and setup is done. The pinned OpenCore is real.
    let base = tmp.path().join("base.qcow2");
    let made = std::process::Command::new("qemu-img")
        .args(["create", "-f", "qcow2"])
        .arg(&base)
        .arg("1G")
        .output()
        .expect("qemu-img runs");
    assert!(made.status.success(), "qemu-img create failed");
    let mut spec = DeviceSpec::new("CI", BackendKind::Qemu);
    spec.image = ImageRef::Disk { path: base };
    spec.cpus = 2;
    spec.memory_mib = 2048;
    spec.disk_gib = 32;
    spec.display.width = 1024;
    spec.display.height = 768;
    let d = emu.create(spec).unwrap();
    assert_eq!(d.state, DeviceState::Stopped);

    let started = emu.start(&d.id).unwrap_or_else(|e| panic!("start: {e}"));
    assert_eq!(started.state, DeviceState::Running);
    let rt = emu
        .runtime(&d.id)
        .unwrap()
        .expect("runtime info while running");
    eprintln!(
        "accelerator {} (slow: {}): {}; applied {:?}; notes {:?}",
        rt.accelerator, rt.slow, rt.accelerator_reason, rt.applied, rt.notes
    );
    assert_eq!(rt.slow, rt.accelerator == "tcg");
    let host_cpus = std::thread::available_parallelism().unwrap().get() as u32;
    assert_eq!(rt.applied.cpus, 2.min(host_cpus));
    assert_eq!(rt.applied.memory_mib, 2048);
    assert_eq!(rt.applied.disk_gib, 32);
    let vnc = rt.vnc.clone().expect("a VNC endpoint");
    assert_eq!(vnc.host, "127.0.0.1");

    // The screen asks for the password and refuses a wrong one.
    let t = Duration::from_secs(10);
    assert!(RfbClient::connect(&vnc.host, vnc.port, None, t).is_err());
    assert!(RfbClient::connect(&vnc.host, vnc.port, Some("wrong"), t).is_err());

    let deadline = Instant::now() + Duration::from_secs(120);
    let (w, h) = loop {
        let mut c = RfbClient::connect(&vnc.host, vnc.port, Some(&vnc.password), t)
            .unwrap_or_else(|e| panic!("VNC login: {e}"));
        let fb = c
            .update(false)
            .unwrap_or_else(|e| panic!("VNC update: {e}"));
        // QEMU's own 640x480 placeholder comes first; the firmware then sets the display to the spec's size (the
        // EDID QEMU offers) and draws its logo or shell.
        if (fb.width, fb.height) == (1024, 768) && !fb.is_blank() {
            break (fb.width, fb.height);
        }
        assert!(
            Instant::now() < deadline,
            "no firmware screen: last {}x{}, blank {}",
            fb.width,
            fb.height,
            fb.is_blank()
        );
        std::thread::sleep(Duration::from_secs(1));
    };
    eprintln!("framebuffer {w}x{h}, not blank");

    // Snapshots of the running VM, with its memory.
    emu.snapshot(&d.id, "ci")
        .unwrap_or_else(|e| panic!("savevm: {e}"));
    let snaps = emu.snapshots(&d.id).unwrap();
    assert_eq!(snaps.len(), 1);
    assert!(snaps[0].includes_memory, "{snaps:?}");
    emu.restore_snapshot(&d.id, "ci")
        .unwrap_or_else(|e| panic!("loadvm: {e}"));
    emu.delete_snapshot(&d.id, "ci")
        .unwrap_or_else(|e| panic!("delvm: {e}"));
    assert!(emu.snapshots(&d.id).unwrap().is_empty());

    assert_eq!(emu.stop(&d.id).unwrap().state, DeviceState::Stopped);
    assert_eq!(emu.runtime(&d.id).unwrap(), None);

    // A snapshot of the stopped device (disks only), then reset (no `clean` snapshot: a blank disk).
    emu.snapshot(&d.id, "offline").unwrap();
    assert!(!emu.snapshots(&d.id).unwrap()[0].includes_memory);
    assert_eq!(emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
    assert!(emu.snapshots(&d.id).unwrap().is_empty());
    emu.delete(&d.id).unwrap();
    assert!(emu.list().unwrap().is_empty());
}

/// A duplicate through the real `qemu-img`: its own full disk, the source's snapshot left behind, its own `clean` baseline, and progress.
#[test]
fn duplicate_copies_the_disk_with_its_own_baseline() {
    if std::env::var_os("MACOS_EMULATOR_REAL_QEMU").is_none() {
        eprintln!("skipped: set MACOS_EMULATOR_REAL_QEMU=1 to run against real QEMU");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let store = DeviceStore::open(tmp.path()).unwrap();
    let emu = Emulator::new(
        store.clone(),
        Box::new(QemuBackend::with_config(QemuConfig::from_env())),
    );
    let mut spec = DeviceSpec::new("Source", BackendKind::Qemu);
    spec.disk_gib = 32;
    let d = emu.create(spec).unwrap();
    emu.snapshot(&d.id, "before").unwrap();
    assert_eq!(emu.snapshots(&d.id).unwrap().len(), 1);

    let last = std::sync::Mutex::new(0.0f64);
    let copy = emu
        .duplicate(&d.id, "Copy", &|f| *last.lock().unwrap() = f)
        .unwrap();
    assert_eq!(*last.lock().unwrap(), 1.0);
    let snaps = emu.snapshots(&copy.id).unwrap();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].name, "clean");
    assert_eq!(emu.snapshots(&d.id).unwrap().len(), 1);
    let disk = store.device_dir(&copy.id).unwrap().join("disk.qcow2");
    let info = std::process::Command::new("qemu-img")
        .args(["info", "--output=json"])
        .arg(&disk)
        .output()
        .unwrap();
    let json = String::from_utf8_lossy(&info.stdout);
    assert!(!json.contains("backing-filename"), "{json}");
}
