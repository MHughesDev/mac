//! The macOS Emulator core.
//!
//! One core serves both clients of the emulator (ADR-0030, "one core per emulator"): the desktop window
//! (`app/`) and the headless mode that DeviceLab drives (`macos-emulator --headless`, `cli/`). Neither client
//! holds VM logic of its own.
//!
//! What is here (MAC-E1): the device spec, the lifecycle state machine (DeviceLab's lifecycle words), the
//! [`Backend`](backend::Backend) trait with its two planned backends as stubs (`qemu` and `vz`), the per-user
//! device store, and the [`Emulator`] facade that ties them together. No backend runs a VM yet: QEMU with
//! OpenCore is MAC-E2, the Virtualization-framework backend for Apple silicon is MAC-E7.

pub mod backend;
pub mod device;
pub mod emulator;
pub mod error;
pub mod spec;
pub mod state;
pub mod store;

pub use backend::{Backend, BackendKind};
pub use device::{Device, DeviceId};
pub use emulator::Emulator;
pub use error::{Error, Result};
pub use spec::{DeviceModel, DeviceSpec, DisplaySpec, ImageRef};
pub use state::{DeviceState, Event};
pub use store::DeviceStore;

/// The version of the core (and of the whole product: the workspace shares one version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
