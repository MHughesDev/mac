//! The files of a Virtualization device and its snapshots.
//!
//! A device's directory is the VM bundle `vz-helper` works on:
//!
//! ```text
//! Disk.img            the system disk (a sparse raw image)
//! AuxiliaryStorage    the NVRAM-like storage the VM boots from
//! HardwareModel       what `install` chose for the guest
//! MachineIdentifier   this VM's identity
//! config.json         the helper's own settings (the NAT MAC address)
//! vz.json             what the core knows: installed macOS, whether setup is done
//! share/              the folder shared read-only into the guest (INSTALL.txt, the guest token, the agent package)
//! snapshots/<name>/   Disk.img, AuxiliaryStorage, meta.json and, for a snapshot of a running VM, state.vzvmsave
//! vz-helper.log       the helper's own messages
//! ```
//!
//! **A snapshot is the whole device.** The Virtualization framework saves only the VM's memory and device state
//! (`saveMachineState`, macOS 14); the disk is the emulator's to keep, so a snapshot clones `Disk.img` and
//! `AuxiliaryStorage` next to the state. The clone is copy-on-write on APFS (`std::fs::copy` clones on macOS), so it
//! costs only what the disk later changes.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const DISK: &str = "Disk.img";
pub const AUXILIARY: &str = "AuxiliaryStorage";
pub const HARDWARE_MODEL: &str = "HardwareModel";
pub const MACHINE_ID: &str = "MachineIdentifier";
pub const STATE: &str = "state.vzvmsave";
pub const SHARE: &str = "share";
pub const SNAPSHOTS: &str = "snapshots";
pub const META: &str = "meta.json";
pub const VZ_JSON: &str = "vz.json";
pub const HELPER_LOG: &str = "vz-helper.log";
/// The guest token's file in a device's directory (the protocol layer writes it) and in the shared folder.
pub const TOKEN_FILE: &str = "guest-token";

/// The files a snapshot holds a copy of.
const SNAPSHOT_FILES: [&str; 2] = [DISK, AUXILIARY];

/// What the core remembers about a device beside the helper's bundle.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VzMeta {
    /// macOS is installed on the disk.
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub os_version: Option<String>,
    #[serde(default)]
    pub build: Option<String>,
    /// Setup Assistant and the agent are done: the guest token no longer needs to be offered in the shared folder.
    #[serde(default)]
    pub setup_done: bool,
}

pub fn read_meta(dir: &Path) -> VzMeta {
    fs::read(dir.join(VZ_JSON))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn write_meta(dir: &Path, meta: &VzMeta) -> Result<()> {
    let path = dir.join(VZ_JSON);
    let json = serde_json::to_vec_pretty(meta).map_err(|source| Error::Record {
        path: path.clone(),
        source,
    })?;
    fs::write(&path, json).map_err(|e| Error::io(&path, e))
}

/// The VM settings a snapshot's state was saved under: a restore must start the VM the same way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfig {
    pub cpus: u32,
    pub memory_mib: u64,
    pub width: u32,
    pub height: u32,
    pub ppi: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SnapMeta {
    pub created_at: u64,
    pub includes_memory: bool,
    #[serde(default)]
    pub run: Option<RunConfig>,
}

pub fn snapshot_dir(dir: &Path, name: &str) -> PathBuf {
    dir.join(SNAPSHOTS).join(name)
}

pub fn read_snapshot(dir: &Path, name: &str) -> Option<SnapMeta> {
    let p = snapshot_dir(dir, name).join(META);
    serde_json::from_slice(&fs::read(p).ok()?).ok()
}

/// The snapshots, oldest first.
pub fn list_snapshots(dir: &Path) -> Vec<(String, SnapMeta)> {
    let Ok(rd) = fs::read_dir(dir.join(SNAPSHOTS)) else {
        return Vec::new();
    };
    let mut out: Vec<(String, SnapMeta)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = read_snapshot(dir, &name)?;
            Some((name, meta))
        })
        .collect();
    out.sort_by(|a, b| (a.1.created_at, &a.0).cmp(&(b.1.created_at, &b.0)));
    out
}

/// Copies `src` to `dst` (a copy-on-write clone where the file system has them), replacing `dst`.
pub fn clone_file(src: &Path, dst: &Path) -> Result<()> {
    remove_file(dst)?;
    fs::copy(src, dst).map_err(|e| Error::io(src, e))?;
    Ok(())
}

