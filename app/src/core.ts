// The window's view of the Rust core, through the Tauri commands in src-tauri/src/lib.rs. The types mirror the
// core's JSON (core/src/device.rs, spec.rs, state.rs).
import { invoke, isTauri } from "@tauri-apps/api/core";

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

export interface DeviceSpec {
  name: string;
  model: string;
  image: { kind: "recovery"; version: string } | { kind: "disk"; path: string };
  cpus: number;
  memory_mib: number;
  disk_gib: number;
  display: { width: number; height: number; hidpi: boolean };
}

export interface Device {
  id: string;
  spec: DeviceSpec;
  state: DeviceState;
  backend: BackendKind;
  created_at: number;
}

export interface AppInfo {
  version: string;
  backend: BackendKind;
  data_dir: string;
}

export type DeviceAction = "start" | "stop" | "reset" | "snapshot";

/** Whether the page runs inside the Tauri window (not in a plain browser on `bun run dev`). */
export const inTauri = isTauri();

export function appInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("app_info");
}

export function listDevices(): Promise<Device[]> {
  return invoke<Device[]>("list_devices");
}

export function deviceAction(id: string, action: DeviceAction): Promise<void> {
  return invoke<void>("device_action", { id, action });
}
