//! First-setup state for the wizard, and the install flow's progress (MAC-E3).
//!
//! - `setup_status`: whether the OSK key is stored (in the OS keychain, through the core) and how the install stands.
//! - `setup_store_osk` / `setup_clear_osk`: the OSK key goes into the keychain, checked by format first. It is never
//!   written to a file or a log and no message here repeats it.
//! - `setup_start_install`: starts the device (its recovery image was downloaded and its disks made by `create`) and
//!   watches the person's install until the core detects that it finished (`Emulator::poll_setup`), at which point
//!   the core takes the `clean` baseline.
//! - `setup_complete`: the person says macOS reached its first desktop; the same finish without the guest agent.
//!
//! Downloads report through [`Setup::sink`], which the emulator's QEMU backend is given at start-up, so the wizard's
//! progress bar moves while `create` downloads OpenCore and macOS.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use macos_emulator_core::macos::fetch::{Progress, ProgressSink};
use macos_emulator_core::{DeviceId, Emulator, SetupState as CoreSetup};
use serde::Serialize;

/// How often the install is checked for being finished.
const POLL: Duration = Duration::from_secs(5);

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
    /// The device whose install is being watched.
    device: Option<String>,
}

/// The install's progress, shared between the download callbacks, the watcher thread and the commands.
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
                device: None,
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

    /// Starts the device and watches its setup until the core says it is done (or the device stops).
    pub fn start_install(&self, emulator: &Arc<Emulator>, device_id: &str) -> Result<(), String> {
        if !emulator.osk_stored().map_err(|e| e.to_string())? {
            return Err("the OSK key is not stored yet: give it first".into());
        }
        let id = DeviceId(device_id.to_string());
        {
            let mut g = self.lock();
            if g.phase == "installing" && g.device.as_deref() == Some(device_id) {
                return Ok(());
            }
            g.device = Some(device_id.to_string());
        }
        let device = emulator.get(&id).map_err(|e| e.to_string())?;
        if device.setup == CoreSetup::Done {
            self.set(
                "done",
                Some(100.0),
                "macOS is already set up on this device.",
            );
            return Ok(());
        }
        emulator.start(&id).map_err(|e| {
            self.set("failed", None, e.to_string());
            e.to_string()
        })?;
        self.set(
            "installing",
            None,
            "Finish the macOS installer in the window. DeviceLab notices when it is done.",
        );
        let (this, emulator) = (self.clone(), Arc::clone(emulator));
        std::thread::spawn(move || this.watch(&emulator, &id));
        Ok(())
    }

    fn watch(&self, emulator: &Emulator, id: &DeviceId) {
        loop {
            std::thread::sleep(POLL);
            if self.lock().phase != "installing" {
                return;
            }
            match emulator.poll_setup(id) {
                Ok(CoreSetup::Done) => {
                    self.set(
                        "done",
                        Some(100.0),
                        "macOS is installed. The clean baseline is taken.",
                    );
                    return;
                }
                Ok(_) => {
                    // The person stopped the device: the install is no longer being watched.
                    let running = emulator
                        .get(id)
                        .map(|d| d.state == macos_emulator_core::DeviceState::Running)
                        .unwrap_or(false);
                    if !running {
                        self.set(
                            "idle",
                            None,
                            "The device was stopped before setup finished.",
                        );
                        return;
                    }
                }
                Err(e) => {
                    self.set("failed", None, e.to_string());
                    return;
                }
            }
        }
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
