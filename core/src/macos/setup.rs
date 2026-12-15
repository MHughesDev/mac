//! A device's setup phase, beside its lifecycle state.
//!
//! macOS cannot be installed without somebody driving the installer, so a device made from a recovery image has a
//! **setup phase** (DeviceLab's `devicelab-emu/1` protocol, "Setup"):
//!
//! | `setup` | Meaning |
//! | --- | --- |
//! | `required` | macOS is not installed. Starting the device boots the installer |
//! | `in_progress` | The installer or first boot is running; the person finishes it on the device's screen |
//! | `done` | Installed, first-booted, provisioned; the `clean` snapshot is taken |
//!
//! ```text
//! create (recovery image) ─▶ required ──start──▶ in_progress ──finished detected──▶ done
//!        (disk image) ──────────────────────────────────────────────────────────────▶ done
//! reset before done: back to required (the blank disk and the installer again)
//! ```
//!
//! ## How the end of setup is detected
//!
//! There is no host-side signal that is both reliable and available before the guest agent is installed, so three
//! are combined ([`assess`]):
//!
//! 1. **Installed bytes (a hint).** macOS writes about 10 to 20 GiB when it installs. The system disk's allocated
//!    size reaching [`INSTALLED_MIN_BYTES`] says "the installer has copied the system", and the window can show
//!    install progress from it. It is a hint: a half-finished install passes the threshold too.
//! 2. **The guest agent answers (authoritative, automatic).** After the first boot of the installed system the agent
//!    (installed by the first-boot hook in the provisioning disk) answers `hello` with the device's token. That
//!    proves the installed system booted and was provisioned. The transport to the agent belongs to the headless
//!    protocol (MAC-E4), so this is a [`GuestProbe`] that the core calls and that MAC-E4 implements.
//! 3. **The person says so (always available).** [`Emulator::complete_setup`](crate::Emulator::complete_setup),
//!    for when the agent is not installed (the manual path) or not reachable yet.
//!
//! Setup is finished when (the agent answers **and** the installed-bytes hint holds) or the person confirms. Then
//! the emulator stops the device, removes the installer and provisioning disks (the token goes with the latter) and
//! takes the `clean` snapshot: the baseline that [`reset`](crate::Emulator::reset) returns to.
//!
//! ## Automation goal, and what is left
//!
//! Goal: no human in the loop from "create" to a provisioned desktop. Done: the recovery download, the install disk,
//! OpenCore, the identity, the agent staging script and the detection above. Left:
//!
//! - driving the installer's screens (language, Disk Utility "erase", the install target, Setup Assistant) through
//!   the VNC screen with keyboard and pointer input;
//! - typing the `stage-for-first-boot.sh` command into the installer's Terminal the same way;
//! - detecting Setup Assistant versus the desktop from the framebuffer, as a fourth signal;
//! - the agent probe over the guest bridge (MAC-E4).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::device::Device;

/// The system disk's allocated size from which the install counts as copied: 8 GiB.
pub const INSTALLED_MIN_BYTES: u64 = 8 << 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    Required,
    InProgress,
    /// Also what a device record without a `setup` field means (made before MAC-E3).
    #[default]
    Done,
}

impl SetupState {
    pub fn as_str(self) -> &'static str {
        match self {
            SetupState::Required => "required",
            SetupState::InProgress => "in_progress",
            SetupState::Done => "done",
        }
    }
}

impl std::fmt::Display for SetupState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the host can observe about an install.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetupSignals {
    /// The system disk's allocated size.
    pub installed_bytes: u64,
    /// The guest agent answered with the device's token.
    pub agent_ready: bool,
}

impl SetupSignals {
    /// The install copied the system (see the module docs: a hint).
    pub fn installed(&self) -> bool {
        self.installed_bytes >= INSTALLED_MIN_BYTES
    }
}

/// Asks the guest whether its agent is up. MAC-E4 implements it over the guest bridge.
pub trait GuestProbe: Send + Sync + std::fmt::Debug {
    /// True when the agent in the guest answered `hello` with this device's token.
    fn agent_ready(&self, device: &Device, dir: &Path) -> bool;
}

/// The probe until the guest bridge exists: never ready.
#[derive(Debug, Default)]
pub struct NoGuestProbe;

impl GuestProbe for NoGuestProbe {
    fn agent_ready(&self, _: &Device, _: &Path) -> bool {
        false
    }
}

/// What to do about a device's setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assessment {
    /// Nothing to do: not in progress, or not finished yet.
    Waiting,
    /// Setup is finished: take the baseline and mark it done.
    Finished,
}

/// Decides whether setup is finished. `confirmed`: the person said so.
pub fn assess(state: SetupState, signals: &SetupSignals, confirmed: bool) -> Assessment {
    if state != SetupState::InProgress {
        return Assessment::Waiting;
    }
    if confirmed || (signals.agent_ready && signals.installed()) {
        Assessment::Finished
    } else {
        Assessment::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn s(installed_gib: u64, agent: bool) -> SetupSignals {
        SetupSignals {
            installed_bytes: installed_gib * GIB,
            agent_ready: agent,
        }
    }

    #[test]
    fn words_match_the_protocol() {
        for (state, text) in [
            (SetupState::Required, "required"),
            (SetupState::InProgress, "in_progress"),
            (SetupState::Done, "done"),
        ] {
            assert_eq!(state.to_string(), text);
            assert_eq!(
                serde_json::to_string(&state).unwrap(),
                format!("\"{text}\"")
            );
        }
        assert_eq!(SetupState::default(), SetupState::Done);
    }

    #[test]
    fn setup_finishes_on_the_agent_plus_the_install_or_on_the_persons_word() {
        use Assessment::*;
        use SetupState::*;
        assert_eq!(assess(InProgress, &s(0, false), false), Waiting);
        assert_eq!(
            assess(InProgress, &s(15, false), false),
            Waiting,
            "installed bytes alone are a hint"
        );
        assert_eq!(
            assess(InProgress, &s(2, true), false),
            Waiting,
            "an agent without an install is not enough"
        );
        assert_eq!(assess(InProgress, &s(15, true), false), Finished);
        assert_eq!(assess(InProgress, &s(8, true), false), Finished);
        assert_eq!(assess(InProgress, &s(0, false), true), Finished);
        // Only an in-progress setup finishes.
        assert_eq!(assess(Required, &s(15, true), true), Waiting);
        assert_eq!(assess(Done, &s(15, true), true), Waiting);
    }

    #[test]
    fn the_install_hint() {
        assert!(!s(7, false).installed());
        assert!(s(8, false).installed());
    }
}
