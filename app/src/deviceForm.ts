// The device manager's form: the editable view of a DeviceSpec, and the checks that mirror the core's limits (the
// core checks again; these just say what is wrong before the round trip).

import type { DeviceSpec, Limits } from "./core";

export interface MacosVersion {
  version: string;
  name: string;
}

/** The macOS releases the install flow offers. The core has no list yet, only the ceiling (`max_macos_major`). */
export const MACOS_VERSIONS: MacosVersion[] = [
  { version: "26", name: "Tahoe" },
  { version: "15", name: "Sequoia" },
  { version: "14", name: "Sonoma" },
  { version: "13", name: "Ventura" },
  { version: "12", name: "Monterey" },
];

export function versionsUpTo(max: number | null): MacosVersion[] {
  return MACOS_VERSIONS.filter((v) => max === null || Number.parseInt(v.version, 10) <= max);
}

export function versionLabel(version: string): string {
  const v = MACOS_VERSIONS.find((x) => x.version === version);
  return v ? `macOS ${v.version} ${v.name}` : `macOS ${version}`;
}

export const RESOLUTIONS: { label: string; width: number; height: number }[] = [
  { label: "1280 x 800", width: 1280, height: 800 },
  { label: "1440 x 900", width: 1440, height: 900 },
  { label: "1920 x 1080", width: 1920, height: 1080 },
  { label: "2560 x 1440", width: 2560, height: 1440 },
  { label: "3840 x 2160", width: 3840, height: 2160 },
];

export interface DeviceForm {
  name: string;
  imageKind: "recovery" | "disk";
  version: string;
  diskPath: string;
  cpus: number;
  memoryGiB: number;
  diskGiB: number;
  /** `WxH` of a preset, or `custom`. */
  resolution: string;
  width: number;
  height: number;
  hidpi: boolean;
}

const resKey = (w: number, h: number) => `${w}x${h}`;

export function formFromSpec(spec: DeviceSpec): DeviceForm {
  const preset = RESOLUTIONS.find((r) => r.width === spec.display.width && r.height === spec.display.height);
  return {
    name: spec.name,
    imageKind: spec.image.kind,
    version: spec.image.kind === "recovery" ? spec.image.version : "26",
    diskPath: spec.image.kind === "disk" ? spec.image.path : "",
    cpus: spec.cpus,
    memoryGiB: spec.memory_mib / 1024,
    diskGiB: spec.disk_gib,
    resolution: preset ? resKey(preset.width, preset.height) : "custom",
    width: spec.display.width,
    height: spec.display.height,
    hidpi: spec.display.hidpi,
  };
}

export function specFromForm(f: DeviceForm, base: DeviceSpec): DeviceSpec {
  return {
    ...base,
    name: f.name.trim(),
    image: f.imageKind === "recovery" ? { kind: "recovery", version: f.version } : { kind: "disk", path: f.diskPath.trim() },
    cpus: f.cpus,
    memory_mib: Math.round(f.memoryGiB * 1024),
    disk_gib: f.diskGiB,
    display: { width: f.width, height: f.height, hidpi: f.hidpi },
  };
}

export function setResolution(f: DeviceForm, key: string): DeviceForm {
  if (key === "custom") return { ...f, resolution: "custom" };
  const r = RESOLUTIONS.find((x) => resKey(x.width, x.height) === key);
  return r ? { ...f, resolution: key, width: r.width, height: r.height } : f;
}

export const resolutionKey = resKey;

export type FormErrors = Partial<Record<"name" | "diskPath" | "cpus" | "memory" | "disk" | "width" | "height", string>>;

export interface Constraints {
  limits: Limits;
  /** Editing: the disk can grow but never shrink. */
  minDiskGiB?: number;
}

export function validateForm(f: DeviceForm, c: Constraints): FormErrors {
  const l = c.limits;
  const e: FormErrors = {};
  const name = f.name.trim();
  if (name === "") e.name = "Give the device a name.";
  else if ([...name].length > l.name_max_chars) e.name = `Use at most ${l.name_max_chars} characters.`;
  if (f.imageKind === "disk" && f.diskPath.trim() === "") e.diskPath = "Choose the disk image to boot.";
  if (!Number.isInteger(f.cpus) || f.cpus < l.cpus_min || f.cpus > l.cpus_max)
    e.cpus = `Use ${l.cpus_min} to ${l.cpus_max} CPUs.`;
  const mib = Math.round(f.memoryGiB * 1024);
  if (!(f.memoryGiB > 0) || mib < l.memory_mib_min || mib > l.memory_mib_max)
    e.memory = `Use ${l.memory_mib_min / 1024} to ${l.memory_mib_max / 1024} GiB. macOS does not install with less than ${l.memory_mib_min / 1024} GiB.`;
  const minDisk = Math.max(l.disk_gib_min, c.minDiskGiB ?? 0);
  if (!Number.isInteger(f.diskGiB) || f.diskGiB < minDisk || f.diskGiB > l.disk_gib_max)
    e.disk =
      c.minDiskGiB && c.minDiskGiB > l.disk_gib_min
        ? `The disk can grow but not shrink: use ${minDisk} to ${l.disk_gib_max} GiB.`
        : `Use ${l.disk_gib_min} to ${l.disk_gib_max} GiB.`;
  for (const [key, v] of [
    ["width", f.width],
    ["height", f.height],
  ] as const) {
    if (!Number.isInteger(v) || v < l.display_min || v > l.display_max)
      e[key] = `Use ${l.display_min} to ${l.display_max} pixels.`;
  }
  return e;
}

/** A name for a copy: `Mac copy`, then `Mac copy 2`, avoiding names already taken. */
export function copyName(name: string, taken: string[], max: number): string {
  const base = [...`${name} copy`].slice(0, max - 3).join("");
  if (!taken.includes(base)) return base;
  for (let n = 2; ; n++) {
    const candidate = `${base} ${n}`;
    if (!taken.includes(candidate)) return candidate;
  }
}

export function formatMemory(mib: number): string {
  return mib % 1024 === 0 ? `${mib / 1024} GiB` : `${(mib / 1024).toFixed(1)} GiB`;
}
