//! The Virtualization-framework backend: real ARM macOS on Apple-silicon Macs (MAC-E7, ADR-0030).
//!
//! The framework is Swift and Objective-C, so a small Swift program, `vz-helper` (`vz-helper/` in this repository, a
//! port of DeviceLab's parked `apple_vz` helper), drives it and this module drives the helper:
//!
//! - **One helper process per running device** (`vz-helper run`), spoken to in JSON lines on its standard input and
//!   output ([`helper`]; the wire format is in `vz-helper/README.md`). It dies with its parent: closing its standard
//!   input powers the VM off.
//! - **Install** ([`Backend::install`]): macOS from an IPSW restore image: the newest this Mac supports (`latest`,
//!   which the helper asks Apple for and downloads) or one the person put in the `ipsw` folder ([`ipsw`]). Then the
//!   freshly installed disk is kept as the `installed` snapshot, which `reset` returns to before setup is done.
//! - **Screen**: the helper captures the VM's display and [`FramesServer`] serves the pictures as the protocol's
//!   `frames` screen (a loopback WebSocket with its own bearer token) and to in-process viewers
//!   ([`Backend::subscribe_frames`], the window's seam).
//! - **Input**: pointer and keys through the VM's USB devices ([`keys`] turns keysyms into key codes).
//! - **Guest bridge**: the helper listens on a loopback port and relays each connection to the guest agent's vsock
//!   port 7070; that port is [`RuntimeInfo::guest_channel`], so `guest_connect` bridges it as `vsock-lines`.
//! - **Snapshots** ([`files`]): the whole device. Disk files are cloned (copy-on-write on APFS); a snapshot of a
//!   running VM also holds its memory (`saveMachineState`, macOS 14 and later), taken with the VM paused.
//!
//! The setup phase: a freshly installed macOS boots into Setup Assistant, which a person finishes on the screen;
//! the agent package in the shared folder then answers on vsock and the protocol layer takes the `clean`
//! baseline ([`mark_setup_done`]).

pub mod config;
pub mod files;
pub mod helper;
pub mod ipsw;
pub mod keys;
pub mod shares;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use self::config::VzConfig;
use self::files::{RunConfig, VzMeta};
use self::helper::{run_oneshot, HelperProcess};
use super::{
    Applied, Backend, BackendKind, HostCheck, InputEvent, KeyPress, PointerAction, PointerButton,
    Progress, RuntimeInfo, SnapshotInfo, StopOptions, VmExit,
};
use crate::device::Device;
use crate::error::{Error, Result};
use crate::frames::{Frame, FrameSource, FramesEndpoint, FramesServer, Subscription};
use crate::spec::ImageRef;

pub use super::qemu::CLEAN_SNAPSHOT;

/// The snapshot `install` leaves: macOS installed, never booted. `reset` returns to it until setup is done.
pub const INSTALLED_SNAPSHOT: &str = "installed";

const BACKEND: &str = "vz";
/// A call to the helper that touches the disk or the VM's memory.
const SLOW_CALL: Duration = Duration::from_secs(600);
const CALL: Duration = Duration::from_secs(15);

/// What a probe of the helper found.
#[derive(Clone, Debug)]
struct Probe {
    save_restore: bool,
}

/// One running device.
struct Run {
    helper: Arc<HelperProcess>,
    frames: FramesServer,
    info: RuntimeInfo,
    endpoint: FramesEndpoint,
    save_restore: bool,
    cfg: Mutex<RunConfig>,
    folder: Option<shares::SharedFolder>,
}

impl Run {
    /// A reused helper still holds its original directory and permissions.
    /// A revoked or replaced grant must never reactivate that configuration.
    fn recheck_folder(&self, dir: &Path) -> Result<()> {
        if self.folder.is_some() && shares::for_start(dir)? != self.folder {
            return Err(Error::InvalidSpec(
                "The shared folder selection changed. Stop the device and choose it again.".into(),
            ));
        }
        Ok(())
    }
}

/// Captures from the helper.
struct HelperFrames(Arc<HelperProcess>);

impl FrameSource for HelperFrames {
    fn capture(&self, max_width: u32) -> std::result::Result<Frame, String> {
        let reply = self
            .0
            .call(
                "frame",
                json!({"format": "jpeg", "quality": 0.7, "max_width": max_width}),
                CALL,
            )
            .map_err(|e| e.to_string())?;
        Ok(Frame {
            width: reply.u64("width").unwrap_or(0) as u32,
            height: reply.u64("height").unwrap_or(0) as u32,
            jpeg: reply.payload,
        })
    }
}

/// The Virtualization-framework backend.
pub struct VzBackend {
    desktop_shares: bool,
    config: VzConfig,
    probe: OnceLock<std::result::Result<Probe, String>>,
    runs: Mutex<HashMap<String, Arc<Run>>>,
    exits: Mutex<HashMap<String, VmExit>>,
}

