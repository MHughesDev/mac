//! The QEMU backend (planned, MAC-E2): real macOS as an x86_64 guest under QEMU with OpenCore.
//!
//! - Machine: q35, virtio disk and network, QEMU's VNC display (which headless mode hands to DeviceLab as the
//!   RFB endpoint, MAC-E4).
//! - Acceleration per host: WHPX on Windows, KVM on Linux, HVF on Intel Macs.
//! - Guests stop at macOS 26, the last release for Intel.
//! - The OSK key is never committed: the emulator asks for it once at first setup and keeps it in the OS keychain
//!   (MAC-E3).

use std::path::Path;

use super::{not_implemented, Backend, BackendKind};
use crate::device::Device;
use crate::error::Result;

/// The QEMU backend. A stub: every operation returns [`Error::NotImplemented`](crate::Error::NotImplemented).
#[derive(Debug, Default)]
pub struct QemuBackend {}

impl QemuBackend {
    pub fn new() -> Self {
        QemuBackend {}
    }
}

impl Backend for QemuBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Qemu
    }
    fn create(&self, _device: &Device, _dir: &Path) -> Result<()> {
        not_implemented(self.kind(), "create")
    }
    fn start(&self, _device: &Device, _dir: &Path) -> Result<()> {
        not_implemented(self.kind(), "start")
    }
    fn stop(&self, _device: &Device, _dir: &Path) -> Result<()> {
        not_implemented(self.kind(), "stop")
    }
    fn reset(&self, _device: &Device, _dir: &Path) -> Result<()> {
        not_implemented(self.kind(), "reset")
    }
    fn snapshot(&self, _device: &Device, _dir: &Path, _name: &str) -> Result<()> {
        not_implemented(self.kind(), "snapshot")
    }
    fn delete(&self, _device: &Device, _dir: &Path) -> Result<()> {
        not_implemented(self.kind(), "delete")
    }
}
