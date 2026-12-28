//! Desktop folder grants live outside snapshots, the guest provisioning folder
//! and the webview's settings. Only the desktop VZ backend reads them on boot.
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::{BackendKind, DeviceId, DeviceState, Emulator, Error, Result};

const FILE: &str = "desktop-share.json";
static GRANTS: Mutex<()> = Mutex::new(());

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFolder {
    pub path: PathBuf,
    pub writable: bool,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl SharedFolder {
    pub(super) fn mode(&self) -> &'static str {
        if self.writable {
            "rw"
        } else {
            "ro"
        }
    }

    // Bind consent to the directory the person saw, even if the path still
    // exists but now resolves to a different location or inode.
    fn recheck(&self, data: &Path) -> Result<()> {
        let current = Self::checked(&self.path, data, self.writable)?;
        if &current != self {
            return Err(Error::InvalidSpec(
                "The shared folder changed. Clear it or choose it again before starting.".into(),
            ));
        }
        Ok(())
    }

    fn checked(path: &Path, data: &Path, writable: bool) -> Result<Self> {
        let invalid = || {
            Error::InvalidSpec(
                "Choose a folder outside emulator data and private settings, or clear the share."
                    .into(),
            )
        };
        if !path.is_absolute() {
            return Err(invalid());
        }
        let path = fs::canonicalize(path).map_err(|_| invalid())?;
        let data = fs::canonicalize(data).map_err(|_| invalid())?;
        let meta = fs::metadata(&path).map_err(|_| invalid())?;
        if !meta.is_dir()
            || path.parent().is_none()
            || path.to_str().is_none()
            || path.starts_with(&data)
            || data.starts_with(&path)
            || path
                .components()
                .any(|p| p.as_os_str().to_string_lossy().starts_with('.'))
        {
            return Err(invalid());
        }
        let base = directories::BaseDirs::new().ok_or_else(invalid)?;
        let home = base.home_dir().canonicalize().map_err(|_| invalid())?;
        if home.starts_with(&path) || path.starts_with(home.join("Library")) {
            return Err(invalid());
        }
        Ok(Self {
            path,
            writable,
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino())
            },
        })
    }
}

fn load(dir: &Path) -> Result<Option<SharedFolder>> {
    let record = dir.join(FILE);
    let bytes = match fs::read(&record) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io(record, e)),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|_| {
        Error::InvalidSpec(
            "Invalid shared folder setting. Clear the selection and choose again.".into(),
        )
    })
}

/// Recheck the selected directory on every boot. A moved folder, a newly
/// substituted symlink or a replacement directory must not inherit a grant.
pub(super) fn for_start(dir: &Path) -> Result<Option<SharedFolder>> {
    let _guard = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(saved) = load(dir)? else {
        return Ok(None);
    };
    let root = dir
        .parent()
        .and_then(Path::parent)
        .ok_or(Error::NoDataDir)?;
    saved.recheck(root)?;
    Ok(Some(saved))
}

impl Emulator {
    /// The current selection, including an unavailable folder so the person can clear it.
    pub fn shared_folder(&self, id: &DeviceId) -> Result<Option<SharedFolder>> {
        load(&self.store().device_dir(id)?)
    }

    /// Capture the target before presenting its canonical path and permissions
    /// in the native confirmation dialog. This does not change any grant.
    pub fn prepare_shared_folder(&self, path: &Path, writable: bool) -> Result<SharedFolder> {
        SharedFolder::checked(path, self.store().root(), writable)
    }

    /// Recheck and save the exact selection the person approved, or revoke it.
    pub fn set_shared_folder(
        &self,
        id: &DeviceId,
        folder: Option<SharedFolder>,
    ) -> Result<Option<SharedFolder>> {
        let _guard = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
        let device = self.get(id)?;
        if device.backend != BackendKind::Vz || self.backend_kind() != BackendKind::Vz {
            return Err(Error::InvalidSpec(
                "Folder sharing requires an Apple silicon Mac.".into(),
            ));
        }
        if device.state != DeviceState::Stopped
            && !(device.state == DeviceState::Error && folder.is_none())
        {
            return Err(Error::InvalidSpec(
                "Stop the device before changing its shared folder.".into(),
            ));
        }
        if self.runtime(id)?.is_some() {
            return Err(Error::InvalidSpec(
                "Stop the guest before changing its shared folder.".into(),
            ));
        }
        let dir = self.store().device_dir(id)?;
        let record = dir.join(FILE);
        let Some(grant) = folder else {
            super::files::remove_file(&record)?;
            return Ok(None);
        };
        grant.recheck(self.store().root())?;
        let bytes = serde_json::to_vec(&grant).map_err(|source| Error::Record {
            path: record.clone(),
            source,
        })?;
        let tmp = dir.join(format!(".share-{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::File::create_new(&tmp).map_err(|e| Error::io(&tmp, e))?;
        let result = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = result.and_then(|_| fs::rename(&tmp, &record)) {
            let _ = fs::remove_file(tmp);
            return Err(Error::io(record, e));
        }
        Ok(Some(grant))
    }
}