pub fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(path, e)),
    }
}

pub fn remove_dir(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(path, e)),
    }
}

/// Saves the device's disk files (and `state`, when there is one) as snapshot `name`, replacing one of that name.
/// The VM must not write to the disk meanwhile (it is stopped, or paused).
pub fn save_snapshot(
    dir: &Path,
    name: &str,
    created_at: u64,
    run: Option<RunConfig>,
    state: Option<&Path>,
) -> Result<()> {
    let root = dir.join(SNAPSHOTS);
    fs::create_dir_all(&root).map_err(|e| Error::io(&root, e))?;
    let tmp = root.join(format!(".{name}.tmp"));
    remove_dir(&tmp)?;
    fs::create_dir_all(&tmp).map_err(|e| Error::io(&tmp, e))?;
    let result = (|| -> Result<()> {
        for f in SNAPSHOT_FILES {
            clone_file(&dir.join(f), &tmp.join(f))?;
        }
        if let Some(state) = state {
            fs::rename(state, tmp.join(STATE)).map_err(|e| Error::io(state, e))?;
        }
        let meta = SnapMeta {
            created_at,
            includes_memory: state.is_some(),
            run,
        };
        let path = tmp.join(META);
        fs::write(
            &path,
            serde_json::to_vec_pretty(&meta).expect("meta serializes"),
        )
        .map_err(|e| Error::io(&path, e))?;
        let target = root.join(name);
        remove_dir(&target)?;
        fs::rename(&tmp, &target).map_err(|e| Error::io(&target, e))
    })();
    if result.is_err() {
        let _ = remove_dir(&tmp);
    }
    result
}

