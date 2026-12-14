//! The macOS Emulator window: a Tauri v2 shell around the core.
//!
//! The window is a client of the core (ADR-0030, "one core per emulator"); every command here is a thin call into
//! [`macos_emulator_core::Emulator`]. The display, the toolbar and the device manager are placeholders until
//! MAC-E5.

use macos_emulator_core::{DeviceId, DeviceStore, Emulator, VERSION};
use serde::Serialize;

/// The emulator, or why it could not open its data directory (shown in the window instead of crashing).
struct AppState {
    emulator: Result<Emulator, String>,
}

impl AppState {
    fn emulator(&self) -> Result<&Emulator, String> {
        self.emulator.as_ref().map_err(Clone::clone)
    }
}

#[derive(Debug, Serialize)]
struct AppInfo {
    version: &'static str,
    backend: String,
    data_dir: String,
}

#[tauri::command]
async fn app_info(state: tauri::State<'_, AppState>) -> Result<AppInfo, String> {
    let emulator = state.emulator()?;
    Ok(AppInfo {
        version: VERSION,
        backend: emulator.backend_kind().to_string(),
        data_dir: emulator.store().root().display().to_string(),
    })
}

#[tauri::command]
async fn list_devices(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<macos_emulator_core::Device>, String> {
    state.emulator()?.list().map_err(|e| e.to_string())
}

/// A toolbar action on one device: `start`, `stop`, `reset` or `snapshot`.
#[tauri::command]
async fn device_action(
    state: tauri::State<'_, AppState>,
    id: String,
    action: String,
) -> Result<(), String> {
    let emulator = state.emulator()?;
    let id = DeviceId(id);
    let result = match action.as_str() {
        "start" => emulator.start(&id).map(drop),
        "stop" => emulator.stop(&id).map(drop),
        "reset" => emulator.reset(&id).map(drop),
        "snapshot" => emulator.snapshot(&id, "snapshot"),
        other => return Err(format!("unknown action {other:?}")),
    };
    result.map_err(|e| e.to_string())
}

/// Opens the emulator over the per-user data directory.
fn open_emulator() -> Result<Emulator, String> {
    DeviceStore::open_default()
        .map(Emulator::for_host)
        .map_err(|e| e.to_string())
}

/// Starts the window.
pub fn run() {
    tauri::Builder::default()
        .manage(AppState {
            emulator: open_emulator(),
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            list_devices,
            device_action
        ])
        .run(tauri::generate_context!())
        .expect("the macOS Emulator window failed to start");
}
