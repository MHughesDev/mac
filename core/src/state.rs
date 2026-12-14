//! The device lifecycle: the same states and events as DeviceLab's lab FSM (`apps/api/app/lab/fsm.py`, ADR-0010),
//! so a device reads the same in the emulator's window and in DeviceLab.
//!
//! ```text
//! creating -> stopped <-> starting -> running -> stopping -> stopped
//! running/stopped -> resetting -> running/stopped
//! running -> quarantined (failed health checks) ; resetting -> quarantined (a failed reset)
//! quarantined -> starting | resetting | stopping
//! any -> error ; any -> deleting -> (record removed)
//! ```

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Where a device is in its lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceState {
    Creating,
    Stopped,
    Starting,
    Running,
    Stopping,
    Resetting,
    /// Failed its health checks (or a reset failed): only a restart or a reset clears it.
    Quarantined,
    Error,
    Deleting,
}

impl DeviceState {
    /// Every state, in DeviceLab's order.
    pub const ALL: [DeviceState; 9] = [
        DeviceState::Creating,
        DeviceState::Stopped,
        DeviceState::Starting,
        DeviceState::Running,
        DeviceState::Stopping,
        DeviceState::Resetting,
        DeviceState::Quarantined,
        DeviceState::Error,
        DeviceState::Deleting,
    ];

    /// The lifecycle word, as DeviceLab spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceState::Creating => "creating",
            DeviceState::Stopped => "stopped",
            DeviceState::Starting => "starting",
            DeviceState::Running => "running",
            DeviceState::Stopping => "stopping",
            DeviceState::Resetting => "resetting",
            DeviceState::Quarantined => "quarantined",
            DeviceState::Error => "error",
            DeviceState::Deleting => "deleting",
        }
    }

    /// States in which the VM's processes may be running.
    pub fn is_alive(self) -> bool {
        matches!(
            self,
            DeviceState::Starting
                | DeviceState::Running
                | DeviceState::Stopping
                | DeviceState::Resetting
                | DeviceState::Quarantined
        )
    }

    /// The state `event` leads to from this one, or `None` when the event does not fit.
    pub fn next(self, event: Event) -> Option<DeviceState> {
        use DeviceState as S;
        use Event as E;
        let dest = match (event, self) {
            (E::Created, S::Creating) => S::Stopped,
            (E::Start, S::Stopped | S::Error | S::Quarantined) => S::Starting,
            (E::Started, S::Starting) => S::Running,
            (E::Stop, S::Running | S::Starting | S::Resetting | S::Error | S::Quarantined) => {
                S::Stopping
            }
            (E::Stopped, S::Stopping | S::Starting | S::Running | S::Error) => S::Stopped,
            (E::Reset, S::Running | S::Stopped | S::Error | S::Quarantined) => S::Resetting,
            (E::ResetRunning, S::Resetting) => S::Running,
            (E::ResetStopped, S::Resetting) => S::Stopped,
            (E::Quarantine, S::Running) => S::Quarantined,
            (E::ResetFailed, S::Resetting) => S::Quarantined,
            (E::Fail, s) if s != S::Deleting => S::Error,
            (E::Delete, s) if s != S::Deleting => S::Deleting,
            (
                E::ObservedRunning,
                S::Running | S::Starting | S::Stopped | S::Error | S::Resetting,
            ) => S::Running,
            (
                E::ObservedStopped,
                S::Running
                | S::Starting
                | S::Stopping
                | S::Stopped
                | S::Resetting
                | S::Quarantined
                | S::Error,
            ) => S::Stopped,
            _ => return None,
        };
        Some(dest)
    }

    /// Like [`next`](Self::next), but an event that does not fit is an [`Error::InvalidTransition`].
    pub fn apply(self, event: Event) -> Result<DeviceState> {
        self.next(event)
            .ok_or(Error::InvalidTransition { state: self, event })
    }
}

impl fmt::Display for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What happens to a device: an action someone asks for (`Start`, `Stop`, `Reset`, `Delete`), or an outcome the
/// backend reports (`Started`, `Stopped`, `Fail`, ...). The names are DeviceLab's FSM triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Created,
    Start,
    Started,
    Stop,
    Stopped,
    Reset,
    ResetRunning,
    ResetStopped,
    Quarantine,
    ResetFailed,
    Fail,
    Delete,
    ObservedRunning,
    ObservedStopped,
}

impl Event {
    /// The trigger name, as DeviceLab spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Event::Created => "created",
            Event::Start => "start",
            Event::Started => "started",
            Event::Stop => "stop",
            Event::Stopped => "stopped",
            Event::Reset => "reset",
            Event::ResetRunning => "reset_running",
            Event::ResetStopped => "reset_stopped",
            Event::Quarantine => "quarantine",
            Event::ResetFailed => "reset_failed",
            Event::Fail => "fail",
            Event::Delete => "delete",
            Event::ObservedRunning => "observed_running",
            Event::ObservedStopped => "observed_stopped",
        }
    }
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::DeviceState as S;
    use super::Event as E;

    #[test]
    fn happy_path_matches_devicelab() {
        let mut s = S::Creating;
        for (event, want) in [
            (E::Created, S::Stopped),
            (E::Start, S::Starting),
            (E::Started, S::Running),
            (E::Reset, S::Resetting),
            (E::ResetRunning, S::Running),
            (E::Stop, S::Stopping),
            (E::Stopped, S::Stopped),
            (E::Delete, S::Deleting),
        ] {
            s = s.apply(event).unwrap();
            assert_eq!(s, want, "after {event}");
        }
    }

    #[test]
    fn invalid_transitions_are_refused() {
        assert!(S::Creating.next(E::Start).is_none());
        assert!(S::Running.next(E::Start).is_none());
        assert!(S::Stopped.next(E::Stop).is_none());
        assert!(S::Deleting.next(E::Fail).is_none());
        assert!(S::Deleting.next(E::Delete).is_none());
        let err = S::Running.apply(E::Start).unwrap_err();
        assert_eq!(err.to_string(), "cannot start a device that is running");
    }

    #[test]
    fn any_state_but_deleting_can_fail_or_be_deleted() {
        for s in S::ALL {
            let can = s != S::Deleting;
            assert_eq!(s.next(E::Fail).is_some(), can, "{s} fail");
            assert_eq!(s.next(E::Delete).is_some(), can, "{s} delete");
        }
    }

    #[test]
    fn quarantine_is_cleared_only_by_restart_reset_or_stop() {
        let q = S::Running.apply(E::Quarantine).unwrap();
        assert_eq!(q, S::Quarantined);
        assert_eq!(q.next(E::Start), Some(S::Starting));
        assert_eq!(q.next(E::Reset), Some(S::Resetting));
        assert_eq!(q.next(E::Stop), Some(S::Stopping));
        assert_eq!(q.next(E::ObservedRunning), None);
        assert_eq!(S::Resetting.next(E::ResetFailed), Some(S::Quarantined));
    }

    #[test]
    fn words_serialize_as_devicelab_spells_them() {
        for s in S::ALL {
            assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{s}\""));
        }
        assert_eq!(
            serde_json::to_string(&E::ResetRunning).unwrap(),
            "\"reset_running\""
        );
        assert!(S::Running.is_alive());
        assert!(!S::Stopped.is_alive());
    }
}