impl Default for VzBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl VzBackend {
    /// A backend configured from the environment ([`VzConfig::from_env`]).
    pub fn new() -> Self {
        Self::with_config(VzConfig::from_env())
    }

    pub fn with_config(config: VzConfig) -> Self {
        VzBackend {
            desktop_shares: false,
            config,
            probe: OnceLock::new(),
            runs: Mutex::new(HashMap::new()),
            exits: Mutex::new(HashMap::new()),
        }
    }

    /// Only the standalone desktop can opt into using native folder selections.
    /// DeviceLab sessions never inherit them, even if pointed at the same data.
    pub fn with_desktop_shares(mut self) -> Self {
        self.desktop_shares = true;
        self
    }

    pub fn config(&self) -> &VzConfig {
        &self.config
    }

    /// The restore images the person has put in the `ipsw` folder next to `dir`'s devices.
    pub fn local_images(&self, dir: &Path) -> Vec<ipsw::Ipsw> {
        ipsw::scan(&self.config.ipsw_dir_for(dir))
    }

    fn on_apple_silicon() -> bool {
        cfg!(all(target_os = "macos", target_arch = "aarch64"))
    }

    /// What the helper says about this Mac (asked once).
    fn probe(&self) -> std::result::Result<Probe, String> {
        self.probe
            .get_or_init(|| {
                let helper = self.config.helper().map_err(|e| e.to_string())?;
                let m = run_oneshot(
                    &helper,
                    &["probe".into()],
                    Some(Duration::from_secs(20)),
                    |_| {},
                )
                .map_err(|e| e.to_string())?;
                if m.get("arm64").and_then(Value::as_bool) != Some(true) {
                    return Err("vz-helper did not confirm an Apple-silicon host".into());
                }
                if m.get("virtualization").and_then(Value::as_bool) != Some(true) {
                    return Err(m
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("Apple's Virtualization framework is not available on this Mac")
                        .to_string());
                }
                Ok(Probe {
                    save_restore: m.get("save_restore").and_then(Value::as_bool) == Some(true),
                })
            })
            .clone()
    }

    fn run_config(device: &Device) -> RunConfig {
        let host_cpus = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        let d = device.spec.display;
        RunConfig {
            cpus: device.spec.cpus.min(host_cpus).max(1),
            memory_mib: device.spec.memory_mib,
            width: d.width,
            height: d.height,
            ppi: if d.hidpi { 220 } else { 110 },
        }
    }

    fn run_args(dir: &Path, cfg: &RunConfig, share: &Path) -> Vec<String> {
        vec![
            "run".into(),
            "--bundle".into(),
            dir.display().to_string(),
            "--share".into(),
            share.display().to_string(),
            "--cpus".into(),
            cfg.cpus.to_string(),
            "--memory-mb".into(),
            cfg.memory_mib.to_string(),
            "--width".into(),
            cfg.width.to_string(),
            "--height".into(),
            cfg.height.to_string(),
            "--ppi".into(),
            cfg.ppi.to_string(),
            "--window".into(),
            "background".into(),
        ]
    }

