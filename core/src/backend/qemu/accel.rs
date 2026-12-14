//! Which accelerator QEMU runs the guest with: KVM on Linux, WHPX on Windows, HVF on Intel Macs, and TCG (pure
//! emulation, very slow) when none of those is usable.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// A QEMU accelerator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accelerator {
    Kvm,
    Whpx,
    Hvf,
    Tcg,
}

impl Accelerator {
    pub fn as_str(self) -> &'static str {
        match self {
            Accelerator::Kvm => "kvm",
            Accelerator::Whpx => "whpx",
            Accelerator::Hvf => "hvf",
            Accelerator::Tcg => "tcg",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "kvm" => Some(Accelerator::Kvm),
            "whpx" => Some(Accelerator::Whpx),
            "hvf" => Some(Accelerator::Hvf),
            "tcg" => Some(Accelerator::Tcg),
            _ => None,
        }
    }

    /// Whether the guest runs without hardware virtualisation.
    pub fn is_slow(self) -> bool {
        self == Accelerator::Tcg
    }

    /// The `-accel` value.
    pub fn qemu_option(self) -> &'static str {
        match self {
            Accelerator::Kvm => "kvm",
            // WHPX's in-kernel irqchip is unreliable with many guests; QEMU's userspace one is the safe choice.
            Accelerator::Whpx => "whpx,kernel-irqchip=off",
            Accelerator::Hvf => "hvf",
            Accelerator::Tcg => "tcg,thread=multi",
        }
    }
}

/// The accelerator chosen for this host, and why, in a sentence a person can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccelChoice {
    pub accel: Accelerator,
    pub reason: String,
}

/// What detection found out about the host; separate from the decision so the decision is testable anywhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostAccel {
    /// The accelerators the QEMU binary was built with (`-accel help`); empty when that could not be asked.
    pub compiled: Vec<Accelerator>,
    /// `/dev/kvm` opens for reading and writing (Linux).
    pub kvm_usable: bool,
    /// WHPX initialised in a short probe run of QEMU (Windows).
    pub whpx_usable: bool,
    /// `kern.hv_support` is 1 (Intel Macs).
    pub hvf_usable: bool,
}

/// Picks the accelerator: the forced one if given, else the host's hypervisor when QEMU has it and it is usable,
/// else TCG.
pub fn choose(forced: Option<Accelerator>, host: &HostAccel) -> AccelChoice {
    if let Some(accel) = forced {
        return AccelChoice {
            accel,
            reason: format!(
                "{} was chosen in the emulator's configuration.",
                accel.as_str()
            ),
        };
    }
    let built = |a: Accelerator| host.compiled.is_empty() || host.compiled.contains(&a);
    let (native, usable, why_not) = if cfg!(target_os = "linux") {
        (
            Accelerator::Kvm,
            host.kvm_usable,
            "/dev/kvm is missing or this user cannot open it (add the user to the kvm group)",
        )
    } else if cfg!(windows) {
        (
            Accelerator::Whpx,
            host.whpx_usable,
            "Windows Hypervisor Platform is off (turn it on in Windows Features and restart)",
        )
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        (
            Accelerator::Hvf,
            host.hvf_usable,
            "Hypervisor.framework is unavailable on this Mac",
        )
    } else {
        return AccelChoice {
            accel: Accelerator::Tcg,
            reason: "No hardware accelerator is known for this host, so macOS runs emulated (TCG) and will be \
                     very slow."
                .into(),
        };
    };
    if !built(native) {
        return AccelChoice {
            accel: Accelerator::Tcg,
            reason: format!(
                "This QEMU was built without {}, so macOS runs emulated (TCG) and will be very slow.",
                native.as_str()
            ),
        };
    }
    if usable {
        AccelChoice {
            accel: native,
            reason: format!("Uses {} for hardware acceleration.", native.as_str()),
        }
    } else {
        AccelChoice {
            accel: Accelerator::Tcg,
            reason: format!("{why_not}, so macOS runs emulated (TCG) and will be very slow."),
        }
    }
}

