//! `devicelab-emu/1`: the protocol DeviceLab drives `macos-emulator --headless` with (`docs/api/emulator-protocol.md`
//! in the device_lab repository; ADR-0030).
//!
//! - [`launch`]: the command line, the token, the ready line and the end of the process.
//! - [`server`]: connections, the request envelope and every method.
//! - [`wire`]: the framing and the error codes. [`catalog`]: what `hello` lists. [`device`]: a device as the
//!   protocol sees it. [`setup`]: the seam MAC-E3's install flow plugs into. [`guest`]: the guest channel.
//!   [`input`]: key and pointer events. [`logs`], [`time`]: the log and its timestamps.
//!
//! The guest channel is a virtio-serial port (`com.devicelab.guest`) served by QEMU as a loopback TCP socket, because
//! a macOS guest under QEMU has no vsock driver and QEMU's vsock device is Linux-only. `guest_connect` relays to it
//! and says `vsock-lines`, which names the guest protocol's framing, not the carrier. See `docs/` and the README.

pub mod catalog;
pub mod device;
pub mod guest;
pub mod input;
pub mod launch;
pub mod logs;
pub mod server;
pub mod setup;
pub mod time;
pub mod wire;

pub use server::{Cause, Server, ServerConfig};

/// The protocol this module speaks.
pub const PROTOCOL: &str = "devicelab-emu/1";