    fn run_of(&self, device: &Device) -> Option<Arc<Run>> {
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&device.id.0)
            .cloned()
    }

    /// The device's run, when its helper is up. A helper that ended on its own is noted (once) and forgotten.
    fn live_run(&self, device: &Device) -> Option<Arc<Run>> {
        let run = self.run_of(device)?;
        if run.helper.alive() {
            return Some(run);
        }
        let exit = match run.helper.exit_success() {
            Some(true) => VmExit::Clean,
            Some(false) => {
                let state = run.helper.last_state();
                let why = state
                    .as_ref()
                    .and_then(|s| s.get("error"))
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| format!("vz-helper {}", run.helper.exit_text()));
                VmExit::Crashed(why)
            }
            None => VmExit::Unknown,
        };
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if runs.remove(&device.id.0).is_some() {
            self.exits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(device.id.0.clone(), exit);
        }
        None
    }

    /// Ends the device's helper: asks the guest to shut down first when `graceful`, then powers it off, then kills.
    fn shut_down(&self, device: &Device, graceful: bool, timeout: Duration) -> Result<()> {
        let Some(run) = self.run_of(device) else {
            return Ok(());
        };
        if run.helper.alive() && graceful {
            let _ = run.helper.call("stop", json!({"force": false}), CALL);
            run.helper.wait_exit(timeout);
        }
        if run.helper.alive() {
            let _ = run.helper.call("stop", json!({"force": true}), CALL);
            if !run.helper.wait_exit(Duration::from_secs(15)) {
                run.helper.close_stdin();
                if !run.helper.wait_exit(Duration::from_secs(5)) {
                    run.helper.kill();
                }
            }
        }
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device.id.0);
        Ok(())
    }

    fn require_installed(dir: &Path) -> Result<()> {
        if files::read_meta(dir).installed {
            Ok(())
        } else {
            Err(Error::backend(
                BACKEND,
                "macOS is not installed on this device yet",
            ))
        }
    }

    fn helper_program(&self) -> Result<PathBuf> {
        self.config.helper()
    }

    /// Whether an input or screen call can reach the device.
    fn running(&self, device: &Device) -> Result<Arc<Run>> {
        self.live_run(device)
            .ok_or_else(|| Error::backend(BACKEND, "the device is not running"))
    }

    /// Pauses the VM and runs `body` with it paused (resuming afterwards, whatever happens).
    fn while_paused<T>(run: &Run, body: impl FnOnce() -> Result<T>) -> Result<T> {
        run.helper.call("pause", json!({}), SLOW_CALL)?;
        let result = body();
        let resumed = run.helper.call("resume", json!({}), SLOW_CALL);
        match (result, resumed) {
            (Ok(v), Ok(_)) => Ok(v),
            (Err(e), _) => Err(e),
            (Ok(_), Err(e)) => Err(e),
        }
    }

    /// Returns a running device to snapshot `name`, which holds memory: the VM is halted, its disk files put back,
    /// and it boots into the saved state. The helper process, and with it every port, stays.
    fn live_restore(&self, run: &Run, dir: &Path, name: &str) -> Result<()> {
        let state = files::state_path(dir, name);
        // Refuse a stale share before disturbing the running guest or its disk.
        run.recheck_folder(dir)?;
        run.helper.call("halt", json!({}), SLOW_CALL)?;
        files::apply_snapshot(dir, name)?;
        // A disk copy can take minutes. A revoked share leaves the VM halted,
        // so retire its helper rather than report a stopped guest as running.
        if let Err(e) = run.recheck_folder(dir) {
            run.helper.kill();
            return Err(e);
        }
        run.helper.call(
            "boot",
            json!({"restore": state.display().to_string()}),
            SLOW_CALL,
        )?;
        Ok(())
    }

    fn restore_disk_only(&self, device: &Device, dir: &Path, name: &str) -> Result<()> {
        self.shut_down(device, false, self.config.stop_timeout)?;
        files::apply_snapshot(dir, name)
    }

    fn started_at() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn token_of(dir: &Path) -> Option<String> {
        std::fs::read_to_string(dir.join(files::TOKEN_FILE))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    }

    /// Makes the restore image for `version` available: the local file, or the newest from Apple.
    fn resolve_ipsw(
        &self,
        helper: &Path,
        dir: &Path,
        version: &str,
        progress: Progress<'_>,
    ) -> Result<PathBuf> {
        let folder = self.config.ipsw_dir_for(dir);
        let local = ipsw::scan(&folder);
        if version != ipsw::LATEST {
            return ipsw::find(&local, version)
                .map(|i| i.path.clone())
                .ok_or_else(|| {
                    Error::InvalidSpec(format!(
                        "there is no restore image for macOS {version} in {}; put an .ipsw there or use the latest",
                        folder.display()
                    ))
                });
        }
        progress("finding the newest macOS", None);
        let found = run_oneshot(
            helper,
            &["latest-ipsw".into()],
            Some(Duration::from_secs(180)),
            |_| {},
        )?;
        let url = found
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::backend(BACKEND, "Apple named no restore image"))?
            .to_string();
        let name = ipsw::name_from_url(&url).unwrap_or_else(|| {
            let v = found
                .get("os_version")
                .and_then(Value::as_str)
                .unwrap_or("latest");
            let b = found.get("build").and_then(Value::as_str).unwrap_or("0000");
            format!("UniversalMac_{v}_{b}_Restore.ipsw")
        });
        std::fs::create_dir_all(&folder).map_err(|e| Error::io(&folder, e))?;
        let target = folder.join(&name);
        if target.is_file() {
            return Ok(target);
        }
        let partial = folder.join(format!("{name}.part"));
        run_oneshot(
            helper,
            &[
                "fetch".into(),
                "--url".into(),
                url,
                "--out".into(),
                partial.display().to_string(),
            ],
            None,
            |m| {
                if let Some(f) = m.get("progress").and_then(Value::as_f64) {
                    progress("downloading macOS", Some(f));
                }
            },
        )?;
        std::fs::rename(&partial, &target).map_err(|e| Error::io(&partial, e))?;
        Ok(target)
    }
}

/// Marks a device's setup finished: the guest token leaves the shared folder (the guest has it by now). The
/// protocol layer calls this once it has taken the `clean` baseline.
pub fn mark_setup_done(dir: &Path) -> Result<()> {
    let mut meta = files::read_meta(dir);
    meta.setup_done = true;
    files::write_meta(dir, &meta)?;
    files::remove_file(&dir.join(files::SHARE).join(files::TOKEN_FILE))
}

