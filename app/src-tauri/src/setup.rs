//! First-setup state for the wizard, and the install flow's progress (MAC-E3).
//!
//! - `setup_status`: whether the OSK key is stored (in the OS keychain, through the core) and how the install stands.
//! - `setup_store_osk` / `setup_clear_osk`: the OSK key goes into the keychain, checked by format first. It is never
//!   written to a file or a log and no message here repeats it.
//! - `setup_start_install`: hands the running device to the interactive display. The standalone
//!   app does not have the headless guest probe. Completion requires the user's confirmation.
//! - `setup_complete`: stop, take the clean baseline and mark the selected device ready.
//!
//! QEMU reports its downloads through [`Setup::sink`]. VZ reports restore progress through
//! [`Emulator::create_prepared`]. The device record owns setup state once the display is live.

use std::sync::{Arc, Mutex, MutexGuard};

use macos_emulator_core::macos::fetch::{Progress, ProgressSink};
use macos_emulator_core::{Device, DeviceId, DeviceSpec, Emulator, SetupState as CoreSetup};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    /// Something must be given or done before a device can install macOS.
    Required,
    /// A download or the install is running.
    InProgress,
    Done,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallProgress {
    /// `idle`, `downloading`, `installing`, `done` or `failed`.
    pub phase: &'static str,
    /// 0 to 100 while a phase has a measurable length.
    pub percent: Option<f32>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupStatus {
    pub state: SetupState,
    pub osk_stored: bool,
    pub install: InstallProgress,
    /// Always `None` now that the setup is real; the field stays so the window's types do not change.
    pub stub: Option<&'static str>,
}

struct Inner {
    phase: &'static str,
    percent: Option<f32>,
    message: String,
}

/// The install's progress, shared between the download callbacks, the restore worker and the commands.
#[derive(Clone)]
pub struct Setup {
    inner: Arc<Mutex<Inner>>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            inner: Arc::new(Mutex::new(Inner {
                phase: "idle",
                percent: None,
                message: "Nothing is installing.".into(),
            })),
        }
    }
}

impl Setup {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Receives the core's download progress.
    pub fn sink(&self) -> ProgressSink {
        let this = self.clone();
        ProgressSink::new(move |p: &Progress| this.on_progress(p))
    }

    fn on_progress(&self, p: &Progress) {
        let mut g = self.lock();
        // A download after a finished or failed install starts a new run.
        if g.phase != "installing" {
            g.phase = "downloading";
        }
        g.percent = p.fraction().map(|f| (f * 100.0) as f32);
        g.message = match p.stage {
            "download" => format!("Downloading {}", p.what),
            "verify" => format!("Checking {}", p.what),
            _ => format!("Preparing {}", p.what),
        };
    }

    pub fn status(&self, emulator: &Emulator) -> SetupStatus {
        let stored = emulator.osk_stored().unwrap_or(false);
        let g = self.lock();
        let state = match g.phase {
            "downloading" | "installing" => SetupState::InProgress,
            "done" => SetupState::Done,
            "failed" => SetupState::Required,
            _ if stored => SetupState::Done,
            _ => SetupState::Required,
        };
        SetupStatus {
            state,
            osk_stored: stored,
            install: InstallProgress {
                phase: g.phase,
                percent: g.percent,
                message: g.message.clone(),
            },
            stub: None,
        }
    }

    /// Checks the key's shape and puts it in the keychain. The message never repeats the key.
    pub fn store_osk(&self, emulator: &Emulator, key: &str) -> Result<(), String> {
        emulator.set_osk(key.trim()).map_err(|e| e.to_string())
    }

    pub fn clear_osk(&self, emulator: &Emulator) -> Result<(), String> {
        emulator.clear_osk().map_err(|e| e.to_string())
    }

    fn set(&self, phase: &'static str, percent: Option<f32>, message: impl Into<String>) {
        let mut g = self.lock();
        g.phase = phase;
        g.percent = percent;
        g.message = message.into();
    }

    /// Report both backends' preparation work without blocking the UI or leaving a failed
    /// download stuck in progress. The device stays in `creating` until the restore has finished.
    pub fn create(&self, emulator: &Emulator, spec: DeviceSpec) -> Result<Device, String> {
        {
            let mut g = self.lock();
            if matches!(g.phase, "downloading" | "installing") {
                return Err("Another device is being prepared.".into());
            }
            g.phase = "downloading";
            g.message = "Preparing the device...".into();
            g.percent = None;
        }
        let result = emulator.create_prepared(spec, &|stage, fraction| {
            self.set(
                if stage.starts_with("installing") {
                    "installing"
                } else {
                    "downloading"
                },
                fraction.map(|f| (100.0 * f.clamp(0.0, 1.0)) as f32),
                stage,
            );
        });
        match result {
            Ok(device) => {
                self.set("idle", None, "Ready to start the device.");
                Ok(device)
            }
            Err(e) => {
                self.set("failed", None, e.to_string());
                Err(e.to_string())
            }
        }
    }

    pub fn start_install(&self, emulator: &Emulator, device_id: &str) -> Result<(), String> {
        let id = DeviceId(device_id.to_string());
        let device = emulator.get(&id).map_err(|e| e.to_string())?;
        if device.setup == CoreSetup::Done {
            return Err("This device has already completed setup.".into());
        }
        emulator.start(&id).map_err(|e| {
            self.set("failed", None, e.to_string());
            e.to_string()
        })?;
        self.set("idle", None, "Finish setup on the device screen.");
        Ok(())
    }

    /// The person says macOS reached its first desktop.
    pub fn complete(&self, emulator: &Emulator, device_id: &str) -> Result<(), String> {
        emulator
            .complete_setup(&DeviceId(device_id.to_string()))
            .map_err(|e| e.to_string())?;
        self.set(
            "done",
            Some(100.0),
            "macOS is installed. The clean baseline is taken.",
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use macos_emulator_core::macos::fetch::Progress;

    #[test]
    fn progress_becomes_a_percentage_and_a_sentence() {
        let s = Setup::default();
        s.sink().report(&Progress {
            stage: "download",
            what: "macOS Tahoe".into(),
            done: 25,
            total: Some(100),
        });
        let g = s.lock();
        assert_eq!(g.phase, "downloading");
        assert_eq!(g.percent, Some(25.0));
        assert!(g.message.contains("macOS Tahoe"));
    }

    #[test]
    fn a_download_does_not_overwrite_a_running_install() {
        let s = Setup::default();
        s.set("installing", None, "x");
        s.sink().report(&Progress {
            stage: "download",
            what: "a".into(),
            done: 1,
            total: None,
        });
        assert_eq!(s.lock().phase, "installing");
    }
}