/// Puts snapshot `name`'s disk files back as the device's (the VM must be stopped or halted).
pub fn apply_snapshot(dir: &Path, name: &str) -> Result<()> {
    let from = snapshot_dir(dir, name);
    let meta = read_snapshot(dir, name)
        .ok_or_else(|| Error::backend("vz", format!("cannot read snapshot {name}")))?;
    let stage = dir.join(format!(".restore-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&stage).map_err(|e| Error::io(&stage, e))?;
    let mut previous = Vec::new();
    let result = (|| -> Result<()> {
        // Keep APFS cloning and all renames on the same volume. Finish both copies
        // before touching either live file, even if the second copy runs out of space.
        for f in SNAPSHOT_FILES
            .into_iter()
            .chain(meta.includes_memory.then_some(STATE))
        {
            let src = from.join(f);
            let info = fs::symlink_metadata(&src).map_err(|e| Error::io(&src, e))?;
            if !info.is_file() || info.len() == 0 {
                return Err(Error::backend(
                    "vz",
                    format!("invalid snapshot file {}", src.display()),
                ));
            }
            if f == STATE {
                // The helper will read this in place when resuming a live snapshot.
                fs::File::open(&src).map_err(|e| Error::io(&src, e))?;
            } else {
                clone_file(&src, &stage.join(f))?;
            }
        }
        for f in SNAPSHOT_FILES {
            let live = dir.join(f);
            let backup = match fs::symlink_metadata(&live) {
                Ok(info) if info.is_file() => {
                    let old = stage.join(format!("{f}.old"));
                    fs::rename(&live, &old).map_err(|e| Error::io(&live, e))?;
                    Some(old)
                }
                Ok(_) => {
                    return Err(Error::backend(
                        "vz",
                        format!("expected a file at {}", live.display()),
                    ))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(Error::io(&live, e)),
            };
            previous.push((live.clone(), backup));
            fs::rename(stage.join(f), &live).map_err(|e| Error::io(&live, e))?;
        }
        Ok(())
    })();
    if let Err(cause) = &result {
        let mut failure = None;
        for (live, backup) in previous.into_iter().rev() {
            let restored = match backup {
                Some(old) => fs::rename(old, &live).map_err(|e| Error::io(&live, e)),
                None => remove_file(&live),
            };
            if let Err(e) = restored {
                failure = Some(e);
            }
        }
        if let Some(e) = failure {
            // Never clean up a backup that could not be put back.
            return Err(Error::backend(
                "vz",
                format!(
                    "{cause}. Rollback failed ({e}). Recovery files retained in {}",
                    stage.display()
                ),
            ));
        }
    }
    let _ = remove_dir(&stage);
    result
}

pub fn state_path(dir: &Path, name: &str) -> PathBuf {
    snapshot_dir(dir, name).join(STATE)
}

/// The folder shared into the guest: INSTALL.txt, the guest token while setup is open, the agent package.
pub fn write_share(dir: &Path, token: Option<&str>, agent_pkg: Option<&Path>) -> Result<PathBuf> {
    let share = dir.join(SHARE);
    fs::create_dir_all(&share).map_err(|e| Error::io(&share, e))?;
    // The package creates a private directory. The agent reads the token there on each hello.
    // Use only fixed instructions so the credential itself never becomes part of INSTALL.txt.
    let text = if token.is_some() {
        r#"DeviceLab guest setup

1. Complete Setup Assistant inside this Mac. Install DeviceLabGuestAgent.pkg
   from this folder as an administrator. If it is missing, get the matching
   guest agent package from the emulator release.
2. The installer creates a private folder. You must copy this device's
   guest-token file into it. Keep the file private and never paste its contents.
   On a fresh guest, open Terminal inside the virtual Mac and run this line.

sudo /usr/bin/install -m 0600 -o root -g wheel "/Volumes/My Shared Files/DeviceLab/guest-token" "/Library/Application Support/DeviceLab/guest-token"

3. Wait for DeviceLab to confirm setup. It checks the agent, saves a clean
   snapshot and removes the token from this shared folder.
"#
    } else {
        r#"macOS setup

The standalone emulator works without the DeviceLab guest agent. Complete
Setup Assistant, wait for the desktop, then save any open work. In the
emulator window choose Finish setup and confirm Stop and save.

If DeviceLab already finished setup, no further action is needed.
"#
    };
    let install = share.join("INSTALL.txt");
    fs::write(&install, text).map_err(|e| Error::io(&install, e))?;
    let token_path = share.join(TOKEN_FILE);
    match token {
        Some(t) => write_private(&token_path, t.as_bytes())?,
        None => remove_file(&token_path)?,
    }
    if let Some(pkg) = agent_pkg.filter(|p| p.is_file()) {
        let dst = share.join("DeviceLabGuestAgent.pkg");
        if !dst.exists() {
            fs::copy(pkg, &dst).map_err(|e| Error::io(pkg, e))?;
        }
    }
    Ok(share)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(|e| Error::io(path, e))?;
    f.write_all(bytes).map_err(|e| Error::io(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(DISK), b"disk-1").unwrap();
        fs::write(tmp.path().join(AUXILIARY), b"aux-1").unwrap();
        tmp
    }

    #[test]
    fn a_snapshot_keeps_the_disk_as_it_was_and_apply_puts_it_back() {
        let b = bundle();
        let d = b.path();
        save_snapshot(d, "one", 10, None, None).unwrap();
        fs::write(d.join(DISK), b"disk-2").unwrap();
        save_snapshot(d, "two", 20, None, None).unwrap();
        let names: Vec<String> = list_snapshots(d).into_iter().map(|s| s.0).collect();
        assert_eq!(names, ["one", "two"]);
        apply_snapshot(d, "one").unwrap();
        assert_eq!(fs::read(d.join(DISK)).unwrap(), b"disk-1");
        // The same name again replaces it.
        save_snapshot(d, "one", 30, None, None).unwrap();
        assert_eq!(list_snapshots(d).len(), 2);
        assert_eq!(read_snapshot(d, "one").unwrap().created_at, 30);
        assert!(!read_snapshot(d, "one").unwrap().includes_memory);
    }

    #[test]
    fn damaged_snapshot_leaves_both_live_files_untouched() {
        for damaged in [DISK, AUXILIARY, STATE] {
            let b = bundle();
            let dir = b.path();
            let state = dir.join("tmp.state");
            fs::write(&state, b"ram").unwrap();
            save_snapshot(dir, "one", 1, None, Some(&state)).unwrap();
            fs::write(dir.join(DISK), b"current disk").unwrap();
            fs::write(dir.join(AUXILIARY), b"current aux").unwrap();
            let path = snapshot_dir(dir, "one").join(damaged);
            fs::remove_file(&path).unwrap();
            for empty in [false, true] {
                if empty {
                    fs::write(&path, b"").unwrap();
                }
                assert!(apply_snapshot(dir, "one").is_err());
                assert_eq!(fs::read(dir.join(DISK)).unwrap(), b"current disk");
                assert_eq!(fs::read(dir.join(AUXILIARY)).unwrap(), b"current aux");
                assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
            }
        }
    }

    #[test]
    fn failure_replacing_auxiliary_rolls_back_the_disk() {
        let b = bundle();
        let dir = b.path();
        save_snapshot(dir, "one", 1, None, None).unwrap();
        fs::write(dir.join(DISK), b"current disk").unwrap();
        // A directory in the way of the second rename must never be deleted.
        let aux = dir.join(AUXILIARY);
        fs::remove_file(&aux).unwrap();
        fs::create_dir(&aux).unwrap();
        assert!(apply_snapshot(dir, "one").is_err());
        assert_eq!(fs::read(dir.join(DISK)).unwrap(), b"current disk");
        assert!(aux.is_dir());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
        // A valid restore can still repair a missing live file.
        fs::remove_dir(&aux).unwrap();
        apply_snapshot(dir, "one").unwrap();
        assert_eq!(fs::read(dir.join(DISK)).unwrap(), b"disk-1");
        assert_eq!(fs::read(aux).unwrap(), b"aux-1");
    }

    #[test]
    fn a_snapshot_with_state_says_it_has_memory() {
        let b = bundle();
        let d = b.path();
        let state = d.join("tmp.state");
        fs::write(&state, b"ram").unwrap();
        let run = RunConfig {
            cpus: 4,
            memory_mib: 8192,
            width: 1920,
            height: 1080,
            ppi: 110,
        };
        save_snapshot(d, "live", 5, Some(run.clone()), Some(&state)).unwrap();
        let m = read_snapshot(d, "live").unwrap();
        assert!(m.includes_memory);
        assert_eq!(m.run, Some(run));
        assert_eq!(fs::read(state_path(d, "live")).unwrap(), b"ram");
        assert!(!state.exists());
    }

    #[test]
    fn devicelab_instructions_explain_the_copy_without_exposing_the_token() {
        let b = bundle();
        let marker = uuid::Uuid::new_v4().to_string();
        let token = marker.as_str();
        let share = write_share(b.path(), Some(token), None).unwrap();
        let text = fs::read_to_string(share.join("INSTALL.txt")).unwrap();
        assert!(text.contains("DeviceLabGuestAgent.pkg"));
        assert!(text.contains("/Volumes/My Shared Files/DeviceLab/guest-token"));
        assert!(text.contains("/Library/Application Support/DeviceLab/guest-token"));
        assert!(text.contains("-m 0600 -o root -g wheel"));
        assert!(!text.contains(token));
        assert!(!text.contains("Stop and save"));
    }

    #[test]
    fn a_share_without_a_token_explains_standalone_completion() {
        let b = bundle();
        let marker = uuid::Uuid::new_v4().to_string();
        let token = marker.as_str();
        write_share(b.path(), Some(token), None).unwrap();
        let share = write_share(b.path(), None, None).unwrap();
        let text = fs::read_to_string(share.join("INSTALL.txt")).unwrap();
        assert!(text.contains("Finish setup"));
        assert!(text.contains("Stop and save"));
        assert!(!text.contains("guest-token"));
        assert!(!text.contains("sudo"));
        assert!(!text.contains(token));
        assert!(!share.join(TOKEN_FILE).exists());
    }

    #[test]
    fn the_share_holds_the_token_only_while_setup_is_open() {
        let b = bundle();
        let share = write_share(b.path(), Some("tok"), None).unwrap();
        assert_eq!(fs::read_to_string(share.join(TOKEN_FILE)).unwrap(), "tok");
        assert!(share.join("INSTALL.txt").is_file());
        write_share(b.path(), None, None).unwrap();
        assert!(!share.join(TOKEN_FILE).exists());
    }

    #[test]
    fn meta_defaults_when_missing() {
        let b = bundle();
        assert!(!read_meta(b.path()).installed);
        write_meta(
            b.path(),
            &VzMeta {
                installed: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(read_meta(b.path()).installed);
    }
}
