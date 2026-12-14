//! Errors of the core.

use std::path::PathBuf;

use crate::state::{DeviceState, Event};

/// Everything a core operation can fail with.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The backend does not implement this operation yet (every backend, until MAC-E2 and MAC-E7).
    #[error("the {backend} backend does not implement {operation} yet")]
    NotImplemented {
        backend: &'static str,
        operation: &'static str,
    },
    /// The backend cannot run on this host (for example `vz` anywhere but on Apple silicon).
    #[error("the {backend} backend is not available on this host: {reason}")]
    BackendUnavailable {
        backend: &'static str,
        reason: &'static str,
    },
    /// The device spec breaks a rule; the message says which.
    #[error("invalid device spec: {0}")]
    InvalidSpec(String),
    /// The action does not fit the device's state.
    #[error("cannot {event} a device that is {state}")]
    InvalidTransition { state: DeviceState, event: Event },
    /// No device with this id in the store.
    #[error("no device with id {0}")]
    NotFound(String),
    /// The system reports no per-user data directory (and no override was given).
    #[error("this system has no per-user data directory; set MACOS_EMULATOR_DATA_DIR")]
    NoDataDir,
    /// Reading or writing the store failed.
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// A device record in the store could not be read or written as JSON.
    #[error("device record {path}: {source}")]
    Record {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }

    /// Whether this is [`Error::NotImplemented`]: nothing was done, so the device's state is unchanged.
    pub fn is_not_implemented(&self) -> bool {
        matches!(self, Error::NotImplemented { .. })
    }
}

/// The core's result type.
pub type Result<T> = std::result::Result<T, Error>;
