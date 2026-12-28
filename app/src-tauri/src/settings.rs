//! The window's own settings: how the Mac keyboard maps onto the host's, the release chord, the acceleration
//! choice, clipboard sync. They belong to the window, not to a device, so they live in `window-settings.json` in
//! the data directory and not in the core.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A modifier on the host's keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostModifier {
    Ctrl,
    Alt,
    /// The Windows key, or Super on Linux, or Command on a Mac.
    Meta,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    /// Which host key acts as the guest's Command key (Windows key by default).
    pub cmd_key: HostModifier,
    /// Which host key acts as the guest's Option key (Alt by default).
    pub option_key: HostModifier,
    /// Keys that, pressed together, give the keyboard back to the host: `ctrl+alt` or `ctrl+shift+alt`.
    pub release_chord: String,
    /// `auto`, or force `kvm`, `whpx`, `hvf` or `tcg`. Takes effect when the app next starts.
    pub accelerator: String,
    /// Copy text between the host's clipboard and the guest's.
    pub clipboard_sync: bool,
    /// Ask GitHub, once at startup, whether a newer release exists, and show a notice if so (never installs).
    pub check_updates: bool,
    /// The wizard was skipped or finished: do not open it at startup.
    pub setup_dismissed: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        WindowSettings {
            cmd_key: HostModifier::Meta,
            option_key: HostModifier::Alt,
            release_chord: "ctrl+alt".into(),
            accelerator: "auto".into(),
            clipboard_sync: true,
            check_updates: true,
            setup_dismissed: false,
        }
    }
}

const ACCELERATORS: [&str; 5] = ["auto", "kvm", "whpx", "hvf", "tcg"];
const CHORDS: [&str; 2] = ["ctrl+alt", "ctrl+shift+alt"];

impl WindowSettings {
    /// Checks the settings; the error says what to change.
    pub fn validate(&self) -> Result<(), String> {
        if self.cmd_key == self.option_key {
            return Err("Command and Option cannot be the same host key".into());
        }
        if !ACCELERATORS.contains(&self.accelerator.as_str()) {
            return Err(format!("unknown accelerator {:?}", self.accelerator));
        }
        if !CHORDS.contains(&self.release_chord.as_str()) {
            return Err(format!("unknown release chord {:?}", self.release_chord));
        }
        Ok(())
    }

    /// The `MACOS_EMULATOR_ACCEL` value this choice means: nothing for `auto`.
    pub fn accel_env(&self) -> Option<&str> {
        (self.accelerator != "auto").then_some(self.accelerator.as_str())
    }
}

/// Where the settings file lives.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("window-settings.json")
}

/// Reads the settings; a missing or unreadable file means the defaults.
pub fn load(data_dir: &Path) -> WindowSettings {
    std::fs::read(path(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<WindowSettings>(&b).ok())
        .filter(|s| s.validate().is_ok())
        .unwrap_or_default()
}

/// Writes the settings atomically (a temp file, then a rename).
pub fn save(data_dir: &Path, settings: &WindowSettings) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    let target = path(data_dir);
    let tmp = target.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("{}: {e}", target.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let s = WindowSettings::default();
        s.validate().unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), s, "no file means the defaults");
        let mut t = s.clone();
        t.cmd_key = HostModifier::Ctrl;
        t.option_key = HostModifier::Alt;
        t.accelerator = "tcg".into();
        save(dir.path(), &t).unwrap();
        assert_eq!(load(dir.path()), t);
        assert_eq!(t.accel_env(), Some("tcg"));
        assert_eq!(s.accel_env(), None);
    }

    #[test]
    fn old_or_webview_supplied_paths_cannot_authorize_sharing() {
        let settings: WindowSettings = serde_json::from_str(
            r#"{"shared_folders":{"vm":"/tmp/shared"},"writable_shares":["vm"]}"#,
        )
        .unwrap();
        let saved = serde_json::to_value(settings).unwrap();
        assert!(saved.get("shared_folders").is_none());
        assert!(saved.get("writable_shares").is_none());
    }

    #[test]
    fn bad_settings_are_refused_and_a_bad_file_is_ignored() {
        let s = WindowSettings {
            option_key: HostModifier::Meta,
            ..Default::default()
        };
        assert!(s.validate().unwrap_err().contains("same host key"));
        let s = WindowSettings {
            accelerator: "magic".into(),
            ..Default::default()
        };
        assert!(s.validate().is_err());
        let s = WindowSettings {
            release_chord: "f".into(),
            ..Default::default()
        };
        assert!(s.validate().is_err());
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(path(dir.path()), b"{not json").unwrap();
        assert_eq!(load(dir.path()), WindowSettings::default());
        // Unknown and missing fields are fine: new versions add settings.
        std::fs::write(
            path(dir.path()),
            br#"{"clipboard_sync": false, "future": 1}"#,
        )
        .unwrap();
        assert!(!load(dir.path()).clipboard_sync);
    }
}
