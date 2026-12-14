//! The setup phase (emulator-protocol.md, Setup): getting macOS onto a new device.
//!
//! Installing macOS under QEMU is MAC-E3's work (OpenCore, the recovery download, the baseline). This module is the
//! seam between that flow and the protocol: the device record's `setup` field and its events live here and in
//! `server.rs`; what the flow itself does is a [`SetupFlow`]. [`InteractiveSetup`] is what runs until MAC-E3
//! replaces it: every image is `interactive`, a person finishes the installer on the screen, and
//! [`Server::finish_setup`](super::server::Server::finish_setup) is the hook that marks it done.

use macos_emulator_core::backend::qemu::CLEAN_SNAPSHOT;
use macos_emulator_core::{DeviceId, Emulator, Result};

/// A device's setup phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setup {
    /// The OS is not set up yet; starting the device boots into the installer.
    Required,
    /// The device runs the installer now.
    InProgress,
    /// Setup is finished, the guest provisioned and the baseline taken.
    Done,
}

impl Setup {
    pub fn as_str(self) -> &'static str {
        match self {
            Setup::Required => "required",
            Setup::InProgress => "in_progress",
            Setup::Done => "done",
        }
    }
}

/// How a progress report reaches DeviceLab: `(stage, fraction)`, the fraction `None` when unknown.
pub type Progress<'a> = &'a dyn Fn(&str, Option<f64>);

/// What installing macOS and taking the baseline involve.
pub trait SetupFlow: Send + Sync {
    /// Whether devices made from this image finish setup without a person: `create` then leaves `setup` `done`.
    fn automatic(&self, image: &str) -> bool;

    /// Installs the OS on a new device whose image is automatic (`create` runs it while the device is `creating`).
    /// The default has nothing to install.
    fn install(&self, _emulator: &Emulator, _id: &DeviceId, _progress: Progress<'_>) -> Result<()> {
        Ok(())
    }

    /// Whether the guest says its setup is finished: the guest agent has dialed in and answered `health`. The server
    /// asks every few seconds while a device runs its setup, and finishes the setup when this is true. The default
    /// never says so (a person finishes setup through [`Server::finish_setup`](super::server::Server::finish_setup)).
    fn guest_finished(&self, _emulator: &Emulator, _id: &DeviceId, _guest_token: &str) -> bool {
        false
    }

    /// Takes the device's baseline once its setup is finished (the guest is provisioned with `guest_token`): what
    /// `reset` returns to. Called by [`Server::finish_setup`](super::server::Server::finish_setup).
    fn take_baseline(&self, emulator: &Emulator, id: &DeviceId, _guest_token: &str) -> Result<()>;
}

/// The flow until MAC-E3 lands: a person installs macOS on the device's screen; the baseline is the `clean`
/// snapshot the core's `reset` returns to.
#[derive(Clone, Copy, Debug, Default)]
pub struct InteractiveSetup;

impl SetupFlow for InteractiveSetup {
    fn automatic(&self, _image: &str) -> bool {
        false
    }

    fn take_baseline(&self, emulator: &Emulator, id: &DeviceId, _guest_token: &str) -> Result<()> {
        emulator.snapshot(id, CLEAN_SNAPSHOT)
    }
}

/// The real QEMU flow (MAC-E3): the person (or DeviceLab's automation) installs macOS on the device's screen, the
/// provisioning disk puts the guest agent in, and the agent dials out to the emulator over the guest's network
/// (`guest-dialout`). The first `health` it answers with the device's token means installation and first boot are
/// done: the `clean` baseline is taken of the running VM, the core marks its own setup `done`, and the server sends
/// the `setup` event. This is the same signal MAC-E7 uses on the Virtualization framework.
#[derive(Clone, Copy, Debug, Default)]
pub struct QemuSetup;

impl SetupFlow for QemuSetup {
    fn automatic(&self, _image: &str) -> bool {
        false
    }

    fn guest_finished(&self, emulator: &Emulator, id: &DeviceId, token: &str) -> bool {
        let Ok(Some(rt)) = emulator.runtime(id) else {
            return false;
        };
        let Some(port) = rt.guest_channel else {
            return false;
        };
        super::guest::call(
            port,
            token,
            "health",
            serde_json::json!({}),
            std::time::Duration::from_secs(2),
        )
        .is_ok()
    }

    fn take_baseline(&self, emulator: &Emulator, id: &DeviceId, _guest_token: &str) -> Result<()> {
        emulator.finish_setup_running(id).map(drop)
    }
}
