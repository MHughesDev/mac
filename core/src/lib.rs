//! The macOS Emulator core.
//!
//! One core serves both clients of the emulator (ADR-0030, "one core per emulator"): the desktop window
//! (`app/`) and the headless mode that DeviceLab drives (`macos-emulator --headless`, `cli/`). Neither client
//! holds VM logic of its own.
//!
//! What is here: the device spec, the lifecycle state machine (DeviceLab's lifecycle words), the
//! [`Backend`](backend::Backend) trait with its two backends, the per-user device store, the [`Emulator`] facade
//! that ties them together, and a small RFB (VNC) client for the device's screen ([`rfb`]).
//!
//! - The `qemu` backend (MAC-E2) runs the VM: machine definition, acceleration, disks, lifecycle, snapshots and
//!   resource limits. [`macos`] (MAC-E3) gets macOS onto it: OpenCore, the recovery download, the OSK key, the
//!   install flow and the guest agent's provisioning.
//! - The `vz` backend (MAC-E7), Apple's Virtualization framework on Apple silicon, drives the `vz-helper` Swift
//!   process: install from an IPSW, a picture-stream screen ([`frames`]), input, the guest agent's vsock, and
//!   snapshots.

pub mod backend;
pub mod bundled;
pub mod device;
pub mod disk;
pub mod display;
pub mod emulator;
pub mod error;
pub mod frames;
pub mod macos;
pub mod rfb;
pub mod spec;
pub mod state;
pub mod store;

pub use backend::{
    Applied, Backend, BackendKind, MacModel, MacosRelease, RuntimeInfo, SnapshotInfo, VncEndpoint,
};
pub use device::{Device, DeviceId};
pub use display::{DisplayEvent, DisplaySession};
pub use emulator::Emulator;
pub use error::{Error, Result};
pub use macos::setup::{GuestProbe, SetupSignals, SetupState};
pub use spec::{DeviceModel, DeviceSpec, DisplaySpec, ImageRef};
pub use state::{DeviceState, Event};
pub use store::DeviceStore;

/// The version of the core (and of the whole product: the workspace shares one version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
