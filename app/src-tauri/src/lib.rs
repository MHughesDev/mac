//! The macOS Emulator window: a Tauri v2 shell around the core.
//!
//! The window is a client of the core (ADR-0030, "one core per emulator"); every command here is a thin call into
//! [`macos_emulator_core::Emulator`] or [`macos_emulator_core::DisplaySession`]. The window's own settings are in
//! [`settings`], the screen's path to the webview in [`display`], and MAC-E3's OSK key and
//! install flow in [`setup`].

mod display;
mod settings;
mod setup;
mod update;

use std::time::Duration;

use macos_emulator_core::spec::limits;
use macos_emulator_core::{
    Device, DeviceId, DeviceSpec, DeviceStore, DisplaySession, Emulator, MacModel, MacosRelease,
    RuntimeInfo, SnapshotInfo, VERSION,
};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};

use display::Displays;
use settings::WindowSettings;
use setup::{Setup, SetupStatus};

/// The emulator, or why it could not open its data directory (shown in the window instead of crashing).
struct AppState {
    emulator: Result<std::sync::Arc<Emulator>, String>,
    displays: Displays,
    settings: std::sync::Mutex<WindowSettings>,
    setup: Setup,
}

impl AppState {
    fn emulator(&self) -> Result<&Emulator, String> {
        self.emulator.as_deref().map_err(Clone::clone)
    }

    /// A handle for long-running setup work on the blocking pool.
    fn emulator_arc(&self) -> Result<std::sync::Arc<Emulator>, String> {
        self.emulator.clone()
    }

    fn data_dir(&self) -> Result<std::path::PathBuf, String> {
        Ok(self.emulator()?.store().root().to_path_buf())
    }
}

#[derive(Debug, Serialize)]
struct Limits {
    name_max_chars: usize,
    cpus_min: u32,
    cpus_max: u32,
    memory_mib_min: u64,
    memory_mib_max: u64,
    disk_gib_min: u64,
    disk_gib_max: u64,
    display_min: u32,
    display_max: u32,
}

#[derive(Debug, Serialize)]
struct AppInfo {
    version: &'static str,
    backend: String,
    data_dir: String,
    /// `windows`, `linux` or `macos`.
    host_os: &'static str,
    host_cpus: u32,
    /// The newest macOS major version this backend runs.
    max_macos_major: Option<u32>,
    /// The macOS releases this backend installs, newest first.
    macos_versions: Vec<MacosRelease>,
    /// The Mac models this backend can present, the default first.
    models: Vec<MacModel>,
    /// Why this host's backend cannot run, if it cannot.
    unavailable_reason: Option<&'static str>,
    default_spec: DeviceSpec,
    limits: Limits,
}

#[tauri::command]
async fn app_info(state: tauri::State<'_, AppState>) -> Result<AppInfo, String> {
    let emulator = state.emulator()?;
    let kind = emulator.backend_kind();
    let mut default_spec = DeviceSpec::new("macOS", kind);
    if kind == macos_emulator_core::BackendKind::Vz {
        default_spec.image = macos_emulator_core::ImageRef::Recovery {
            version: macos_emulator_core::backend::vz::ipsw::LATEST.into(),
        };
    }
    Ok(AppInfo {
        version: VERSION,
        backend: kind.to_string(),
        data_dir: emulator.store().root().display().to_string(),
        host_os: std::env::consts::OS,
        host_cpus: std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1),
        max_macos_major: kind.max_macos_major(),
        macos_versions: emulator.installable_releases(),
        models: kind.models(),
        unavailable_reason: kind.unavailable_reason(),
        default_spec,
        limits: Limits {
            name_max_chars: limits::NAME_MAX_CHARS,
            cpus_min: limits::CPUS_MIN,
            cpus_max: limits::CPUS_MAX,
            memory_mib_min: limits::MEMORY_MIB_MIN,
            memory_mib_max: limits::MEMORY_MIB_MAX,
            disk_gib_min: limits::DISK_GIB_MIN,
            disk_gib_max: limits::DISK_GIB_MAX,
            display_min: limits::DISPLAY_MIN,
            display_max: limits::DISPLAY_MAX,
        },
    })
}

/// Only the fields used by the window. The core's on-disk Device also holds
/// the private guest credential, which must never cross the IPC boundary.
#[derive(Serialize)]
struct DeviceView {
    id: DeviceId,
    spec: DeviceSpec,
    state: macos_emulator_core::DeviceState,
    backend: macos_emulator_core::BackendKind,
    created_at: u64,
    setup: macos_emulator_core::SetupState,
}

