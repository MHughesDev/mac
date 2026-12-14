//! A device: its spec, its lifecycle state and the backend it runs on.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::backend::BackendKind;
use crate::macos::secret::Secret;
use crate::macos::setup::SetupState;
use crate::spec::{DeviceSpec, ImageRef};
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
    /// Where the device is in installing macOS (`required`, `in_progress`, `done`). A record from before MAC-E3 has
    /// none, which reads as `done`.
    #[serde(default)]
    pub setup: SetupState,
    /// The token the guest agent in this device accepts. Generated at creation, put on the provisioning disk, never
    /// logged (its `Debug` is redacted) and never part of anything the emulator reports. A record from before MAC-E3
    /// gets a fresh one when it is read.
    #[serde(default = "Secret::random_token")]
    pub guest_token: Secret,
}

impl Device {
    /// A new device in the `creating` state. Its setup is `required` when macOS has to be installed from a recovery
    /// image, and `done` when the person brought a disk image.
    pub fn new(spec: DeviceSpec, backend: BackendKind) -> Self {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let setup = match spec.image {
            ImageRef::Recovery { .. } => SetupState::Required,
            ImageRef::Disk { .. } => SetupState::Done,
        };
        Device {
            id: DeviceId::random(),
            spec,
            state: DeviceState::Creating,
            backend,
            created_at,
            setup,
            guest_token: Secret::random_token(),
        }
    }
}
