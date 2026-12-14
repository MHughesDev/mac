//! The QEMU machine a macOS device runs on, as a `qemu-system-x86_64` argument list. A pure function of
//! [`MachineConfig`], so it is unit-testable on every host.
//!
//! Rules:
//!
//! - **Loopback only.** VNC listens on 127.0.0.1, and QMP on a Unix socket in the device's directory (Linux and
//!   macOS) or 127.0.0.1 (Windows). Nothing is ever bound to another address. The guest's network is QEMU's user
//!   mode network, which opens no listening port on the host.
//! - **VNC asks for a password** (`password=on`). The backend sets a random one over QMP right after start; until
//!   then QEMU has no password and refuses every client.
//! - **Every drive names its format**, so QEMU never probes one.
//! - **Files in the device's directory are passed relative to it** (QEMU's working directory), so a data directory
//!   with non-ASCII characters never reaches QEMU's command line. Option values double their commas (QEMU's
//!   escaping).
//! - **Every writable drive is qcow2** (the disk and the firmware variables), because `savevm` needs every
//!   writable drive to support snapshots. The disk comes first, so `savevm` stores the memory state in it.
//!
//! What macOS needs from the machine: q35, an Intel CPU model with the instructions recent macOS requires (AVX2:
//! Haswell or newer), the AHCI disk controller (macOS has had a driver forever; virtio-blk only since macOS 11), the
//! vmxnet3 NIC (in macOS since 10.11; virtio-net only since 11), USB keyboard and tablet on XHCI, and a plain VGA
//! display. OpenCore and the Apple SMC (`isa-applesmc` with the OSK key) are added by MAC-E3.

use std::path::PathBuf;

use super::accel::Accelerator;
use super::qmp::QmpEndpoint;
use crate::spec::DisplaySpec;

/// The only address anything listens on.
pub const LOOPBACK: &str = "127.0.0.1";
/// The first VNC port (display 0); QEMU takes the first free display up to [`VNC_DISPLAY_MAX`].
pub const VNC_BASE_PORT: u16 = 5900;
pub const VNC_DISPLAY_MAX: u16 = 99;

/// The device's disk, in its directory.
pub const DISK_FILE: &str = "disk.qcow2";
/// The device's UEFI variables, in its directory.
pub const VARS_FILE: &str = "efi-vars.qcow2";
/// QEMU writes its process id here.
pub const PID_FILE: &str = "qemu.pid";
/// The guest's serial console.
pub const SERIAL_FILE: &str = "serial.log";
/// The name of the virtio-serial port the guest agent's channel is on (`/dev/virtio-ports/<name>` on Linux guests;
/// a macOS guest needs a driver that exposes it).
pub const GUEST_CHANNEL_NAME: &str = "com.devicelab.guest";

/// Everything the machine definition depends on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineConfig {
    /// The device id: names the VM in QEMU and derives its MAC address.
    pub name: String,
    pub accel: Accelerator,
    /// The `-cpu` value (see [`cpu_model`]).
    pub cpu: String,
    pub cpus: u32,
    pub memory_mib: u64,
    /// The firmware code (absolute path, read-only).
    pub firmware_code: PathBuf,
    pub display: DisplaySpec,
    pub qmp: QmpEndpoint,
    /// A loopback TCP port QEMU listens on for the host side of the guest channel (a virtio-serial port in the
    /// guest). `None`: the device has no channel.
    pub guest_channel: Option<u16>,
}

/// The CPU model macOS gets, the same under every accelerator. Haswell is the oldest Intel generation with AVX2,
/// which macOS 13 and later need; `-noTSX` because hosts with TSX disabled cannot offer it. The vendor is always
/// GenuineIntel, also on AMD hosts.
///
/// No `+invtsc`: an invariant TSC without an explicit `tsc-frequency` makes QEMU block migration, and with it
/// `savevm` ("State blocked by non-migratable CPU device (invtsc flag)"), so snapshots of a running device would
/// stop working. `vmware-cpuid-freq` needs `invtsc` too. If macOS's clock proves unsteady without them (MAC-E3),
/// add both together with a measured `tsc-frequency`, which keeps `savevm` working.
pub fn cpu_model(accel: Accelerator) -> String {
    let _ = accel;
    "Haswell-noTSX,vendor=GenuineIntel".into()
}

/// Escapes a value for QEMU's `key=value,key=value` syntax: a literal comma is written twice.
pub fn opt_value(value: &str) -> String {
    value.replace(',', ",,")
}

/// A stable, locally administered MAC address from the device id (QEMU's 52:54:00 prefix).
pub fn mac_address(id: &str) -> String {
    let hex: Vec<u8> = id
        .bytes()
        .filter(u8::is_ascii_hexdigit)
        .take(6)
        .map(|b| (b as char).to_digit(16).unwrap_or(0) as u8)
        .collect();
    let byte = |i: usize| {
        let hi = hex.get(2 * i).copied().unwrap_or(0);
        let lo = hex.get(2 * i + 1).copied().unwrap_or(0);
        (hi << 4) | lo
    };
    format!("52:54:00:{:02x}:{:02x}:{:02x}", byte(0), byte(1), byte(2))
}

