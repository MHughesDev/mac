// The window's view of the Rust core, through the Tauri commands in src-tauri/src/lib.rs. The types mirror the
// core's JSON (core/src/device.rs, spec.rs, state.rs, backend/mod.rs). In a plain browser (`bun run dev`, the
// Playwright tests) `fake/install.ts` answers the same commands from memory, so everything here runs unchanged.
import { Channel, invoke } from "@tauri-apps/api/core";

export type DeviceState =
  | "creating"
  | "stopped"
  | "starting"
  | "running"
  | "stopping"
  | "resetting"
  | "quarantined"
  | "error"
  | "deleting";

export type BackendKind = "qemu" | "vz";

export type ImageRef = { kind: "recovery"; version: string } | { kind: "disk"; path: string };

export interface DisplaySpec {
  width: number;
  height: number;
  hidpi: boolean;
}

export interface DeviceSpec {
  name: string;
  model: string;
  image: ImageRef;
  cpus: number;
  memory_mib: number;
  disk_gib: number;
  display: DisplaySpec;
}

export interface Device {
  id: string;
  spec: DeviceSpec;
  state: DeviceState;
  backend: BackendKind;
  setup: SetupState;
  created_at: number;
}

/** The core's `spec::limits`, so the forms enforce the same numbers. */
export interface Limits {
  name_max_chars: number;
  cpus_min: number;
  cpus_max: number;
  memory_mib_min: number;
  memory_mib_max: number;
  disk_gib_min: number;
  disk_gib_max: number;
  display_min: number;
  display_max: number;
}

/** A macOS release the backend installs (`core/src/backend/mod.rs`, `macos_versions`). */
export interface MacosRelease {
  version: string;
  name: string;
}

/** A Mac model the backend can present (`models`). */
export interface MacModel {
  id: string;
  name: string;
}

export interface AppInfo {
  version: string;
  backend: BackendKind;
  data_dir: string;
  host_os: "windows" | "linux" | "macos" | string;
  host_cpus: number;
  max_macos_major: number | null;
  /** The macOS releases this backend installs, newest first: the version pickers list exactly these. */
  macos_versions: MacosRelease[];
  /** The Mac models this backend offers, the default first. One entry means there is nothing to choose. */
  models: MacModel[];
  unavailable_reason: string | null;
  default_spec: DeviceSpec;
  limits: Limits;
}

export interface RuntimeView {
  accelerator: string;
  slow: boolean;
  accelerator_reason: string;
  applied: { cpus: number; memory_mib: number; disk_gib: number };
  notes: string[];
  started_at: number;
  pid: number | null;
  screen: boolean;
}

export interface SnapshotInfo {
  name: string;
  created_at: number;
  includes_memory: boolean;
}

export type HostModifier = "ctrl" | "alt" | "meta";

export interface WindowSettings {
  cmd_key: HostModifier;
  option_key: HostModifier;
  release_chord: "ctrl+alt" | "ctrl+shift+alt";
  accelerator: "auto" | "kvm" | "whpx" | "hvf" | "tcg";
  clipboard_sync: boolean;
  /** Ask GitHub once at startup whether a newer release exists (a notice only; nothing is installed). */
  check_updates: boolean;
  setup_dismissed: boolean;
  shared_folders: Record<string, string>;
  writable_shares: string[];
}

export interface SharedFolderStatus {
  path: string | null;
  applied: boolean;
  note: string;
}

export type SetupState = "required" | "in_progress" | "done";

export interface SetupStatus {
  state: SetupState;
  osk_stored: boolean;
  install: {
    phase: "idle" | "downloading" | "installing" | "done" | "failed";
    percent: number | null;
    message: string;
  };
  /** Always null now that setup is real; kept so the shape does not change. */
  stub: string | null;
}

export interface DisplayInfo {
  width: number;
  height: number;
  name: string;
}

export type DeviceAction = "start" | "stop" | "reset" | "snapshot";

