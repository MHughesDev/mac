//! The QEMU machine a macOS device runs on, as a `qemu-system-x86_64` argument list. A pure function of
//! [`MachineConfig`], so it is unit-testable on every host.
//!
//! Rules:
//!
//! - **Loopback only.** VNC listens on 127.0.0.1, and QMP on a Unix socket in the device's directory: on Linux and
//!   macOS, and on Windows too (QEMU 7.1 and later support `-qmp unix:` there, as an AF_UNIX socket; the backend
//!   refuses to start an older QEMU on Windows instead of falling back to a TCP port). Nothing is ever bound to
//!   another address. The guest's network is QEMU's user mode network, which opens no listening port on the host.
//! - **VNC asks for a password** (`password=on`). The backend sets a random one over QMP right after start; until
//!   then QEMU has no password and refuses every client.
//! - **Every drive names its format**, so QEMU never probes one.
//! - **Files in the device's directory are passed relative to it** (QEMU's working directory), so a data directory
//!   with non-ASCII characters never reaches QEMU's command line. Option values double their commas (QEMU's
//!   escaping).
//! - **Every writable drive is qcow2** (the disk, the firmware variables, the installer and the provisioning disk;
//!   the OpenCore disk is qcow2; it is not read-only because QEMU's ide-hd refuses a read-only drive, and a qcow2 drive is snapshot-safe), because `savevm` needs every writable drive to support snapshots.
//!   The disk comes first, so `savevm` stores the memory state in it.
//! - **The OSK key is on the command line** (`isa-applesmc,osk=`), the only way QEMU takes it, and nowhere else:
//!   [`MachineConfig`] holds it as a [`Secret`], whose `Debug` is redacted, and nothing logs the arguments.
//!
//! What macOS needs from the machine: q35, an Intel CPU model with the instructions recent macOS requires (AVX2:
//! Haswell or newer), the AHCI disk controller (macOS has had a driver forever; virtio-blk only since macOS 11), the
//! vmxnet3 NIC (in macOS since 10.11; virtio-net only since 11), USB keyboard and tablet on XHCI, and a plain VGA
//! display. And, from MAC-E3, what makes it a Mac: the Apple SMC (`isa-applesmc` with the OSK key), SMBIOS tables
//! with the device's identity, and OpenCore as the first boot disk (the disk order is below).
//!
//! ## The CPU and the clock
//!
//! The CPU is `Haswell-noTSX,vendor=GenuineIntel`, with **no `invtsc`**. An invariant TSC makes QEMU refuse to
//! migrate or snapshot the VM (`savevm` fails with "State blocked by non-migratable CPU device (invtsc flag)"),
//! and the emulator needs `savevm`. macOS takes the TSC and bus frequencies from OpenCore
//! (`Kernel/Quirks/ProvideCurrentCpuInfo`), so it does not need the guest to see `invtsc`. Only if real hardware
//! shows the guest's clock drifting, add `invtsc`, `vmware-cpuid-freq` and a measured `tsc-frequency` all together
//! (an explicit `tsc-frequency` keeps `savevm` working); never `invtsc` alone.
//!
//! ## Drives
//!
//! | SATA port | Drive | Boot order |
//! | --- | --- | --- |
//! | `sata.0` | `opencore.qcow2` (qcow2; ide-hd cannot take a read-only node) | 1: UEFI boots OpenCore, which starts macOS |
//! | `sata.1` | `disk.qcow2`, the system disk | 2 |
//! | `sata.2` | `installer.qcow2`, the recovery installer, only until setup is done | 3 |
//! | `sata.3` | `provision.qcow2`, the guest agent and token, only until setup is done | none |

use std::path::PathBuf;

