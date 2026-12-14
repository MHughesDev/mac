//! Where the Virtualization backend finds its helper and its restore images, and its timeouts.
//!
//! - `MACOS_EMULATOR_VZ_HELPER`: the `vz-helper` program (tests point it at a fake). Otherwise `vz-helper` next to
//!   the running program, then on `PATH`.
//! - `MACOS_EMULATOR_IPSW_DIR`: where restore images (`*.ipsw`) are kept and downloaded to. Otherwise `ipsw` in the
//!   data directory (the parent of `devices/`).
//! - `MACOS_EMULATOR_AGENT_PKG`: the guest agent's installer package, copied into the VM's shared folder when there
//!   is one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{Error, Result};

pub const HELPER_ENV: &str = "MACOS_EMULATOR_VZ_HELPER";
pub const IPSW_DIR_ENV: &str = "MACOS_EMULATOR_IPSW_DIR";
pub const AGENT_PKG_ENV: &str = "MACOS_EMULATOR_AGENT_PKG";
/// The helper's file name.
pub const HELPER_NAME: &str = if cfg!(windows) {
    "vz-helper.exe"
} else {
    "vz-helper"
};

/// How the backend is set up.
#[derive(Clone, Debug)]
pub struct VzConfig {
    /// The helper to run; `None`: look for it ([`VzConfig::helper`]).
    pub helper: Option<PathBuf>,
    pub ipsw_dir: Option<PathBuf>,
    pub agent_pkg: Option<PathBuf>,
    /// How long the helper has to get ready, and then to boot the guest.
    pub start_timeout: Duration,
    /// How long a graceful stop waits for the guest before powering it off.
    pub stop_timeout: Duration,
    /// How often a watched screen is captured.
    pub frame_interval: Duration,
}

impl Default for VzConfig {
    fn default() -> Self {
        VzConfig {
            helper: None,
            ipsw_dir: None,
            agent_pkg: None,
            start_timeout: Duration::from_secs(60),
            stop_timeout: Duration::from_secs(60),
            frame_interval: crate::frames::DEFAULT_INTERVAL,
        }
    }
}

impl VzConfig {
    /// The defaults and the environment.
    pub fn from_env() -> Self {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        VzConfig {
            helper: var(HELPER_ENV),
            ipsw_dir: var(IPSW_DIR_ENV),
            agent_pkg: var(AGENT_PKG_ENV),
            ..Default::default()
        }
    }

    /// Whether the helper was named explicitly (a fake in tests, or an install the user pointed at).
    pub fn helper_is_explicit(&self) -> bool {
        self.helper.is_some()
    }

    /// The helper program.
    pub fn helper(&self) -> Result<PathBuf> {
        if let Some(p) = &self.helper {
            return if p.is_file() {
                Ok(p.clone())
            } else {
                Err(missing(format!("{} does not exist", p.display())))
            };
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let next = dir.join(HELPER_NAME);
                if next.is_file() {
                    return Ok(next);
                }
            }
        }
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let p = dir.join(HELPER_NAME);
                if p.is_file() {
                    return Ok(p);
                }
            }
        }
        Err(missing(format!(
            "it is not next to the emulator or on PATH; set {HELPER_ENV} to it"
        )))
    }

    /// Where restore images live, for the device directory `dir` (`<data>/devices/<id>`).
    pub fn ipsw_dir_for(&self, dir: &Path) -> PathBuf {
        if let Some(d) = &self.ipsw_dir {
            return d.clone();
        }
        let data = dir.parent().and_then(Path::parent).unwrap_or(dir);
        data.join("ipsw")
    }
}

fn missing(hint: String) -> Error {
    Error::MissingTool {
        tool: HELPER_NAME.into(),
        hint,
    }
}
