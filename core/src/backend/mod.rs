//! Backends: what actually runs a device's VM.
//!
//! Two are planned (ADR-0030):
//!
//! - [`qemu`]: x86_64 macOS under QEMU with OpenCore, on Windows (WHPX), Linux (KVM) and Intel Macs (HVF). MAC-E2.
//! - [`vz`]: ARM macOS on Apple's Virtualization framework, on Apple-silicon Macs, porting DeviceLab's parked
//!   `apple_vz` helper. MAC-E7.
//!
//! Both are stubs in MAC-E1: every operation returns [`Error::NotImplemented`](crate::Error::NotImplemented).

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::device::Device;
use crate::error::Result;

pub mod qemu;
pub mod vz;

/// Which backend a device runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Qemu,
    Vz,
}

impl BackendKind {
    /// The backend this host uses: `vz` on Apple-silicon Macs, `qemu` everywhere else.
    pub fn for_host() -> Self {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            BackendKind::Vz
        } else {
            BackendKind::Qemu
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BackendKind::Qemu => "qemu",
            BackendKind::Vz => "vz",
        }
    }

    /// The newest macOS major version the backend can run, if it has a ceiling: macOS 26 is the last release for
    /// Intel, so x86_64 guests under QEMU stop there.
    pub fn max_macos_major(self) -> Option<u32> {
        match self {
            BackendKind::Qemu => Some(26),
            BackendKind::Vz => None,
        }
    }

    /// Why the backend cannot run on this host, or `None` when it can.
    pub fn unavailable_reason(self) -> Option<&'static str> {
        match self {
            // x86_64 macOS under QEMU on Apple silicon is emulated, not virtualised: far too slow to offer.
            BackendKind::Qemu if cfg!(all(target_os = "macos", target_arch = "aarch64")) => {
                Some("on Apple silicon the vz backend runs macOS instead")
            }
            BackendKind::Qemu => None,
            BackendKind::Vz if cfg!(all(target_os = "macos", target_arch = "aarch64")) => None,
            BackendKind::Vz => Some("Apple's Virtualization framework needs an Apple-silicon Mac"),
        }
    }

    /// A new instance of this backend.
    pub fn instantiate(self) -> Box<dyn Backend> {
        match self {
            BackendKind::Qemu => Box::new(qemu::QemuBackend::new()),
            BackendKind::Vz => Box::new(vz::VzBackend::new()),
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a backend does to a device. `dir` is the device's own directory in the store, where its disks,
/// firmware variables and snapshots live.
///
/// The [`Emulator`](crate::Emulator) drives the lifecycle and records state; a backend only acts and reports
/// success or failure. Each call blocks until the action is done (or has failed).
pub trait Backend: Send + Sync {
    /// Which backend this is.
    fn kind(&self) -> BackendKind;
    /// Makes the device's disk and firmware files in `dir`.
    fn create(&self, device: &Device, dir: &Path) -> Result<()>;
    /// Boots the VM.
    fn start(&self, device: &Device, dir: &Path) -> Result<()>;
    /// Shuts the VM down (gracefully first, then forcibly).
    fn stop(&self, device: &Device, dir: &Path) -> Result<()>;
    /// Returns the device to its clean state; a running device keeps running.
    fn reset(&self, device: &Device, dir: &Path) -> Result<()>;
    /// Saves a named snapshot of the device.
    fn snapshot(&self, device: &Device, dir: &Path, name: &str) -> Result<()>;
    /// Removes what [`create`](Self::create) made; the store removes `dir` itself afterwards.
    fn delete(&self, device: &Device, dir: &Path) -> Result<()>;
}

/// The body of every stub operation.
pub(crate) fn not_implemented<T>(kind: BackendKind, operation: &'static str) -> Result<T> {
    Err(crate::Error::NotImplemented {
        backend: kind.as_str(),
        operation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::DeviceSpec;

    #[test]
    fn exactly_one_backend_is_available_on_any_host() {
        let host = BackendKind::for_host();
        assert_eq!(host.unavailable_reason(), None);
        let other = match host {
            BackendKind::Qemu => BackendKind::Vz,
            BackendKind::Vz => BackendKind::Qemu,
        };
        assert!(other.unavailable_reason().is_some());
    }

    #[test]
    fn stubs_say_not_implemented() {
        let dir = Path::new("unused");
        for kind in [BackendKind::Qemu, BackendKind::Vz] {
            let backend = kind.instantiate();
            assert_eq!(backend.kind(), kind);
            let device = Device::new(DeviceSpec::new("stub", kind), kind);
            let results = [
                ("create", backend.create(&device, dir)),
                ("start", backend.start(&device, dir)),
                ("stop", backend.stop(&device, dir)),
                ("reset", backend.reset(&device, dir)),
                ("snapshot", backend.snapshot(&device, dir, "s1")),
                ("delete", backend.delete(&device, dir)),
            ];
            for (op, result) in results {
                let err = result.unwrap_err();
                assert!(err.is_not_implemented(), "{kind} {op}: {err}");
                assert_eq!(
                    err.to_string(),
                    format!("the {kind} backend does not implement {op} yet")
                );
            }
        }
    }

    #[test]
    fn qemu_stops_at_macos_26() {
        assert_eq!(BackendKind::Qemu.max_macos_major(), Some(26));
        assert_eq!(BackendKind::Vz.max_macos_major(), None);
    }
}