fn now() -> u64 {
    VzBackend::started_at()
}

impl Backend for VzBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Vz
    }

    fn create(&self, device: &Device, dir: &Path) -> Result<()> {
        self.helper_program()?;
        if matches!(device.spec.image, ImageRef::Disk { .. }) {
            return Err(Error::InvalidSpec(
                "a virtualization device installs macOS from a restore image; it cannot boot a disk image".into(),
            ));
        }
        std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        files::write_meta(dir, &VzMeta::default())
    }

    fn installable_releases(&self, data_dir: &Path) -> Vec<super::MacosRelease> {
        let folder = self
            .config
            .ipsw_dir
            .clone()
            .unwrap_or_else(|| data_dir.join("ipsw"));
        let mut releases = vec![super::MacosRelease {
            version: ipsw::LATEST.into(),
            name: "(download from Apple)".into(),
        }];
        releases.extend(
            ipsw::scan(&folder)
                .into_iter()
                .map(|image| super::MacosRelease {
                    version: image.version,
                    name: "(local IPSW)".into(),
                }),
        );
        releases
    }

    fn finish_setup(&self, device: &Device, dir: &Path) -> Result<()> {
        // The desktop stops the VM before confirmation, so this works without live save support.
        self.snapshot(device, dir, CLEAN_SNAPSHOT)?;
        mark_setup_done(dir)
    }

    fn install(&self, device: &Device, dir: &Path, progress: Progress<'_>) -> Result<()> {
        let helper = self.helper_program()?;
        let ImageRef::Recovery { version } = &device.spec.image else {
            return Err(Error::InvalidSpec("nothing to install from".into()));
        };
        let image = self.resolve_ipsw(&helper, dir, version, progress)?;
        let cfg = Self::run_config(device);
        let args: Vec<String> = [
            "install".to_string(),
            "--bundle".into(),
            dir.display().to_string(),
            "--ipsw".into(),
            image.display().to_string(),
            "--cpus".into(),
            cfg.cpus.to_string(),
            "--memory-mb".into(),
            cfg.memory_mib.to_string(),
            "--disk-gb".into(),
            device.spec.disk_gib.to_string(),
            "--width".into(),
            cfg.width.to_string(),
            "--height".into(),
            cfg.height.to_string(),
            "--ppi".into(),
            cfg.ppi.to_string(),
        ]
        .into();
        progress("installing macOS", Some(0.0));
        let mut meta = files::read_meta(dir);
        let last = run_oneshot(&helper, &args, None, |m| {
            if let Some(f) = m.get("progress").and_then(Value::as_f64) {
                progress("installing macOS", Some(f.clamp(0.0, 1.0)));
            }
            if let Some(v) = m.get("os_version").and_then(Value::as_str) {
                meta.os_version = Some(v.to_string());
                meta.build = m.get("build").and_then(Value::as_str).map(String::from);
            }
        })?;
        if last.get("done").and_then(Value::as_bool) != Some(true) {
            return Err(Error::backend(
                BACKEND,
                "the installer ended without saying it was done",
            ));
        }
        meta.installed = true;
        files::write_meta(dir, &meta)?;
        progress("saving the installed disk", None);
        files::save_snapshot(dir, INSTALLED_SNAPSHOT, now(), None, None)?;
        progress("installing macOS", Some(1.0));
        Ok(())
    }

    fn start(&self, device: &Device, dir: &Path) -> Result<()> {
        // A restart (from `error` with the helper still up) ends the old one first.
        self.shut_down(device, false, Duration::from_secs(1))?;
        self.exits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device.id.0);
        Self::require_installed(dir)?;
        let helper = self.helper_program()?;
        let meta = files::read_meta(dir);
        let token = if meta.setup_done {
            None
        } else {
            Self::token_of(dir)
        };
        let folder = if self.desktop_shares {
            shares::for_start(dir)?
        } else {
            None
        };
        let share = files::write_share(dir, token.as_deref(), self.config.agent_pkg.as_deref())?;
        let cfg = Self::run_config(device);
        let log_path = dir.join(files::HELPER_LOG);
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| Error::io(&log_path, e))?;
        let mut args = Self::run_args(dir, &cfg, &share);
        if let Some(grant) = &folder {
            args.extend([
                "--user-share".into(),
                grant.path.display().to_string(),
                "--user-share-mode".into(),
                grant.mode().into(),
            ]);
        }
        let process = Arc::new(HelperProcess::spawn(&helper, &args, dir, log)?);
        let ready = match process.wait_ready(self.config.start_timeout) {
            Ok(r) => r,
            Err(e) => {
                process.kill();
                return Err(with_log_tail(e, dir));
            }
        };
        if let Some(grant) = &folder {
            if ready.get("user_share_mode").and_then(Value::as_str) != Some(grant.mode()) {
                process.kill();
                return Err(Error::backend(BACKEND, "The helper did not confirm the selected folder mode. Update vz-helper or clear the shared folder."));
            }
        }
        let guest_port = ready.get("guest_port").and_then(Value::as_u64);
        let save_restore = ready.get("save_restore").and_then(Value::as_bool) == Some(true);
        let frames = match FramesServer::start(
            Arc::new(HelperFrames(process.clone())),
            (cfg.width, cfg.height),
            crate::frames::new_token(),
            self.config.frame_interval,
        ) {
            Ok(f) => f,
            Err(e) => {
                process.kill();
                return Err(Error::io("127.0.0.1", e));
            }
        };
        let endpoint = frames.endpoint().clone();
        let mut notes = Vec::new();
        if let Some(grant) = &folder {
            let mode = if grant.writable {
                "read and write"
            } else {
                "read only"
            };
            notes.push(format!(
                "Configured {mode}. Check /Volumes/My Shared Files/Shared in the guest."
            ));
        }
        if !save_restore {
            notes.push(
                "this Mac cannot save a running VM's memory: snapshots need the device stopped"
                    .to_string(),
            );
        }
        let info = RuntimeInfo {
            accelerator: "vz".into(),
            slow: false,
            accelerator_reason:
                "Apple's Virtualization framework runs the guest natively on Apple silicon".into(),
            applied: Applied {
                cpus: cfg.cpus,
                memory_mib: cfg.memory_mib,
                disk_gib: device.spec.disk_gib,
            },
            vnc: None,
            guest_channel: guest_port.map(|p| p as u16),
            pid: Some(process.pid),
            notes,
            started_at: now(),
        };
        let run = Arc::new(Run {
            helper: process.clone(),
            frames,
            info,
            endpoint,
            save_restore,
            cfg: Mutex::new(cfg),
            folder,
        });
        if let Err(e) = run.recheck_folder(dir) {
            process.kill();
            return Err(e);
        }
        // The run is findable from here, so a stop that comes while the guest boots can end it.
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(device.id.0.clone(), run);
        let booted = process.call("boot", json!({}), self.config.start_timeout);
        match booted {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = self.shut_down(device, false, Duration::from_secs(1));
                Err(with_log_tail(e, dir))
            }
        }
    }

    fn stop(&self, device: &Device, _dir: &Path) -> Result<()> {
        self.shut_down(device, true, self.config.stop_timeout)
    }

    fn stop_with(&self, device: &Device, _dir: &Path, opts: StopOptions) -> Result<()> {
        self.shut_down(
            device,
            !opts.force,
            opts.timeout.unwrap_or(self.config.stop_timeout),
        )
    }

    fn take_exit(&self, device: &Device) -> Option<VmExit> {
        self.exits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device.id.0)
    }

    fn check(&self) -> HostCheck {
        let mut check = HostCheck::default();
        if !Self::on_apple_silicon() && !self.config.helper_is_explicit() {
            check.problem =
                Some("Apple's Virtualization framework needs an Apple-silicon Mac".into());
            return check;
        }
        match self.probe() {
            Ok(p) => check.live_snapshots = Some(p.save_restore),
            Err(e) => check.problem = Some(e),
        }
        check
    }

    fn health(&self, device: &Device, _dir: &Path) -> Result<Option<String>> {
        let Some(run) = self.live_run(device) else {
            return Ok(Some("the VM's helper is not running.".into()));
        };
        Ok(match run.helper.call("state", json!({}), CALL) {
            Ok(r) if r.str("state") == Some("running") => None,
            Ok(r) => Some(format!(
                "the VM is {}",
                r.str("state").unwrap_or("in an unknown state")
            )),
            Err(e) => Some(format!("the VM's helper does not answer: {e}")),
        })
    }

    fn reset(&self, device: &Device, dir: &Path, running: bool) -> Result<()> {
        let baseline = if files::read_snapshot(dir, CLEAN_SNAPSHOT).is_some() {
            CLEAN_SNAPSHOT
        } else if files::read_snapshot(dir, INSTALLED_SNAPSHOT).is_some() {
            INSTALLED_SNAPSHOT
        } else {
            return Err(Error::backend(
                BACKEND,
                "the device has no baseline to return to (macOS is not installed)",
            ));
        };
        if running {
            if let (Some(run), Some(snap)) =
                (self.live_run(device), files::read_snapshot(dir, baseline))
            {
                // The running VM goes straight back to the saved memory state.
                if snap.includes_memory {
                    return self.live_restore(&run, dir, baseline);
                }
            }
        }
        self.restore_disk_only(device, dir, baseline)?;
        if running {
            self.start(device, dir)?;
        }
        Ok(())
    }

    fn snapshot(&self, device: &Device, dir: &Path, name: &str) -> Result<()> {
        super::qemu::validate_snapshot_name(name)?;
        Self::require_installed(dir)?;
        match self.live_run(device) {
            Some(run) => {
                if !run.save_restore {
                    return Err(Error::backend(
                        BACKEND,
                        "this Mac cannot save a running VM's memory; stop the device to take a snapshot",
                    ));
                }
                let tmp = dir.join(format!(".{name}.state"));
                let cfg = run.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let saved = Self::while_paused(&run, || {
                    run.helper.call(
                        "save_state",
                        json!({"path": tmp.display().to_string()}),
                        SLOW_CALL,
                    )?;
                    files::save_snapshot(dir, name, now(), Some(cfg), Some(&tmp))
                });
                if saved.is_err() {
                    let _ = files::remove_file(&tmp);
                }
                saved
            }
            None => files::save_snapshot(dir, name, now(), None, None),
        }
    }

    fn restore_snapshot(&self, device: &Device, dir: &Path, name: &str) -> Result<()> {
        super::qemu::validate_snapshot_name(name)?;
        let snap = files::read_snapshot(dir, name).ok_or_else(|| no_snapshot(name))?;
        match self.live_run(device) {
            Some(run) => {
                if !snap.includes_memory {
                    return Err(Error::backend(
                        BACKEND,
                        format!("snapshot {name} was taken while stopped; stop the device to restore it"),
                    ));
                }
                self.live_restore(&run, dir, name)
            }
            None => files::apply_snapshot(dir, name),
        }
    }

    fn delete_snapshot(&self, _device: &Device, dir: &Path, name: &str) -> Result<()> {
        super::qemu::validate_snapshot_name(name)?;
        files::read_snapshot(dir, name).ok_or_else(|| no_snapshot(name))?;
        files::remove_dir(&files::snapshot_dir(dir, name))
    }

    fn snapshots(&self, _device: &Device, dir: &Path) -> Result<Vec<SnapshotInfo>> {
        Ok(files::list_snapshots(dir)
            .into_iter()
            .map(|(name, m)| SnapshotInfo {
                name,
                created_at: m.created_at,
                includes_memory: m.includes_memory,
            })
            .collect())
    }

    fn runtime(&self, device: &Device, _dir: &Path) -> Result<Option<RuntimeInfo>> {
        Ok(self.live_run(device).map(|r| r.info.clone()))
    }

    fn duplicate(
        &self,
        _source: &Device,
        source_dir: &Path,
        _copy: &Device,
        copy_dir: &Path,
        progress: &dyn Fn(f64),
    ) -> Result<()> {
        // The bundle's own files, each a full file of its own: an APFS clone where the volume has them (instant,
        // sharing blocks until either changes), else a plain copy with progress after a check for room. The
        // copy gets no snapshots from the source, no shared folder and no `config.json` (so a new NAT address); it
        // is the same installed Mac otherwise, setup state included. Two things are made new, not copied: its
        // `MachineIdentifier` (two running VMs must not share one; the helper writes a fresh one) and its `clean`
        // baseline (the copy as it is now, so a reset returns here).
        let helper = self.helper_program()?;
        std::fs::create_dir_all(copy_dir).map_err(|e| Error::io(copy_dir, e))?;
        let result = (|| {
            crate::disk::clone_or_copy(
                &source_dir.join(files::DISK),
                &copy_dir.join(files::DISK),
                &|f| progress(f * 0.99),
            )?;
            for f in [files::AUXILIARY, files::HARDWARE_MODEL, files::VZ_JSON] {
                let from = source_dir.join(f);
                if from.exists() {
                    crate::disk::clone_or_copy(&from, &copy_dir.join(f), &|_| {})?;
                }
            }
            let id = copy_dir.join(files::MACHINE_ID);
            run_oneshot(
                &helper,
                &[
                    "machine-id".into(),
                    "--out".into(),
                    id.display().to_string(),
                ],
                Some(Duration::from_secs(30)),
                |_| {},
            )?;
            if !id.is_file() {
                return Err(Error::backend(
                    BACKEND,
                    "the helper wrote no machine identifier for the copy",
                ));
            }
            files::save_snapshot(copy_dir, CLEAN_SNAPSHOT, now(), None, None)?;
            progress(1.0);
            Ok(())
        })();
        if result.is_err() {
            for f in [
                files::DISK,
                files::AUXILIARY,
                files::HARDWARE_MODEL,
                files::MACHINE_ID,
                files::VZ_JSON,
            ] {
                let _ = files::remove_file(&copy_dir.join(f));
            }
            let _ = files::remove_dir(&copy_dir.join(files::SNAPSHOTS));
        }
        result
    }

    fn delete(&self, device: &Device, dir: &Path) -> Result<()> {
        self.shut_down(device, false, Duration::from_secs(1))?;
        for f in [
            files::DISK,
            files::AUXILIARY,
            files::HARDWARE_MODEL,
            files::MACHINE_ID,
            "config.json",
            files::VZ_JSON,
            files::HELPER_LOG,
        ] {
            files::remove_file(&dir.join(f))?;
        }
        files::remove_dir(&dir.join(files::SNAPSHOTS))?;
        files::remove_dir(&dir.join(files::SHARE))
    }

    fn frames(&self, device: &Device, _dir: &Path) -> Result<Option<FramesEndpoint>> {
        Ok(self.live_run(device).map(|r| r.endpoint.clone()))
    }

    fn subscribe_frames(&self, device: &Device) -> Option<Subscription> {
        self.live_run(device).map(|r| r.frames.subscribe())
    }

    fn desktop_display(&self, device: &Device) -> Option<super::DesktopDisplay> {
        let run = self.live_run(device)?;
        // A delayed key-up belongs to this exact helper, even after a restart
        // under the same device id. The window must not keep an old VM alive.
        let original = Arc::downgrade(&run);
        Some(super::DesktopDisplay {
            subscription: run.frames.subscribe(),
            input: Box::new(move |event| {
                let run = original
                    .upgrade()
                    .ok_or_else(|| Error::backend(BACKEND, "the display session ended"))?;
                send_input(&run.helper, event)
            }),
        })
    }

    fn screen_size(&self, device: &Device) -> Option<(u32, u32)> {
        let run = self.live_run(device)?;
        let c = run.cfg.lock().unwrap_or_else(|e| e.into_inner());
        Some((c.width, c.height))
    }

    fn send_input(&self, device: &Device, _dir: &Path, event: &InputEvent) -> Result<()> {
        let run = self.running(device)?;
        send_input(&run.helper, event)
    }

    fn set_display_live(
        &self,
        device: &Device,
        _dir: &Path,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32)> {
        let run = self.running(device)?;
        let r = run
            .helper
            .call("display", json!({"width": width, "height": height}), CALL)?;
        let got = (
            display_dimension(r.u64("width"))?,
            display_dimension(r.u64("height"))?,
        );
        let mut c = run.cfg.lock().unwrap_or_else(|e| e.into_inner());
        c.width = got.0;
        c.height = got.1;
        Ok(got)
    }
}

