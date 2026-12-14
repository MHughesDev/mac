//! A device: its spec, its lifecycle state and the backend it runs on.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::backend::BackendKind;
use crate::spec::DeviceSpec;
use crate::state::DeviceState;

/// A device's id. The emulator itself makes random UUIDs; in headless mode DeviceLab chooses the id
/// (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, which a UUID matches). The store derives the device's directory name
/// from it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

impl DeviceId {
    pub fn random() -> Self {
        DeviceId(uuid::Uuid::new_v4().to_string())
    }

    /// Whether this is an id the store accepts: 1 to 64 characters of `A-Z a-z 0-9 . _ -`, the first of them a
    /// letter or digit. Such an id is never a path (no separator, never `.` or `..`).
    pub fn is_well_formed(&self) -> bool {
        let b = self.0.as_bytes();
        (1..=64).contains(&b.len())
            && b[0].is_ascii_alphanumeric()
            && b.iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A device as the store keeps it (`device.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub spec: DeviceSpec,
    pub state: DeviceState,
    pub backend: BackendKind,
    /// Seconds since the Unix epoch.
    pub created_at: u64,
}

impl Device {
    /// A new device in the `creating` state, with a random id.
    pub fn new(spec: DeviceSpec, backend: BackendKind) -> Self {
        Self::with_id(DeviceId::random(), spec, backend)
    }

    /// A new device in the `creating` state, with the id the caller chose.
    pub fn with_id(id: DeviceId, spec: DeviceSpec, backend: BackendKind) -> Self {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Device {
            id,
            spec,
            state: DeviceState::Creating,
            backend,
            created_at,
        }
    }
}