export const appInfo = () => invoke<AppInfo>("app_info");
export const listDevices = () => invoke<Device[]>("list_devices");
export const createDevice = (spec: DeviceSpec) => invoke<Device>("create_device", { spec });
export const updateDevice = (id: string, spec: DeviceSpec) =>
  invoke<Device>("update_device", { id, spec });
/** A copy of a stopped device with its own full copy of the disk; `onProgress` gets the fraction done (0 to 1). */
export function duplicateDevice(id: string, name: string, onProgress: (fraction: number) => void) {
  const channel = new Channel<{ fraction: number }>((m) => onProgress(m.fraction));
  return invoke<Device>("duplicate_device", { id, name, onProgress: channel });
}
export const deleteDevice = (id: string) => invoke<void>("delete_device", { id });
export const deviceAction = (id: string, action: DeviceAction) =>
  invoke<void>("device_action", { id, action });
export const listSnapshots = (id: string) => invoke<SnapshotInfo[]>("list_snapshots", { id });
export const saveSnapshot = (id: string, name: string) =>
  invoke<void>("save_snapshot", { id, name });
export const restoreSnapshot = (id: string, name: string) =>
  invoke<void>("restore_snapshot", { id, name });
export const deleteSnapshot = (id: string, name: string) =>
  invoke<void>("delete_snapshot", { id, name });
export const runtimeInfo = (id: string) => invoke<RuntimeView | null>("runtime_info", { id });

/** Opens the device's screen; `onMessage` gets the binary messages decoded by `display/protocol.ts`. */
export function displayOpen(id: string, onMessage: (data: ArrayBuffer) => void) {
  const channel = new Channel<ArrayBuffer>(onMessage);
  return invoke<DisplayInfo>("display_open", { id, onEvent: channel });
}
export const displayClose = (id: string) => invoke<void>("display_close", { id });
export const displayKey = (id: string, keysym: number, down: boolean) =>
  invoke<void>("display_key", { id, keysym, down });
export const displayPointer = (id: string, x: number, y: number, buttons: number) =>
  invoke<void>("display_pointer", { id, x, y, buttons });
export const displayCutText = (id: string, text: string) =>
  invoke<void>("display_cut_text", { id, text });

/** Saves a PNG and returns where it went. The bytes travel as the raw request body. */
export const saveScreenshot = (deviceName: string, png: Uint8Array) =>
  invoke<string>("save_screenshot", png, {
    headers: { "x-device-name": deviceName.replace(/[^A-Za-z0-9]+/g, "-") },
  });

export const setSharedFolder = (id: string, choose: boolean, writable = false) =>
  invoke<SharedFolderStatus>("set_shared_folder", { id, choose, writable });
export const getSettings = () => invoke<WindowSettings>("get_settings");
export const setSettings = (settings: WindowSettings) =>
  invoke<WindowSettings>("set_settings", { settings });

// MAC-E3's part: the OSK key and the install flow (placeholders in the Rust side until it lands).
/** A release newer than the running app. The window only shows it; installing is the person's choice. */
export interface UpdateNotice {
  current: string;
  latest: string;
  /** The release page on GitHub. */
  url: string;
  name: string | null;
}

/** Null when up to date, offline, or the check is switched off. */
export const checkForUpdate = () => invoke<UpdateNotice | null>("check_for_update");
export const openReleasePage = (url: string) => invoke<void>("open_release_page", { url });
export const setupStatus = () => invoke<SetupStatus>("setup_status");
export const setupStoreOsk = (key: string) => invoke<void>("setup_store_osk", { key });
export const setupClearOsk = () => invoke<void>("setup_clear_osk");
/** The person says macOS reached its first desktop: finish setup now. */
export const setupComplete = (id: string) => invoke<void>("setup_complete", { id });
export const setupStartInstall = (id: string) => invoke<void>("setup_start_install", { id });

/** Tauri rejects with the command's error string; anything else is an Error. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}
