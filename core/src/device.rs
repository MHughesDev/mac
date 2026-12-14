//! A device: its spec, its lifecycle state and the backend it runs on.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::backend::BackendKind;
use crate::spec::DeviceSpec;
use crate::state::DeviceState;

/// A device's id: a random UUID, also the name of its directory in the store.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub String);

impl DeviceId {
    pub fn random() -> Self {
        DeviceId(uuid::Uuid::new_v4().to_string())
    }

    /// Whether this is an id the store made: a UUID, so it is always safe as a directory name.
    pub fn is_well_formed(&self) -> bool {
        uuid::Uuid::parse_str(&self.0).is_ok()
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
    /// A new device in the `creating` state.
    pub fn new(spec: DeviceSpec, backend: BackendKind) -> Self {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Device {
            id: DeviceId::random(),
            spec,
            state: DeviceState::Creating,
            backend,
            created_at,
        }
    }
}