/// Finds out what the host offers. `qemu_system` is asked which accelerators it was built with; on Windows it is
/// also started briefly with WHPX to see whether the hypervisor platform is on.
pub fn detect(qemu_system: &Path) -> HostAccel {
    let compiled = compiled_accelerators(qemu_system);
    let mut host = HostAccel {
        compiled,
        ..Default::default()
    };
    if cfg!(target_os = "linux") {
        host.kvm_usable = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok();
    }
    if cfg!(windows) && host.compiled.contains(&Accelerator::Whpx) {
        host.whpx_usable = whpx_probe(qemu_system);
    }
    if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        host.hvf_usable = Command::new("sysctl")
            .args(["-n", "kern.hv_support"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
            .unwrap_or(false);
    }
    host
}

/// Parses `qemu-system-x86_64 -accel help`: a header line, then one accelerator per line.
pub fn parse_accel_help(out: &str) -> Vec<Accelerator> {
    out.lines().filter_map(Accelerator::parse).collect()
}

fn compiled_accelerators(qemu_system: &Path) -> Vec<Accelerator> {
    let mut cmd = Command::new(qemu_system);
    cmd.args(["-accel", "help"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    super::process::hide_console(&mut cmd);
    cmd.output()
        .map(|o| parse_accel_help(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

/// Starts QEMU with WHPX and no machine for a moment: when the hypervisor platform is off, QEMU exits at once
/// ("WHPX: No accelerator found"); when it stays up, WHPX works.
fn whpx_probe(qemu_system: &Path) -> bool {
    let mut cmd = Command::new(qemu_system);
    cmd.args([
        "-accel",
        Accelerator::Whpx.qemu_option(),
        "-machine",
        "none",
        "-nodefaults",
        "-display",
        "none",
        "-monitor",
        "none",
        "-S",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    super::process::hide_console(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => return false,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    true
}

/// What the person is told when `kvm.ignore_msrs` is off.
pub const IGNORE_MSRS_NOTE: &str = "kvm.ignore_msrs is off, and macOS stops at boot without it. Turn it on with \
    `echo 1 | sudo tee /sys/module/kvm/parameters/ignore_msrs` (until the next reboot), and keep it on with \
    `options kvm ignore_msrs=1` in /etc/modprobe.d/kvm.conf";

/// A note for the person when the host is set up in a way macOS dislikes: under KVM, macOS reads model-specific
/// registers KVM does not emulate, and without `kvm.ignore_msrs=1` the guest stops at boot (a kernel panic or a
/// black screen right after the Apple logo).
pub fn host_notes(accel: Accelerator) -> Vec<String> {
    let mut notes = Vec::new();
    if accel == Accelerator::Kvm {
        if let Ok(v) = std::fs::read_to_string("/sys/module/kvm/parameters/ignore_msrs") {
            if v.trim() == "N" {
                notes.push(IGNORE_MSRS_NOTE.into());
            }
        }
    }
    if accel.is_slow() {
        notes.push(
            "no hardware acceleration: the guest runs emulated (TCG) and is very slow".into(),
        );
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accel_help_is_parsed() {
        let out = "Accelerators supported in QEMU binary:\ntcg\nkvm\n";
        assert_eq!(parse_accel_help(out), [Accelerator::Tcg, Accelerator::Kvm]);
    }

    #[test]
    fn forced_wins() {
        let c = choose(Some(Accelerator::Tcg), &HostAccel::default());
        assert_eq!(c.accel, Accelerator::Tcg);
        assert!(c.reason.contains("configuration"));
    }

    #[test]
    fn falls_back_to_tcg_with_a_reason() {
        let host = HostAccel {
            compiled: vec![Accelerator::Tcg],
            ..Default::default()
        };
        let c = choose(None, &host);
        assert_eq!(c.accel, Accelerator::Tcg);
        assert!(c.accel.is_slow());
        assert!(c.reason.contains("slow"), "{}", c.reason);
    }

    #[test]
    fn uses_the_native_hypervisor_when_usable() {
        let host = HostAccel {
            compiled: vec![
                Accelerator::Tcg,
                Accelerator::Kvm,
                Accelerator::Whpx,
                Accelerator::Hvf,
            ],
            kvm_usable: true,
            whpx_usable: true,
            hvf_usable: true,
        };
        let want = if cfg!(target_os = "linux") {
            Accelerator::Kvm
        } else if cfg!(windows) {
            Accelerator::Whpx
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            Accelerator::Hvf
        } else {
            Accelerator::Tcg
        };
        assert_eq!(choose(None, &host).accel, want);
        assert!(!Accelerator::Kvm.is_slow());
    }

    #[test]
    fn whpx_uses_the_userspace_irqchip() {
        assert_eq!(Accelerator::Whpx.qemu_option(), "whpx,kernel-irqchip=off");
        assert_eq!(Accelerator::parse(" KVM "), Some(Accelerator::Kvm));
        assert_eq!(Accelerator::parse("xen"), None);
    }
}