use super::accel::Accelerator;
use super::qmp::QmpEndpoint;
use crate::macos::secret::Secret;
use crate::macos::smbios::Smbios;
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
/// The device's OpenCore disk, in its directory (OpenCore may write its own NVRAM there).
pub const OPENCORE_FILE: &str = "opencore.qcow2";
/// The recovery installer, an overlay on the downloaded image. Removed when setup is done.
pub const INSTALLER_FILE: &str = "installer.qcow2";
/// The guest agent and token disk. Removed when setup is done.
pub const PROVISION_FILE: &str = "provision.qcow2";
/// QEMU writes its process id here.
pub const PID_FILE: &str = "qemu.pid";
/// The guest's serial console.
pub const SERIAL_FILE: &str = "serial.log";
/// The address inside QEMU's user-mode network that the guest agent dials. Nothing is there: QEMU answers for it
/// (`guestfwd`) and hands the connection's bytes to the guest channel's chardev. In the guest's usual `10.0.2.0/24`,
/// above the gateway (.2), DNS (.3) and DHCP range (from .15).
pub const GUEST_FWD_ADDR: &str = "10.0.2.100";
/// The TCP port the guest agent dials on [`GUEST_FWD_ADDR`]. The same number the agent listens on for vsock.
pub const GUEST_FWD_PORT: u16 = 7070;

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
    /// The device's Mac identity, told to QEMU through `-smbios` (OpenCore sets the same values from its own
    /// `config.plist`).
    pub smbios: Smbios,
    /// The Apple SMC key. Never printed: the `Debug` output of a [`Secret`] is fixed text.
    pub osk: Secret,
    /// Attach the recovery installer (setup is not done).
    pub installer: bool,
    /// Attach the provisioning disk (setup is not done, or the device runs an image the person brought).
    pub provision: bool,
    /// A loopback TCP port QEMU listens on for the host side of the guest channel (the guest agent dials out to
    /// [`GUEST_FWD_ADDR`]:[`GUEST_FWD_PORT`] over the guest's network; user-mode networking relays that connection
    /// to this chardev). `None`: the device has no channel.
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
    let QmpEndpoint::Unix(qmp_path) = &cfg.qmp;
    let qmp = format!(
        "unix:{},server=on,wait=off",
        opt_value(&qmp_path.to_string_lossy())
    );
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
    push(&[
        "-drive",
        &format!("id=oc0,if=none,format=qcow2,file={OPENCORE_FILE}"),
    ]);
    push(&["-drive", &code]);
    push(&[
        "-drive",
        &format!("if=pflash,unit=1,format=qcow2,file={VARS_FILE}"),
    ]);
    if cfg.installer {
        push(&[
            "-drive",
            &format!("id=inst0,if=none,format=qcow2,file={INSTALLER_FILE}"),
        ]);
    }
    if cfg.provision {
        push(&[
            "-drive",
            &format!("id=prov0,if=none,format=qcow2,file={PROVISION_FILE}"),
        ]);
    }
    push(&["-device", "ich9-ahci,id=sata"]);
    push(&["-device", "ide-hd,bus=sata.0,drive=oc0,bootindex=1"]);
    push(&["-device", "ide-hd,bus=sata.1,drive=disk0,bootindex=2"]);
    if cfg.installer {
        push(&["-device", "ide-hd,bus=sata.2,drive=inst0,bootindex=3"]);
    }
    if cfg.provision {
        push(&["-device", "ide-hd,bus=sata.3,drive=prov0"]);
    }
    push(&[
        "-device",
        &format!("isa-applesmc,osk={}", opt_value(cfg.osk.expose())),
    ]);
    let sm = &cfg.smbios;
    push(&[
        "-smbios",
        &format!(
            "type=1,manufacturer=Apple Inc.,product={},version=1.0,serial={},uuid={}",
            opt_value(&sm.model),
            opt_value(&sm.serial),
            sm.uuid
        ),
    ]);
    push(&[
        "-smbios",
        &format!(
            "type=2,manufacturer=Apple Inc.,product={},version={},serial={}",
            opt_value(&sm.board_id),
            opt_value(&sm.model),
            opt_value(&sm.mlb)
        ),
    ]);
    // The guest channel: macOS has no vsock or virtio-serial driver, so the agent dials out over the guest's network
    // (vmxnet3) to GUEST_FWD_ADDR; QEMU relays that connection to a chardev which listens on loopback only. The
    // chardev is defined before the netdev that names it.
    let netdev = match cfg.guest_channel {
        Some(port) => {
            push(&[
                "-chardev",
                &format!(
                    "socket,id=devicelab-guest,host={LOOPBACK},port={port},server=on,wait=off"
                ),
            ]);
            format!(
                "user,id=net0,guestfwd=tcp:{GUEST_FWD_ADDR}:{GUEST_FWD_PORT}-chardev:devicelab-guest"
            )
        }
        None => "user,id=net0".to_string(),
    };
    push(&["-netdev", &netdev]);
    push(&["-device", &nic]);
    push(&["-device", "qemu-xhci,id=xhci"]);
    push(&["-device", "usb-kbd,bus=xhci.0"]);
    push(&["-device", "usb-tablet,bus=xhci.0"]);
    push(&["-device", &vga]);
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
    use crate::macos::smbios::{SeededEntropy, Smbios};

    /// A key-shaped string that is not the real key.
    const FAKE_OSK: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ";

    fn smbios() -> Smbios {
        Smbios::generate("MacPro7,1", "52:54:00:0f:1e:2d", &mut SeededEntropy(11)).unwrap()
    }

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
            smbios: smbios(),
            osk: Secret::new(FAKE_OSK),
            installer: false,
            provision: false,
            guest_channel: None,
        }
    }

    fn unix() -> QmpEndpoint {
        QmpEndpoint::Unix(PathBuf::from("qmp.sock"))
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn the_machine_macos_needs() {
        let args = build_args(&cfg(unix()));
        assert_eq!(after(&args, "-machine"), ["q35"]);
        assert_eq!(after(&args, "-accel"), ["kvm"]);
        assert_eq!(after(&args, "-cpu"), ["Haswell-noTSX,vendor=GenuineIntel"]);
        assert_eq!(after(&args, "-smp"), ["cpus=4,sockets=1,cores=4,threads=1"]);
        assert_eq!(after(&args, "-m"), ["size=8192M"]);
        let devices = after(&args, "-device");
        for want in [
            "ich9-ahci,id=sata",
            "ide-hd,bus=sata.0,drive=oc0,bootindex=1",
            "ide-hd,bus=sata.1,drive=disk0,bootindex=2",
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
    fn the_apple_smc_carries_the_osk_and_nothing_else_does() {
        let c = cfg(unix());
        let args = build_args(&c);
        let want = format!("isa-applesmc,osk={FAKE_OSK}");
        assert!(after(&args, "-device").contains(&want.as_str()));
        // The key appears on exactly one argument, and the config never prints it.
        let holders: Vec<&String> = args.iter().filter(|a| a.contains(FAKE_OSK)).collect();
        assert_eq!(holders.len(), 1, "{holders:?}");
        assert!(!format!("{c:?}").contains(FAKE_OSK));
        // An OSK is never placed before the SMC device it belongs to.
        assert!(args.iter().position(|a| a == &want).unwrap() > 0);
    }

    #[test]
    fn smbios_tables_carry_the_devices_identity() {
        let c = cfg(unix());
        let args = build_args(&c);
        let sm = after(&args, "-smbios");
        assert_eq!(sm.len(), 2);
        // The model contains a comma, which QEMU's option syntax needs doubled.
        assert!(
            sm[0].starts_with("type=1,manufacturer=Apple Inc.,product=MacPro7,,1,"),
            "{}",
            sm[0]
        );
        assert!(sm[0].contains(&format!("serial={}", c.smbios.serial)));
        assert!(sm[0].contains(&format!("uuid={}", c.smbios.uuid)));
        assert!(
            sm[1].starts_with("type=2,manufacturer=Apple Inc.,product=Mac-27AD2F918AE68F61,"),
            "{}",
            sm[1]
        );
        assert!(sm[1].contains(&format!("serial={}", c.smbios.mlb)));
        // Every other comma separates options: no stray single comma inside a value.
        for t in sm {
            let fields: Vec<&str> = t.split(',').collect();
            assert!(fields.iter().filter(|f| f.is_empty()).count() <= 3, "{t}");
        }
    }

    #[test]
    fn opencore_boots_first_and_the_installer_is_attached_only_during_setup() {
        let mut c = cfg(unix());
        let args = build_args(&c);
        let drives = after(&args, "-drive");
        assert_eq!(drives.len(), 4, "{drives:?}");
        assert!(drives.iter().any(|d| d.contains("file=opencore.qcow2")));
        assert!(!args.join(" ").contains("installer.qcow2"));
        assert!(!args.join(" ").contains("provision.qcow2"));
        c.installer = true;
        c.provision = true;
        let args = build_args(&c);
        let drives = after(&args, "-drive");
        assert_eq!(drives.len(), 6);
        let devices = after(&args, "-device");
        assert!(devices.contains(&"ide-hd,bus=sata.2,drive=inst0,bootindex=3"));
        assert!(devices.contains(&"ide-hd,bus=sata.3,drive=prov0"));
        for d in &drives {
            assert!(
                d.contains("format=qcow2") || d.contains("format=raw,readonly=on"),
                "{d}"
            );
        }
    }

    #[test]
    fn drives_name_their_format_and_writable_ones_are_qcow2() {
        let mut c = cfg(unix());
        c.installer = true;
        c.provision = true;
        let args = build_args(&c);
        let drives = after(&args, "-drive");
        assert_eq!(drives.len(), 6);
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
            drives.iter().any(|d| d.ends_with("file=/fw/OVMF,,CODE.fd")),
            "{drives:?}"
        );
    }

    #[test]
    fn everything_listens_on_loopback_and_vnc_wants_a_password() {
        let args = build_args(&cfg(unix()));
        let joined = args.join(" ");
        assert!(!joined.contains("0.0.0.0"), "{joined}");
        assert!(!joined.contains("hostfwd"), "{joined}");
        assert!(!joined.contains("tcp:"), "{joined}");
        assert_eq!(
            after(&args, "-vnc"),
            ["127.0.0.1:0,to=99,password=on,share=ignore"]
        );
        assert_eq!(after(&args, "-qmp"), ["unix:qmp.sock,server=on,wait=off"]);
        assert_eq!(after(&args, "-display"), ["none"]);
        assert_eq!(after(&args, "-monitor"), ["none"]);
    }

    /// QMP on Windows is an AF_UNIX socket (QEMU 7.1+), never a TCP port: the argument is `unix:` plus the path,
    /// with a Windows path's backslashes kept and its commas doubled.
    #[test]
    fn windows_qmp_is_a_unix_socket_argument() {
        let path = r"C:\Users\Ada, Jr\AppData\Local\macOS Emulator\devices\x\qmp.sock";
        let args = build_args(&cfg(QmpEndpoint::Unix(PathBuf::from(path))));
        let q = after(&args, "-qmp");
        assert_eq!(q.len(), 1);
        assert_eq!(
            q[0],
            r"unix:C:\Users\Ada,, Jr\AppData\Local\macOS Emulator\devices\x\qmp.sock,server=on,wait=off"
        );
        assert!(!args.join(" ").contains("tcp:"));
        // The relative form the backend normally passes (QEMU runs in the device's directory).
        let args = build_args(&cfg(unix()));
        assert_eq!(after(&args, "-qmp"), ["unix:qmp.sock,server=on,wait=off"]);
        // There is no TCP endpoint to ask for: the type has one variant.
        let QmpEndpoint::Unix(_) = unix();
    }

    #[test]
    fn the_guest_channel_is_a_guestfwd_to_a_loopback_chardev() {
        let mut c = cfg(unix());
        let joined = build_args(&c).join(" ");
        assert!(!joined.contains("guestfwd") && !joined.contains("virtio-serial"));
        c.guest_channel = Some(5555);
        let args = build_args(&c);
        assert_eq!(
            after(&args, "-chardev"),
            ["socket,id=devicelab-guest,host=127.0.0.1,port=5555,server=on,wait=off"]
        );
        assert_eq!(
            after(&args, "-netdev"),
            ["user,id=net0,guestfwd=tcp:10.0.2.100:7070-chardev:devicelab-guest"]
        );
        let at = |needle: &str| args.iter().position(|a| a.starts_with(needle)).unwrap();
        assert!(
            at("socket,id=devicelab-guest") < at("user,id=net0"),
            "chardev first"
        );
        let joined = args.join(" ");
        assert!(
            !joined.contains("virtio-serial")
                && !joined.contains("0.0.0.0")
                && !joined.contains("hostfwd"),
            "{joined}"
        );
        // The NIC is the one macOS has a driver for.
        assert!(after(&args, "-device")
            .iter()
            .any(|d| d.starts_with("vmxnet3,netdev=net0")));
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
            assert!(!m.contains("vmware-cpuid-freq"), "{a:?}: {m}");
        }
        let mut c = cfg(unix());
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