/// Video memory for the display: enough for 32-bit pixels, a power of two from 16 to 256 MiB.
pub fn vgamem_mib(display: &DisplaySpec) -> u64 {
    let bytes = u64::from(display.width) * u64::from(display.height) * 4;
    let mib = bytes.div_ceil(1024 * 1024).max(16);
    mib.next_power_of_two().min(256)
}

/// The `qemu-system-x86_64` arguments (without the program itself).
pub fn build_args(cfg: &MachineConfig) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));
    let name = format!("guest=macos-emulator-{}", opt_value(&cfg.name));
    let smp = format!(
        "cpus={n},sockets=1,cores={n},threads=1",
        n = cfg.cpus.max(1)
    );
    let mem = format!("size={}M", cfg.memory_mib);
    let code = format!(
        "if=pflash,unit=0,format=raw,readonly=on,file={}",
        opt_value(&cfg.firmware_code.to_string_lossy())
    );
    let nic = format!("vmxnet3,netdev=net0,mac={}", mac_address(&cfg.name));
    let vga = format!(
        "VGA,vgamem_mb={},edid=on,xres={},yres={}",
        vgamem_mib(&cfg.display),
        cfg.display.width,
        cfg.display.height
    );
    // share=ignore: every client shares the screen whatever its ClientInit asks (DeviceLab holds several).
    let vnc = format!("{LOOPBACK}:0,to={VNC_DISPLAY_MAX},password=on,share=ignore");
    let qmp = match &cfg.qmp {
        QmpEndpoint::Unix(path) => format!(
            "unix:{},server=on,wait=off",
            opt_value(&path.to_string_lossy())
        ),
        QmpEndpoint::Tcp(port) => format!("tcp:{LOOPBACK}:{port},server=on,wait=off"),
    };
    let serial = format!("file:{SERIAL_FILE}");
    push(&["-name", &name]);
    push(&["-nodefaults", "-no-user-config"]);
    push(&["-machine", "q35"]);
    push(&["-accel", cfg.accel.qemu_option()]);
    push(&["-cpu", &cfg.cpu]);
    push(&["-smp", &smp]);
    push(&["-m", &mem]);
    // macOS hangs at boot with q35's ACPI PCI hotplug (QEMU 6.1 and later turn it on); native hotplug works.
    push(&[
        "-global",
        "ICH9-LPC.acpi-pci-hotplug-with-bridge-support=off",
    ]);
    push(&[
        "-drive",
        &format!("id=disk0,if=none,format=qcow2,file={DISK_FILE},discard=unmap"),
    ]);
    push(&["-drive", &code]);
    push(&[
        "-drive",
        &format!("if=pflash,unit=1,format=qcow2,file={VARS_FILE}"),
    ]);
    push(&["-device", "ich9-ahci,id=sata"]);
    push(&["-device", "ide-hd,bus=sata.0,drive=disk0,bootindex=1"]);
    push(&["-netdev", "user,id=net0"]);
    push(&["-device", &nic]);
    push(&["-device", "qemu-xhci,id=xhci"]);
    push(&["-device", "usb-kbd,bus=xhci.0"]);
    push(&["-device", "usb-tablet,bus=xhci.0"]);
    push(&["-device", &vga]);
    if let Some(port) = cfg.guest_channel {
        // One byte stream to the guest agent, as a virtio-serial port; QEMU serves it on loopback TCP, which works
        // the same on Linux, Windows and macOS hosts.
        push(&[
            "-chardev",
            &format!("socket,id=devicelab-guest,host={LOOPBACK},port={port},server=on,wait=off"),
        ]);
        push(&["-device", "virtio-serial-pci,id=devicelab-serial"]);
        push(&[
            "-device",
            &format!(
                "virtserialport,chardev=devicelab-guest,name={GUEST_CHANNEL_NAME},bus=devicelab-serial.0"
            ),
        ]);
    }
    push(&["-display", "none"]);
    push(&["-vnc", &vnc]);
    push(&["-qmp", &qmp]);
    push(&["-monitor", "none"]);
    push(&["-serial", &serial]);
    push(&["-pidfile", PID_FILE]);
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(qmp: QmpEndpoint) -> MachineConfig {
        MachineConfig {
            name: "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0".into(),
            accel: Accelerator::Kvm,
            cpu: cpu_model(Accelerator::Kvm),
            cpus: 4,
            memory_mib: 8192,
            firmware_code: PathBuf::from("/fw/OVMF,CODE.fd"),
            display: DisplaySpec::default(),
            qmp,
            guest_channel: None,
        }
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn the_machine_macos_needs() {
        let args = build_args(&cfg(QmpEndpoint::Tcp(4444)));
        assert_eq!(after(&args, "-machine"), ["q35"]);
        assert_eq!(after(&args, "-accel"), ["kvm"]);
        assert_eq!(after(&args, "-cpu"), ["Haswell-noTSX,vendor=GenuineIntel"]);
        assert_eq!(after(&args, "-smp"), ["cpus=4,sockets=1,cores=4,threads=1"]);
        assert_eq!(after(&args, "-m"), ["size=8192M"]);
        let devices = after(&args, "-device");
        for want in [
            "ich9-ahci,id=sata",
            "ide-hd,bus=sata.0,drive=disk0,bootindex=1",
            "vmxnet3,netdev=net0,mac=52:54:00:0f:1e:2d",
            "qemu-xhci,id=xhci",
            "usb-kbd,bus=xhci.0",
            "usb-tablet,bus=xhci.0",
            "VGA,vgamem_mb=16,edid=on,xres=1920,yres=1080",
        ] {
            assert!(
                devices.contains(&want),
                "missing -device {want}: {devices:?}"
            );
        }
        assert!(args.contains(&"-nodefaults".to_string()));
    }

    #[test]
    fn drives_name_their_format_and_writable_ones_are_qcow2() {
        let args = build_args(&cfg(QmpEndpoint::Tcp(4444)));
        let drives = after(&args, "-drive");
        assert_eq!(drives.len(), 3);
        assert!(drives[0].starts_with("id=disk0,"), "the disk comes first");
        for d in &drives {
            assert!(d.contains("format="), "{d}");
            assert!(
                d.contains("readonly=on") || d.contains("format=qcow2"),
                "a writable drive must be qcow2 for savevm: {d}"
            );
        }
        // Commas in paths are doubled.
        assert!(
            drives[1].ends_with("file=/fw/OVMF,,CODE.fd"),
            "{}",
            drives[1]
        );
    }

    #[test]
    fn everything_listens_on_loopback_and_vnc_wants_a_password() {
        for qmp in [
            QmpEndpoint::Tcp(4444),
            QmpEndpoint::Unix(PathBuf::from("qmp.sock")),
        ] {
            let args = build_args(&cfg(qmp.clone()));
            let joined = args.join(" ");
            assert!(!joined.contains("0.0.0.0"), "{joined}");
            assert!(!joined.contains("hostfwd"), "{joined}");
            assert_eq!(
                after(&args, "-vnc"),
                ["127.0.0.1:0,to=99,password=on,share=ignore"]
            );
            let q = after(&args, "-qmp")[0];
            match qmp {
                QmpEndpoint::Tcp(_) => assert_eq!(q, "tcp:127.0.0.1:4444,server=on,wait=off"),
                QmpEndpoint::Unix(_) => assert_eq!(q, "unix:qmp.sock,server=on,wait=off"),
            }
            assert_eq!(after(&args, "-display"), ["none"]);
            assert_eq!(after(&args, "-monitor"), ["none"]);
        }
    }

    #[test]
    fn the_guest_channel_is_a_loopback_virtio_serial_port() {
        let mut c = cfg(QmpEndpoint::Tcp(4444));
        assert!(!build_args(&c).join(" ").contains("virtio-serial"));
        c.guest_channel = Some(5555);
        let args = build_args(&c);
        assert_eq!(
            after(&args, "-chardev"),
            ["socket,id=devicelab-guest,host=127.0.0.1,port=5555,server=on,wait=off"]
        );
        let devices = after(&args, "-device");
        assert!(devices.contains(&"virtio-serial-pci,id=devicelab-serial"));
        assert!(devices.contains(&"virtserialport,chardev=devicelab-guest,name=com.devicelab.guest,bus=devicelab-serial.0"));
        let joined = args.join(" ");
        assert!(
            !joined.contains("0.0.0.0") && !joined.contains("hostfwd"),
            "{joined}"
        );
    }

    #[test]
    fn cpu_models_per_accelerator() {
        // invtsc would block savevm (QEMU makes it a migration blocker without tsc-frequency).
        for a in [
            Accelerator::Kvm,
            Accelerator::Whpx,
            Accelerator::Hvf,
            Accelerator::Tcg,
        ] {
            let m = cpu_model(a);
            assert!(m.starts_with("Haswell-noTSX,vendor=GenuineIntel"), "{m}");
            assert!(!m.contains("invtsc"), "{a:?}: {m}");
        }
        let mut c = cfg(QmpEndpoint::Tcp(1));
        c.accel = Accelerator::Whpx;
        assert_eq!(
            after(&build_args(&c), "-accel"),
            ["whpx,kernel-irqchip=off"]
        );
    }

    #[test]
    fn video_memory_fits_the_display() {
        let d = |width, height| DisplaySpec {
            width,
            height,
            hidpi: false,
        };
        assert_eq!(vgamem_mib(&d(1920, 1080)), 16);
        assert_eq!(vgamem_mib(&d(3840, 2160)), 32);
        assert_eq!(vgamem_mib(&d(5120, 2880)), 64);
        assert_eq!(vgamem_mib(&d(8192, 8192)), 256);
        assert_eq!(mac_address("zz"), "52:54:00:00:00:00");
    }
}
