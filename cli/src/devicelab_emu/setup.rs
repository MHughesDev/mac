//! The setup phase (emulator-protocol.md, Setup): getting macOS onto a new device.
//!
//! Installing macOS under QEMU is MAC-E3's work (OpenCore, the recovery download, the baseline). This module is the
//! seam between that flow and the protocol: the device record's `setup` field and its events live here and in
//! `server.rs`; what the flow itself does is a [`SetupFlow`]. [`InteractiveSetup`] is what runs until MAC-E3
//! replaces it: every image is `interactive`, a person finishes the installer on the screen, and
//! [`Server::finish_setup`](super::server::Server::finish_setup) is the hook that marks it done.

use std::time::Duration;

use macos_emulator_core::backend::qemu::CLEAN_SNAPSHOT;
use macos_emulator_core::{DeviceId, Emulator, Result};

use super::guest;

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

    /// Whether `create` installs the OS itself while the device is `creating` (with `progress` events). Default: when
    /// the image is automatic. The Virtualization framework installs from an IPSW but still needs a person for
    /// Setup Assistant, so its images are interactive and install.
    fn installs(&self, image: &str) -> bool {
        self.automatic(image)
    }

    /// Installs the OS on a new device (`create` runs it while the device is `creating`, when
    /// [`installs`](Self::installs)). The default has nothing to install.
    fn install(&self, _emulator: &Emulator, _id: &DeviceId, _progress: Progress<'_>) -> Result<()> {
        Ok(())
    }

    /// Whether a running device whose setup is `in_progress` has finished it: polled by the server every few
    /// seconds, which then calls [`take_baseline`](Self::take_baseline) and marks `setup` `done`. `guest_channel` is
    /// the loopback port of the guest agent's byte stream, when the device has one. The default never finishes (the
    /// hook [`Server::finish_setup`](super::server::Server::finish_setup) does).
    fn finished(
        &self,
        _emulator: &Emulator,
        _id: &DeviceId,
        _guest_token: &str,
        _guest_channel: Option<u16>,
    ) -> bool {
        false
    }

    /// Probe on this run's channel. Custom flows that do not talk to the
    /// guest retain the original port-based callback.
    fn finished_on(
        &self,
        emulator: &Emulator,
        id: &DeviceId,
        guest_token: &str,
        channel: Option<guest::Channel>,
    ) -> bool {
        self.finished(emulator, id, guest_token, channel.map(|ch| ch.port))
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
/// (`guest-dialout`, `10.0.2.100:7070`, relayed by QEMU to the loopback channel). The first `health` it answers with
/// the device's token means installation and first boot are done: the `clean` baseline is taken of the running VM,
/// the core marks its own setup `done`, and the server sends the `setup` event. The same signal as [`VzSetup`].
#[derive(Clone, Copy, Debug, Default)]
pub struct QemuSetup;

impl SetupFlow for QemuSetup {
    fn automatic(&self, _image: &str) -> bool {
        false
    }

    fn finished(
        &self,
        _emulator: &Emulator,
        _id: &DeviceId,
        guest_token: &str,
        guest_channel: Option<u16>,
    ) -> bool {
        self.finished_on(
            _emulator,
            _id,
            guest_token,
            guest_channel.map(guest::Channel::new),
        )
    }

    fn finished_on(
        &self,
        _emulator: &Emulator,
        _id: &DeviceId,
        guest_token: &str,
        channel: Option<guest::Channel>,
    ) -> bool {
        guest_ready(guest_token, channel)
    }

    fn take_baseline(&self, emulator: &Emulator, id: &DeviceId, _guest_token: &str) -> Result<()> {
        emulator.finish_setup_running(id).map(drop)
    }
}

/// The setup of a Virtualization device: macOS is installed from an IPSW at `create`; at the first start a person
/// finishes Setup Assistant and installs the guest agent from the shared folder (its `INSTALL.txt`); the setup is
/// finished when the agent answers on vsock with the device's guest token. Then the baseline is the `clean`
/// snapshot (with the VM's memory, taken live), and the token leaves the shared folder.
#[derive(Clone, Copy, Debug, Default)]
pub struct VzSetup;

impl SetupFlow for VzSetup {
    fn automatic(&self, _image: &str) -> bool {
        false
    }

    fn installs(&self, _image: &str) -> bool {
        true
    }

    fn install(&self, emulator: &Emulator, id: &DeviceId, progress: Progress<'_>) -> Result<()> {
        emulator.install(id, progress)
    }

    fn finished(
        &self,
        _emulator: &Emulator,
        _id: &DeviceId,
        guest_token: &str,
        guest_channel: Option<u16>,
    ) -> bool {
        self.finished_on(
            _emulator,
            _id,
            guest_token,
            guest_channel.map(guest::Channel::new),
        )
    }

    fn finished_on(
        &self,
        _emulator: &Emulator,
        _id: &DeviceId,
        guest_token: &str,
        channel: Option<guest::Channel>,
    ) -> bool {
        guest_ready(guest_token, channel)
    }

    fn take_baseline(&self, emulator: &Emulator, id: &DeviceId, _guest_token: &str) -> Result<()> {
        emulator.snapshot(id, CLEAN_SNAPSHOT)?;
        let dir = emulator.store().device_dir(id)?;
        macos_emulator_core::backend::vz::mark_setup_done(&dir)
    }
}

/// A successful RPC can still report a guest that is unable to do its work.
/// Never seal that state as the clean reset baseline.
fn guest_ready(token: &str, channel: Option<guest::Channel>) -> bool {
    channel.is_some_and(|ch| {
        ch.call(
            token,
            "health",
            serde_json::json!({}),
            Duration::from_secs(3),
        )
        .is_ok_and(|result| result["ok"] == true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener};

    #[test]
    fn only_positive_guest_health_finishes_setup() {
        for (result, ready) in [
            (json!({"ok":false}), false),
            (json!({"ok":"true"}), false),
            (json!({}), false),
            (json!({"ok":true}), true),
        ] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let channel = guest::Channel::new(listener.local_addr().unwrap().port());
            let agent = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
                for (method, answer) in [
                    ("hello", json!({"protocol":"devicelab-guest/1"})),
                    ("health", result),
                ] {
                    let request: serde_json::Value =
                        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
                    assert_eq!(request["method"], method);
                    writeln!(socket, "{}", json!({"id":request["id"],"result":answer})).unwrap();
                }
            });
            assert_eq!(guest_ready("test-device", Some(channel)), ready);
            agent.join().unwrap();
        }
    }
}
