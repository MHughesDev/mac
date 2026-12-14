//! STUB: the `devicelab-emu/1` control endpoint that headless mode will serve (MAC-E4).
//!
//! The protocol is being specified in DeviceLab (DL-E1, `docs/api/emulator-protocol.md`): loopback only, a
//! per-run token, JSON lines, the same conventions as `devicelab-guest/1`. It covers discovery (`hello`), the
//! lifecycle (`create`, `start`, `stop`, `reset`, `snapshot`, `delete`), resources, live settings, the screen
//! (QEMU's VNC as an RFB endpoint), input and the guest bridge to the in-guest agent. Each method maps onto the
//! core's [`Emulator`](macos_emulator_core::Emulator); none of it is implemented here until the spec and its
//! conformance vectors land and are pinned into this repo.

use macos_emulator_core::Emulator;

/// The protocol name and major version headless mode will speak.
pub const PROTOCOL: &str = "devicelab-emu/1";

/// Why [`serve`] cannot run yet.
pub const NOT_IMPLEMENTED: &str =
    "devicelab-emu/1 is not implemented yet (MAC-E4, after DeviceLab specifies it in DL-E1)";

/// Serves `devicelab-emu/1` for `emulator` until DeviceLab disconnects. Not implemented: always an error.
pub fn serve(_emulator: &Emulator) -> Result<(), &'static str> {
    Err(NOT_IMPLEMENTED)
}
