//! Errors of the core.

use std::path::PathBuf;

use crate::state::{DeviceState, Event};

/// Everything a core operation can fail with.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The backend does not implement this operation yet (the `vz` backend, until MAC-E7).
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
    /// A program the backend needs (for example `qemu-system-x86_64` or `qemu-img`) was not found; `hint` says
    /// where it looked and how to point the emulator at it.
    #[error("{tool} was not found: {hint}")]
    MissingTool { tool: String, hint: String },
    /// The backend tried and failed (QEMU exited, QMP answered with an error, a timeout); the message says what.
    #[error("{backend}: {message}")]
    Backend {
        backend: &'static str,
        message: String,
    },
    /// There is not enough free disk space for what was asked (copying a device's disk).
    #[error("not enough free disk space: {} needed, {} free on the drive holding {}", gib(.needed), gib(.available), .path.display())]
    InsufficientSpace {
        path: PathBuf,
        needed: u64,
        available: u64,
    },
    /// The device spec breaks a rule; the message says which.
    #[error("invalid device spec: {0}")]
    InvalidSpec(String),
    /// The action does not fit the device's state.
    #[error("cannot {event} a device that is {state}")]
    InvalidTransition { state: DeviceState, event: Event },
    /// A device with this id is already in the store.
    #[error("a device with id {0} already exists")]
    AlreadyExists(String),
    /// No device with this id in the store.
    #[error("no device with id {0}")]
    NotFound(String),
    /// The OSK key (the Apple SMC key a macOS guest asks for) is not in the OS keychain yet. The person is asked for
    /// it once, at first setup; see [`macos::osk`](crate::macos::osk).
    #[error(
        "the OSK key has not been entered yet: it is asked for once at first setup and kept in the system keychain"
    )]
    OskRequired,
    /// The OSK key is not in the expected format (the message says what is wrong, never the key itself).
    #[error("invalid OSK key: {0}")]
    InvalidOsk(String),
    /// Downloading something failed (a pinned asset, Apple's recovery image); `what` names it.
    #[error("downloading {what}: {message}")]
    Download { what: String, message: String },
    /// Building the OpenCore disk, the installer disk or the provisioning disk failed.
    #[error("provisioning: {0}")]
    Provision(String),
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

/// Bytes as GiB with one decimal, for messages.
fn gib(bytes: &u64) -> String {
    format!("{:.1} GiB", *bytes as f64 / (1u64 << 30) as f64)
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Error::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn download(what: impl Into<String>, message: impl Into<String>) -> Self {
        Error::Download {
            what: what.into(),
            message: message.into(),
        }
    }

    pub(crate) fn backend(backend: &'static str, message: impl Into<String>) -> Self {
        Error::Backend {
            backend,
            message: message.into(),
        }
    }

    /// Whether this is [`Error::NotImplemented`]: nothing was done, so the device's state is unchanged.
    pub fn is_not_implemented(&self) -> bool {
        matches!(self, Error::NotImplemented { .. })
    }
}

/// The core's result type.
pub type Result<T> = std::result::Result<T, Error>;