fn display_dimension(value: Option<u64>) -> Result<u32> {
    value
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| Error::backend(BACKEND, "invalid display size from vz-helper"))
}

fn no_snapshot(name: &str) -> Error {
    Error::backend(BACKEND, format!("the device has no snapshot named {name}"))
}

/// Adds the tail of the helper's log to an error: what the helper said before it failed.
fn with_log_tail(e: Error, dir: &Path) -> Error {
    let text = std::fs::read_to_string(dir.join(files::HELPER_LOG)).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(3)..].join("; ");
    if tail.is_empty() {
        e
    } else {
        Error::backend(BACKEND, format!("{e}: {tail}").replacen("vz: ", "", 1))
    }
}

fn keys_call(helper: &HelperProcess, strokes: &[(u16, bool, String)], delay_ms: u32) -> Result<()> {
    let list: Vec<Value> = strokes
        .iter()
        .map(|(code, down, chars)| json!([code, down, chars]))
        .collect();
    helper.call("keys", json!({"strokes": list, "delay_ms": delay_ms}), CALL)?;
    Ok(())
}

fn modifier_strokes(modifiers: &[u32], down: bool) -> Vec<(u16, bool, String)> {
    modifiers
        .iter()
        .filter_map(|m| keys::modifier_keycode(*m))
        .map(|c| (c, down, String::new()))
        .collect()
}

