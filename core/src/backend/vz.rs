//! The Virtualization-framework backend (planned, MAC-E7): real ARM macOS on Apple-silicon Macs.
//!
//! - It ports DeviceLab's parked `apple_vz` helper (ADR-0030, decided at acceptance) into this core, behind the
//!   same [`Backend`] trait and the same `devicelab-emu/1` contract as QEMU.
//! - It runs macOS versions after 26, which x86_64 guests cannot.
//! - It needs Apple silicon and Apple's `com.apple.security.virtualization` entitlement.

use std::path::Path;

use super::{not_implemented, Backend, BackendKind};
use crate::device::Device;
use crate::error::Result;

/// The Virtualization-framework backend. A stub: every operation returns [`Error::NotImplemented`](crate::Error::NotImplemented).
#[derive(Debug, Default)]
pub struct VzBackend {}

impl VzBackend {
    pub fn new() -> Self {
        VzBackend {}
    }
}

impl Backend for VzBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Vz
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
    fn reset(&self, _device: &Device, _dir: &Path, _running: bool) -> Result<()> {
        not_implemented(self.kind(), "reset")
    }
    fn snapshot(&self, _device: &Device, _dir: &Path, _name: &str) -> Result<()> {
        not_implemented(self.kind(), "snapshot")
    }
    fn delete(&self, _device: &Device, _dir: &Path) -> Result<()> {
        not_implemented(self.kind(), "delete")
    }
}
