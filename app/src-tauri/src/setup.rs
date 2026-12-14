//! First-setup state for the wizard, and the install flow's progress.
//!
//! STUB (MAC-E3): MAC-E3 owns the OSK key (kept in the OS keychain through `keyring`) and the install flow
//! (OpenCore, downloading macOS recovery from Apple). Until it merges, these commands have the interface the
//! window is built against, but do not do the work:
//!
//! - `setup_status`: reports whether the OSK key was given. The stub holds it in memory only (never on disk, never
//!   in a log) so it is asked for again at every start.
//! - `setup_store_osk` / `setup_clear_osk`: the in-memory stand-ins for the keychain calls.
//! - `setup_start_install`: always fails, naming MAC-E3.
//!
//! To wire MAC-E3: replace the bodies below with calls into the core, keep the names and the JSON shapes
//! (`app/src/core.ts` has the mirror types), and delete [`STUB_NOTE`].

use std::sync::Mutex;

use serde::Serialize;

/// Shown in the window next to anything this module stands in for.
pub const STUB_NOTE: &str =
    "MAC-E3 (the OSK key in the OS keychain, OpenCore and the macOS download) has not landed; \
this part of the window is a placeholder.";

/// The OSK key is a 64-character ASCII string.
pub const OSK_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    /// Something must be given or done before a device can install macOS.
    Required,
    /// MAC-E3's install flow is running. Nothing sets it until MAC-E3 lands.
    #[allow(dead_code)]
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
    /// Present while this is the MAC-E3 stub.
    pub stub: Option<&'static str>,
}

#[derive(Default)]
pub struct SetupStub {
    osk: Mutex<Option<String>>,
}

impl SetupStub {
    pub fn status(&self) -> SetupStatus {
        let stored = self.osk.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        SetupStatus {
            state: if stored {
                SetupState::Done
            } else {
                SetupState::Required
            },
            osk_stored: stored,
            install: InstallProgress {
                phase: "idle",
                percent: None,
                message: "Nothing is installing.".into(),
            },
            stub: Some(STUB_NOTE),
        }
    }

    /// Checks the key's shape and holds it in memory.
    pub fn store_osk(&self, key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.len() != OSK_LEN || !key.is_ascii() {
            return Err(format!(
                "the OSK key is {OSK_LEN} ASCII characters; this one has {}",
                key.chars().count()
            ));
        }
        *self.osk.lock().unwrap_or_else(|e| e.into_inner()) = Some(key.to_string());
        Ok(())
    }

    pub fn clear_osk(&self) {
        *self.osk.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn start_install(&self, _device_id: &str) -> Result<(), String> {
        Err(format!(
            "installing macOS is not available yet: {STUB_NOTE}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_checks_the_key_shape_and_never_echoes_it() {
        let s = SetupStub::default();
        assert_eq!(s.status().state, SetupState::Required);
        let err = s.store_osk("short").unwrap_err();
        assert!(err.contains("64") && !err.contains("short"), "{err}");
        assert!(s.store_osk(&"é".repeat(64)).is_err());
        let key = "k".repeat(OSK_LEN);
        s.store_osk(&format!("  {key}\n")).unwrap();
        let st = s.status();
        assert!(st.osk_stored && st.state == SetupState::Done);
        assert!(!serde_json::to_string(&st).unwrap().contains(&key));
        s.clear_osk();
        assert!(!s.status().osk_stored);
        assert!(s.start_install("id").unwrap_err().contains("MAC-E3"));
    }
}