/// Turns one input event into helper calls.
fn send_input(helper: &HelperProcess, event: &InputEvent) -> Result<()> {
    match event {
        InputEvent::Text(text) => {
            let mut strokes = Vec::new();
            for c in text.chars() {
                // DRIFT: a character with no key on the US layout goes to the helper as a characters-only
                // stroke (key code CHARS_ONLY); the helper posts it as text, which only some guests take.
                let s = keys::for_char(c).unwrap_or_else(|| keys::Stroke {
                    keycode: keys::CHARS_ONLY,
                    shift: false,
                    chars: c.to_string(),
                });
                if s.shift {
                    strokes.push((keys::KEY_SHIFT, true, String::new()));
                }
                strokes.push((s.keycode, true, s.chars.clone()));
                strokes.push((s.keycode, false, s.chars));
                if s.shift {
                    strokes.push((keys::KEY_SHIFT, false, String::new()));
                }
            }
            keys_call(helper, &strokes, 8)
        }
        InputEvent::Key {
            keysym,
            press,
            modifiers,
        } => {
            let (code, shift, chars) = match keys::modifier_keycode(*keysym) {
                Some(code) => (code, false, String::new()),
                None => {
                    let s = keys::for_keysym(*keysym).ok_or_else(|| {
                        Error::backend(
                            BACKEND,
                            format!("key {keysym:#x} has no key on the virtual keyboard"),
                        )
                    })?;
                    (s.keycode, s.shift, s.chars)
                }
            };
            let mut all: Vec<u32> = modifiers.clone();
            let mut strokes = modifier_strokes(&all, true);
            let shift_held = modifiers.contains(&0xffe1);
            if shift && !shift_held {
                strokes.push((keys::KEY_SHIFT, true, String::new()));
                all.push(0xffe1);
            }
            match press {
                KeyPress::Press => {
                    strokes.push((code, true, chars.clone()));
                    strokes.push((code, false, chars));
                }
                KeyPress::Down => strokes.push((code, true, chars)),
                KeyPress::Up => strokes.push((code, false, chars)),
            }
            let mut release = modifier_strokes(&all, false);
            release.reverse();
            strokes.extend(release);
            keys_call(helper, &strokes, 8)
        }
        InputEvent::Pointer {
            action,
            x,
            y,
            button,
            dx,
            dy,
            modifiers,
        } => {
            let b = match button {
                PointerButton::Left => "left",
                PointerButton::Right => "right",
                PointerButton::Middle => "middle",
            };
            let at = |action: &str, clicks: u32| {
                helper.call(
                    "pointer",
                    json!({"action": action, "x": x, "y": y, "button": b, "clicks": clicks}),
                    CALL,
                )
            };
            let down = modifier_strokes(modifiers, true);
            if !down.is_empty() {
                keys_call(helper, &down, 0)?;
            }
            let result = (|| -> Result<()> {
                match action {
                    PointerAction::Move => {
                        at("move", 0)?;
                    }
                    PointerAction::Down => {
                        at("move", 0)?;
                        at("down", 1)?;
                    }
                    PointerAction::Up => {
                        at("move", 0)?;
                        at("up", 1)?;
                    }
                    PointerAction::Click | PointerAction::DoubleClick => {
                        let times = if *action == PointerAction::Click {
                            1
                        } else {
                            2
                        };
                        at("move", 0)?;
                        for n in 1..=times {
                            at("down", n)?;
                            std::thread::sleep(Duration::from_millis(15));
                            at("up", n)?;
                            std::thread::sleep(Duration::from_millis(15));
                        }
                    }
                    PointerAction::Scroll => {
                        helper.call("scroll", json!({"x": x, "y": y, "dx": dx, "dy": dy}), CALL)?;
                    }
                }
                Ok(())
            })();
            let mut up = modifier_strokes(modifiers, false);
            up.reverse();
            if !up.is_empty() {
                // Always attempt release. A failed release leaves input state uncertain.
                return result.and(keys_call(helper, &up, 0));
            }
            result
        }
    }
}

