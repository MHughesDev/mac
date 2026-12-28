//! Device storage in a per-user data directory.
//!
//! ```text
//! <data dir>/
//!   preparing/<id>/   unpublished desktop installation, retained on a process crash
//!   devices/
//!     <device id>/      (the id itself, or `<id>~` for ids Windows would misread; see `dir_name`)
//!       device.json     the Device record
//!       ...             the backend's files (disks, firmware variables, snapshots; MAC-E2)
//! ```
//!
//! The data directory is, in order: the one given to [`DeviceStore::open`] (headless mode's `--data-dir`), the
//! `MACOS_EMULATOR_DATA_DIR` environment variable, or the platform's per-user local data directory:
//!
//! - Windows: `%LOCALAPPDATA%\macOS Emulator`
//! - macOS: `~/Library/Application Support/macOS Emulator`
//! - Linux: `$XDG_DATA_HOME/macos-emulator` (`~/.local/share/macos-emulator`)
//!
//! The store keeps no lock yet: one process (the window or one headless run) uses a data directory at a time.

use std::fs;
use std::path::{Path, PathBuf};

use crate::device::{Device, DeviceId};
use crate::error::{Error, Result};

/// The devices a data directory holds, and the directories whose record could not be read (with why).
pub type Scan = (Vec<Device>, Vec<(String, Error)>);

/// The environment variable that overrides the data directory.
pub const DATA_DIR_ENV: &str = "MACOS_EMULATOR_DATA_DIR";

const DEVICES: &str = "devices";
const RECORD: &str = "device.json";

/// The default data directory, from [`DATA_DIR_ENV`] or the platform's per-user local data directory.
pub fn default_data_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let base = directories::BaseDirs::new().ok_or(Error::NoDataDir)?;
    let name = if cfg!(any(target_os = "windows", target_os = "macos")) {
        "macOS Emulator"
    } else {
        "macos-emulator"
    };
    Ok(base.data_local_dir().join(name))
}

/// The directory name for a device id: the id itself, except where Windows would treat it as something else (a
/// reserved device name such as `con` or `com1`, with or without an extension, or a name that ends in a dot): those
/// get a `~` appended, which no id can contain, so two ids never share a directory.
fn dir_name(id: &str) -> String {
    let stem = id.split('.').next().unwrap_or(id).to_ascii_lowercase();
    let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit() && n != "0")
        });
    if reserved || id.ends_with('.') {
        format!("{id}~")
    } else {
        id.to_string()
    }
}

/// The devices in one data directory.
#[derive(Clone, Debug)]
pub struct DeviceStore {
    root: PathBuf,
}