impl From<Device> for DeviceView {
    fn from(device: Device) -> Self {
        Self {
            id: device.id,
            spec: device.spec,
            state: device.state,
            backend: device.backend,
            created_at: device.created_at,
            setup: device.setup,
        }
    }
}

#[tauri::command]
async fn list_devices(state: tauri::State<'_, AppState>) -> Result<Vec<DeviceView>, String> {
    state
        .emulator()?
        .list()
        .map(|devices| devices.into_iter().map(DeviceView::from).collect())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_device(
    state: tauri::State<'_, AppState>,
    spec: DeviceSpec,
) -> Result<DeviceView, String> {
    let emulator = state.emulator_arc()?;
    let setup = state.setup.clone();
    tauri::async_runtime::spawn_blocking(move || setup.create(&emulator, spec))
        .await
        .map_err(|e| e.to_string())?
        .map(DeviceView::from)
}

#[tauri::command]
async fn update_device(
    state: tauri::State<'_, AppState>,
    id: String,
    spec: DeviceSpec,
) -> Result<DeviceView, String> {
    state
        .emulator()?
        .update(&DeviceId(id), spec)
        .map(DeviceView::from)
        .map_err(|e| e.to_string())
}

/// How far a duplicate has got, sent to the window while the disk copies.
#[derive(Clone, Debug, Serialize)]
struct DuplicateProgress {
    /// 0 to 1.
    fraction: f64,
}

/// A new device under `name` with the same settings and its own full copy of the stopped device's disk (no
/// snapshots). `on_progress` gets the fraction done as the disk copies.
#[tauri::command]
async fn duplicate_device(
    state: tauri::State<'_, AppState>,
    id: String,
    name: String,
    on_progress: Channel<DuplicateProgress>,
) -> Result<DeviceView, String> {
    let last = std::sync::Mutex::new(-1.0f64);
    state
        .emulator()?
        .duplicate(&DeviceId(id), &name, &|fraction| {
            // At most one message per percent.
            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
            if fraction >= 1.0 || fraction - *last >= 0.01 {
                *last = fraction;
                let _ = on_progress.send(DuplicateProgress { fraction });
            }
        })
        .map(DeviceView::from)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_device(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.displays.close(&id);
    state
        .emulator()?
        .delete(&DeviceId(id))
        .map_err(|e| e.to_string())
}

/// A toolbar action on one device: `start`, `stop`, `reset` or `snapshot` (a quick snapshot named `snapshot`).
#[tauri::command]
async fn device_action(
    state: tauri::State<'_, AppState>,
    id: String,
    action: String,
) -> Result<(), String> {
    let emulator = state.emulator()?;
    let id = DeviceId(id);
    if matches!(action.as_str(), "stop" | "reset") {
        // The VM goes away or restarts: the old screen connection is dead either way.
        state.displays.close(&id.0);
    }
    let result = match action.as_str() {
        "start" => emulator.start(&id).map(drop),
        "stop" => emulator.stop(&id).map(drop),
        "reset" => emulator.reset(&id).map(drop),
        "snapshot" => emulator.snapshot(&id, "snapshot"),
        other => return Err(format!("unknown action {other:?}")),
    };
    result.map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_snapshots(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Vec<SnapshotInfo>, String> {
    state
        .emulator()?
        .snapshots(&DeviceId(id))
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_snapshot(
    state: tauri::State<'_, AppState>,
    id: String,
    name: String,
) -> Result<(), String> {
    state
        .emulator()?
        .snapshot(&DeviceId(id), &name)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn restore_snapshot(
    state: tauri::State<'_, AppState>,
    id: String,
    name: String,
) -> Result<(), String> {
    // Restoring replaces the VM's memory: the picture changes under the connection, so reconnect after.
    state
        .emulator()?
        .restore_snapshot(&DeviceId(id), &name)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_snapshot(
    state: tauri::State<'_, AppState>,
    id: String,
    name: String,
) -> Result<(), String> {
    state
        .emulator()?
        .delete_snapshot(&DeviceId(id), &name)
        .map_err(|e| e.to_string())
}

/// What a running device runs with, without the VNC password (which never leaves Rust).
#[derive(Debug, Serialize)]
struct RuntimeView {
    accelerator: String,
    slow: bool,
    accelerator_reason: String,
    applied: macos_emulator_core::Applied,
    notes: Vec<String>,
    started_at: u64,
    pid: Option<u32>,
    screen: bool,
}

impl From<RuntimeInfo> for RuntimeView {
    fn from(r: RuntimeInfo) -> Self {
        RuntimeView {
            screen: r.vnc.is_some() || r.accelerator == "vz",
            accelerator: r.accelerator,
            slow: r.slow,
            accelerator_reason: r.accelerator_reason,
            applied: r.applied,
            notes: r.notes,
            started_at: r.started_at,
            pid: r.pid,
        }
    }
}

#[tauri::command]
async fn runtime_info(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<Option<RuntimeView>, String> {
    Ok(state
        .emulator()?
        .runtime(&DeviceId(id))
        .map_err(|e| e.to_string())?
        .map(RuntimeView::from))
}

#[derive(Debug, Serialize)]
struct DisplayInfo {
    width: u16,
    height: u16,
    name: String,
}

/// Opens the device's screen: frames, size changes and guest clipboard text arrive on `on_event` as the binary
/// messages described in [`display`].
#[tauri::command]
async fn display_open(
    state: tauri::State<'_, AppState>,
    id: String,
    on_event: Channel<InvokeResponseBody>,
) -> Result<DisplayInfo, String> {
    let runtime = state
        .emulator()?
        .runtime(&DeviceId(id.clone()))
        .map_err(|e| e.to_string())?
        .ok_or("the device is not running")?;
    let Some(vnc) = runtime.vnc else {
        let emulator = state.emulator_arc()?;
        let device = DeviceId(id.clone());
        let (w, h) = emulator
            .screen_size(&device)
            .map_err(|e| e.to_string())?
            .ok_or("this device has no native display")?;
        if w == 0 || h == 0 || w > limits::DISPLAY_MAX || h > limits::DISPLAY_MAX {
            return Err("Invalid guest display dimensions".into());
        }
        let subscription = emulator
            .subscribe_frames(&device)
            .map_err(|e| e.to_string())?
            .ok_or("the display is not running")?;
        let screen = display::Screen::native(emulator, device, subscription, move |bytes| {
            on_event.send(InvokeResponseBody::Raw(bytes)).is_ok()
        })?;
        state.displays.insert(&id, screen);
        return Ok(DisplayInfo {
            width: w as u16,
            height: h as u16,
            name: "macOS".into(),
        });
    };
    let session = DisplaySession::start(&vnc, Duration::from_secs(10), move |event| {
        let _ = on_event.send(InvokeResponseBody::Raw(display::encode(&event)));
    })
    .map_err(|e| e.to_string())?;
    let (width, height) = session.size();
    let info = DisplayInfo {
        width,
        height,
        name: session.name().to_string(),
    };
    state
        .displays
        .insert(&id, display::Screen::Rfb(Box::new(session)));
    Ok(info)
}

#[tauri::command]
async fn display_close(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    state.displays.close(&id);
    Ok(())
}

#[tauri::command]
async fn display_key(
    state: tauri::State<'_, AppState>,
    id: String,
    keysym: u32,
    down: bool,
) -> Result<(), String> {
    state.displays.get(&id)?.key(keysym, down)
}

#[tauri::command]
async fn display_pointer(
    state: tauri::State<'_, AppState>,
    id: String,
    x: u16,
    y: u16,
    buttons: u8,
) -> Result<(), String> {
    state.displays.get(&id)?.pointer(x, y, buttons)
}

#[tauri::command]
async fn display_cut_text(
    state: tauri::State<'_, AppState>,
    id: String,
    text: String,
) -> Result<(), String> {
    state.displays.get(&id)?.cut_text(&text)
}

/// Saves a PNG the webview drew from the canvas (the request body, raw) and returns where it went: the user's
/// Pictures folder when there is one, else the data directory.
#[tauri::command]
async fn save_screenshot(
    state: tauri::State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<String, String> {
    let tauri::ipc::InvokeBody::Raw(png) = request.body() else {
        return Err("expected the PNG bytes as the request body".into());
    };
    if !png.starts_with(b"\x89PNG") {
        return Err("that is not a PNG".into());
    }
    let device = request
        .headers()
        .get("x-device-name")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("macOS");
    let dir = directories::UserDirs::new()
        .and_then(|d| d.picture_dir().map(|p| p.join("macOS Emulator")))
        .unwrap_or(state.data_dir()?.join("screenshots"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let safe: String = device
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    let path = dir.join(format!("{safe}-{stamp}.png"));
    std::fs::write(&path, png).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

#[derive(Debug, Serialize)]
struct SharedFolderStatus {
    path: Option<String>,
    // The helper can confirm the configuration, not whether Finder mounted it.
    applied: bool,
    note: &'static str,
}

/// The webview selects an action, never a host path. The native picker and
/// confirmation identify the target VM and the exact permission being granted.
#[tauri::command]
async fn set_shared_folder(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    choose: bool,
    writable: Option<bool>,
) -> Result<SharedFolderStatus, String> {
    use macos_emulator_core::{BackendKind, DeviceState};
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

    let emu = state.emulator()?;
    let id = DeviceId(id);
    let device = emu.get(&id).map_err(|e| e.to_string())?;
    if device.backend != BackendKind::Vz || emu.backend_kind() != BackendKind::Vz {
        return Err("Folder sharing requires an Apple silicon Mac.".into());
    }
    if !choose {
        emu.set_shared_folder(&id, None)
            .map_err(|e| e.to_string())?;
        return Ok(SharedFolderStatus {
            path: None,
            applied: false,
            note: "Folder sharing is off.",
        });
    }
    if device.state != DeviceState::Stopped {
        return Err("Stop the device before choosing a folder.".into());
    }
    let cancelled = || {
        emu.shared_folder(&id)
            .map(|current| SharedFolderStatus {
                path: current.map(|f| f.path.display().to_string()),
                applied: false,
                note: "The folder selection is unchanged.",
            })
            .map_err(|e| e.to_string())
    };
    let writable = writable.unwrap_or(false);
    let title = if writable {
        "Choose a folder to share with write access"
    } else {
        "Choose a read-only folder"
    };
    let Some(picked) = app.dialog().file().set_title(title).blocking_pick_folder() else {
        return cancelled();
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    let selection = emu
        .prepare_shared_folder(&path, writable)
        .map_err(|e| e.to_string())?;
    let permission = if writable {
        "The guest can read, edit and delete files in this folder."
    } else {
        "The guest can read files in this folder."
    };
    let message = format!(
        "{permission}\n\nDevice: {}\nFolder: {}\n\nSharing begins on the next start and continues until you clear the selection.",
        device.spec.name, selection.path.display()
    );
    if !app
        .dialog()
        .message(message)
        .title("Share a host folder?")
        .buttons(MessageDialogButtons::OkCancel)
        .blocking_show()
    {
        return cancelled();
    }
    // Both the device state and the directory identity may have changed
    // while the person was reviewing the confirmation dialog.
    let grant = emu
        .set_shared_folder(&id, Some(selection))
        .map_err(|e| e.to_string())?;
    Ok(SharedFolderStatus {
        path: grant.map(|f| f.path.display().to_string()),
        applied: false,
        note: "Start the device and check /Volumes/My Shared Files/Shared in Finder.",
    })
}

/// Project native grants for display only. WindowSettings cannot deserialize
/// them. Settings edits and choices from older placeholder builds grant nothing.
#[derive(Serialize)]
struct SettingsView {
    #[serde(flatten)]
    settings: WindowSettings,
    shared_folders: std::collections::BTreeMap<String, String>,
    writable_shares: Vec<String>,
}

fn settings_view(state: &AppState, settings: WindowSettings) -> SettingsView {
    let mut view = SettingsView {
        settings,
        shared_folders: Default::default(),
        writable_shares: Vec::new(),
    };
    if let Ok(emu) = state.emulator() {
        for device in emu.list().unwrap_or_default() {
            let path = match emu.shared_folder(&device.id) {
                Ok(None) => continue,
                Ok(Some(grant)) => {
                    if grant.writable {
                        view.writable_shares.push(device.id.0.clone());
                    }
                    grant.path.display().to_string()
                }
                Err(_) => "Unavailable folder — clear this selection".into(),
            };
            view.shared_folders.insert(device.id.0, path);
        }
    }
    view
}

#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<SettingsView, String> {
    let settings = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    Ok(settings_view(&state, settings))
}

#[tauri::command]
async fn set_settings(
    state: tauri::State<'_, AppState>,
    settings: WindowSettings,
) -> Result<SettingsView, String> {
    settings.validate()?;
    settings::save(&state.data_dir()?, &settings)?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings.clone();
    Ok(settings_view(&state, settings))
}

/// Asks GitHub whether a newer release exists. Only a notice comes back; nothing is downloaded or installed. A
/// network failure is not an error for the person: it is `None`, logged to standard error. Does nothing when the
/// person turned the check off.
#[tauri::command]
async fn check_for_update(
    state: tauri::State<'_, AppState>,
) -> Result<Option<update::UpdateNotice>, String> {
    let enabled = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .check_updates;
    if !enabled {
        return Ok(None);
    }
    let found = tauri::async_runtime::spawn_blocking(|| {
        update::check(VERSION, &update::HttpSource::from_env())
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(found.unwrap_or_else(|e| {
        eprintln!("update check: {e}");
        None
    }))
}

/// Opens a release page (only this project's) in the browser.
#[tauri::command]
async fn open_release_page(url: String) -> Result<(), String> {
    update::open_release_page(&url)
}

#[tauri::command]
async fn setup_status(state: tauri::State<'_, AppState>) -> Result<SetupStatus, String> {
    Ok(state.setup.status(state.emulator()?))
}

#[tauri::command]
async fn setup_store_osk(state: tauri::State<'_, AppState>, key: String) -> Result<(), String> {
    state.setup.store_osk(state.emulator()?, &key)
}

#[tauri::command]
async fn setup_clear_osk(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.setup.clear_osk(state.emulator()?)
}

#[tauri::command]
async fn setup_start_install(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    let emulator = state.emulator_arc()?;
    let setup = state.setup.clone();
    tauri::async_runtime::spawn_blocking(move || setup.start_install(&emulator, &id))
        .await
        .map_err(|e| e.to_string())?
}

/// The person says macOS reached its first desktop: finish setup now, without the guest agent.
#[tauri::command]
async fn setup_complete(state: tauri::State<'_, AppState>, id: String) -> Result<(), String> {
    let emulator = state.emulator_arc()?;
    let setup = state.setup.clone();
    state.displays.close(&id);
    tauri::async_runtime::spawn_blocking(move || setup.complete(&emulator, &id))
        .await
        .map_err(|e| e.to_string())?
}

/// Opens the emulator over the per-user data directory, after applying the saved acceleration choice (the QEMU
/// backend reads it from the environment when it is built).
fn open_emulator(setup: &Setup) -> (Result<std::sync::Arc<Emulator>, String>, WindowSettings) {
    let store = match DeviceStore::open_default() {
        Ok(s) => s,
        Err(e) => return (Err(e.to_string()), WindowSettings::default()),
    };
    let settings = settings::load(store.root());
    if let Some(accel) = settings.accel_env() {
        std::env::set_var(macos_emulator_core::backend::qemu::config::ACCEL_ENV, accel);
    }
    // The QEMU backend reports its downloads (OpenCore, macOS) to the wizard's progress bar.
    let emulator = match macos_emulator_core::BackendKind::for_host() {
        macos_emulator_core::BackendKind::Qemu => {
            let mut config = macos_emulator_core::backend::qemu::config::QemuConfig::from_env();
            config.provision.progress = Some(setup.sink());
            Emulator::new(
                store,
                Box::new(macos_emulator_core::backend::qemu::QemuBackend::with_config(config)),
            )
        }
        macos_emulator_core::BackendKind::Vz => Emulator::new(
            store,
            Box::new(macos_emulator_core::backend::vz::VzBackend::new().with_desktop_shares()),
        ),
    };
    (Ok(std::sync::Arc::new(emulator)), settings)
}

/// Starts the window.
pub fn run() {
    // An installed copy carries its own QEMU and guest agent package (MAC-E6): used unless MACOS_EMULATOR_QEMU_DIR / MACOS_EMULATOR_AGENT_PKG say otherwise.
    macos_emulator_core::bundled::use_bundled_resources();
    let setup = Setup::default();
    let (emulator, settings) = open_emulator(&setup);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            emulator,
            displays: Displays::default(),
            settings: std::sync::Mutex::new(settings),
            setup,
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            list_devices,
            create_device,
            update_device,
            duplicate_device,
            delete_device,
            device_action,
            list_snapshots,
            save_snapshot,
            restore_snapshot,
            delete_snapshot,
            runtime_info,
            display_open,
            display_close,
            display_key,
            display_pointer,
            display_cut_text,
            save_screenshot,
            set_shared_folder,
            get_settings,
            set_settings,
            check_for_update,
            open_release_page,
            setup_status,
            setup_store_osk,
            setup_clear_osk,
            setup_start_install,
            setup_complete,
        ])
        .run(tauri::generate_context!())
        .expect("the macOS Emulator window failed to start");
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use macos_emulator_core::BackendKind;

    #[test]
    fn device_response_contains_only_desktop_fields() {
        for backend in [BackendKind::Vz, BackendKind::Qemu] {
            let device = Device::new(DeviceSpec::new("test", backend), backend);
            let expected = serde_json::json!({
                "id": device.id,
                "spec": device.spec,
                "state": device.state,
                "backend": device.backend,
                "created_at": device.created_at,
                "setup": device.setup,
            });
            let view = serde_json::to_value(DeviceView::from(device)).unwrap();
            assert!(view.get("guest_token").is_none());
            assert!(view == expected);
        }
    }
}