#[cfg(test)]
mod setup_tests {
    use super::*;

    #[test]
    fn choices_match_the_restore_images_on_disk() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("ipsw");
        let backend = VzBackend::with_config(VzConfig::default());
        let versions = || {
            backend
                .installable_releases(data.path())
                .into_iter()
                .map(|r| r.version)
                .collect::<Vec<_>>()
        };
        assert_eq!(versions(), ["latest"]);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("UniversalMac_15.2_24C101_Restore.ipsw"), b"x").unwrap();
        assert_eq!(versions(), ["latest", "15.2"]);
    }

    #[test]
    fn manual_confirmation_saves_a_stopped_baseline() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path();
        files::write_meta(
            dir,
            &VzMeta {
                installed: true,
                ..Default::default()
            },
        )
        .unwrap();
        for name in [files::DISK, files::AUXILIARY] {
            std::fs::write(dir.join(name), b"installed").unwrap();
        }
        let spec = crate::DeviceSpec::new("Test", BackendKind::Vz);
        let mut device = Device::new(spec, BackendKind::Vz);
        device.state = crate::DeviceState::Stopped;
        VzBackend::with_config(VzConfig::default())
            .finish_setup(&device, dir)
            .unwrap();
        assert!(files::read_meta(dir).setup_done);
        assert!(
            !files::read_snapshot(dir, CLEAN_SNAPSHOT)
                .unwrap()
                .includes_memory
        );
    }
}

#[cfg(test)]
mod display_tests {
    use super::display_dimension;

    #[test]
    fn only_confirmed_dimensions_can_update_pointer_geometry() {
        assert_eq!(display_dimension(Some(1440)).ok(), Some(1440));
        for invalid in [None, Some(0), Some(u64::from(u32::MAX) + 1)] {
            assert!(display_dimension(invalid).is_err());
        }
    }
}