impl DeviceStore {
    /// Opens (and creates if needed) the store in `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        let devices = root.join(DEVICES);
        fs::create_dir_all(&devices).map_err(|e| Error::io(&devices, e))?;
        Ok(DeviceStore { root })
    }

    /// Opens the store in [`default_data_dir`].
    pub fn open_default() -> Result<Self> {
        Self::open(default_data_dir()?)
    }

    /// The data directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The device's own directory (which may not exist yet).
    pub fn device_dir(&self, id: &DeviceId) -> Result<PathBuf> {
        if !id.is_well_formed() {
            return Err(Error::NotFound(id.0.clone()));
        }
        Ok(self.root.join(DEVICES).join(dir_name(&id.0)))
    }

    /// Writes the device's record, creating its directory if needed. The write is atomic: a crash leaves the old
    /// record or the new one, never half of one.
    pub fn save(&self, device: &Device) -> Result<()> {
        let dir = self.device_dir(&device.id)?;
        fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
        Self::write_record(&dir, device)
    }

    /// Build a new desktop device outside the live catalog. If the process
    /// disappears, another launch can retry without finding a half-installed
    /// device. Both paths are two levels below the data directory so the
    /// backends still resolve the same recovery cache and local IPSWs.
    pub(crate) fn prepare_desktop(
        &self,
        mut device: Device,
        prepare: impl FnOnce(&Device, &Path) -> Result<()>,
    ) -> Result<Device> {
        let target = self.device_dir(&device.id)?;
        let root = self.root.join("preparing");
        fs::create_dir_all(&root).map_err(|e| Error::io(&root, e))?;
        if !fs::symlink_metadata(&root)
            .map_err(|e| Error::io(&root, e))?
            .is_dir()
        {
            return Err(Error::InvalidSpec(
                "Use a real directory for preparing devices. Symbolic links are unsupported."
                    .into(),
            ));
        }
        let stage = root.join(dir_name(&device.id.0));
        // Never reuse or clean up someone else's unfinished installation.
        fs::create_dir(&stage).map_err(|e| Error::io(&stage, e))?;
        let result = (|| {
            prepare(&device, &stage)?;
            device.state = device.state.apply(crate::state::Event::Created)?;
            Self::write_record(&stage, &device)?;
            match fs::symlink_metadata(&target) {
                Ok(_) => return Err(Error::AlreadyExists(device.id.0.clone())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io(&target, e)),
            }
            // One directory rename commits the record and all its disks together.
            fs::rename(&stage, &target).map_err(|e| Error::io(&target, e))
        })();
        if let Err(e) = result {
            let _ = fs::remove_dir_all(&stage);
            return Err(e);
        }
        Ok(device)
    }

    fn write_record(dir: &Path, device: &Device) -> Result<()> {
        let path = dir.join(RECORD);
        let tmp = dir.join(format!("{RECORD}.tmp"));
        let json = serde_json::to_vec_pretty(device).map_err(|source| Error::Record {
            path: path.clone(),
            source,
        })?;
        fs::write(&tmp, json).map_err(|e| Error::io(&tmp, e))?;
        fs::rename(&tmp, &path).map_err(|e| Error::io(&path, e))
    }

    /// Reads one device.
    pub fn get(&self, id: &DeviceId) -> Result<Device> {
        let path = self.device_dir(id)?.join(RECORD);
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotFound(id.0.clone()))
            }
            Err(e) => return Err(Error::io(&path, e)),
        };
        serde_json::from_slice(&bytes).map_err(|source| Error::Record { path, source })
    }

    /// Every device, oldest first. A directory with a record that cannot be read is an error.
    pub fn list(&self) -> Result<Vec<Device>> {
        let (devices, damaged) = self.scan()?;
        match damaged.into_iter().next() {
            Some((_, e)) => Err(e),
            None => Ok(devices),
        }
    }

    /// Every device that can be read, oldest first, and the directories whose record cannot (with why). A
    /// directory without a record is not a device (a stray folder) and is in neither.
    pub fn scan(&self) -> Result<Scan> {
        let dir = self.root.join(DEVICES);
        let mut devices = Vec::new();
        let mut damaged = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| Error::io(&dir, e))? {
            let entry = entry.map_err(|e| Error::io(&dir, e))?;
            if !entry.path().is_dir() {
                continue;
            }
            let record = entry.path().join(RECORD);
            if !record.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = match fs::read(&record) {
                Ok(b) => b,
                Err(e) => {
                    damaged.push((name, Error::io(&record, e)));
                    continue;
                }
            };
            match serde_json::from_slice::<Device>(&bytes) {
                Ok(device) => {
                    if device.id.is_well_formed() && self.device_dir(&device.id)? == entry.path() {
                        devices.push(device);
                    }
                }
                Err(source) => damaged.push((
                    name,
                    Error::Record {
                        path: record.clone(),
                        source,
                    },
                )),
            }
        }
        devices.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        Ok((devices, damaged))
    }

    /// Removes the device's directory and everything in it.
    pub fn remove(&self, id: &DeviceId) -> Result<()> {
        let dir = self.device_dir(id)?;
        match fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(Error::NotFound(id.0.clone()))
            }
            Err(e) => Err(Error::io(&dir, e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendKind;
    use crate::spec::DeviceSpec;
    use crate::state::DeviceState;

    fn device(name: &str) -> Device {
        Device::new(DeviceSpec::new(name, BackendKind::Qemu), BackendKind::Qemu)
    }

    #[test]
    fn save_get_list_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(tmp.path().join("data")).unwrap();
        assert!(store.list().unwrap().is_empty());

        let mut a = device("a");
        a.created_at = 1;
        let mut b = device("b");
        b.created_at = 2;
        store.save(&b).unwrap();
        store.save(&a).unwrap();
        assert_eq!(store.get(&a.id).unwrap(), a);
        let names: Vec<_> = store
            .list()
            .unwrap()
            .into_iter()
            .map(|d| d.spec.name)
            .collect();
        assert_eq!(names, ["a", "b"]);

        a.state = DeviceState::Stopped;
        store.save(&a).unwrap();
        assert_eq!(store.get(&a.id).unwrap().state, DeviceState::Stopped);
        assert!(!store
            .device_dir(&a.id)
            .unwrap()
            .join("device.json.tmp")
            .exists());

        store.remove(&a.id).unwrap();
        assert!(matches!(store.get(&a.id), Err(Error::NotFound(_))));
        assert!(matches!(store.remove(&a.id), Err(Error::NotFound(_))));
        assert_eq!(store.list().unwrap().len(), 1);
    }

    #[test]
    fn desktop_preparation_does_not_replace_an_existing_or_interrupted_device() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(tmp.path()).unwrap();
        let existing = device("existing");
        store.save(&existing).unwrap();
        let mut conflict = existing.clone();
        conflict.spec.name = "must not replace".into();
        assert!(matches!(
            store.prepare_desktop(conflict, |_, _| Ok(())),
            Err(Error::AlreadyExists(_))
        ));
        assert_eq!(store.get(&existing.id).unwrap(), existing);
        let partial = device("unfinished");
        let stage = tmp.path().join("preparing").join(&partial.id.0);
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("disk"), b"preserve").unwrap();
        assert!(store
            .prepare_desktop(partial, |_, _| panic!("reused stage"))
            .is_err());
        assert_eq!(fs::read(stage.join("disk")).unwrap(), b"preserve");
        assert_eq!(store.list().unwrap(), [existing]);
    }

    #[test]
    fn ids_that_are_not_uuids_never_reach_the_filesystem() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(tmp.path()).unwrap();
        for bad in ["../escape", "", "a/b", ".."] {
            let id = DeviceId(bad.into());
            assert!(matches!(store.get(&id), Err(Error::NotFound(_))), "{bad:?}");
            assert!(
                matches!(store.remove(&id), Err(Error::NotFound(_))),
                "{bad:?}"
            );
        }
        // Stray entries in devices/ are ignored by list().
        fs::create_dir_all(tmp.path().join("devices").join("not-a-device")).unwrap();
        fs::write(tmp.path().join("devices").join("notes.txt"), "x").unwrap();
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn devicelab_chosen_ids_are_stored_and_windows_names_are_dodged() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(tmp.path()).unwrap();
        for id in ["dl-3f9a", "A.b_c-1", "con", "NUL.txt", "com1", "lpt9", "a."] {
            let mut d = device("x");
            d.id = DeviceId(id.into());
            store.save(&d).unwrap();
            assert_eq!(store.get(&d.id).unwrap().id.0, id);
        }
        assert_eq!(store.list().unwrap().len(), 7);
        let dirs = |id: &str| {
            store
                .device_dir(&DeviceId(id.into()))
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(dirs("dl-3f9a"), "dl-3f9a");
        assert_eq!(dirs("con"), "con~");
        assert_eq!(dirs("a."), "a.~");
        assert_eq!(dirs("com0"), "com0");
        assert_eq!(dirs("console"), "console");
        for bad in ["-x", ".x", "a b", &"x".repeat(65)] {
            assert!(!DeviceId(bad.into()).is_well_formed(), "{bad}");
        }
    }

    #[test]
    fn a_corrupt_record_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(tmp.path()).unwrap();
        let d = device("x");
        store.save(&d).unwrap();
        fs::write(store.device_dir(&d.id).unwrap().join("device.json"), "{").unwrap();
        assert!(matches!(store.get(&d.id), Err(Error::Record { .. })));
        assert!(store.list().is_err());
    }

    #[test]
    fn default_data_dir_is_per_user() {
        // The environment override is not exercised here: tests run in parallel threads of one process.
        if std::env::var_os(DATA_DIR_ENV).is_none() {
            let dir = default_data_dir().unwrap();
            assert!(dir.is_absolute(), "{}", dir.display());
            let last = dir.file_name().unwrap().to_string_lossy().into_owned();
            assert!(
                last == "macOS Emulator" || last == "macos-emulator",
                "{last}"
            );
        }
    }
}
