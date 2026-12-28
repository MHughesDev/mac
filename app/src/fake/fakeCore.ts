// A fake core for running the window in a plain browser (`bun run dev`, the Playwright tests): the same Tauri
// commands as src-tauri/src/lib.rs, answered from memory by `mockIPC`, with a made-up macOS desktop on the screen.
//
// It follows the real core's rules (limits, "stop before editing", "the disk never shrinks", one image per device)
// so the forms' error paths are exercised too. `window.__fakeCore` exposes what the tests need: the input the
// guest received, the guest clipboard, and hooks to change the install progress or make the guest copy text.

import { mockIPC } from "@tauri-apps/api/mocks";
import type {
  AppInfo,
  Device,
  DeviceSpec,
  Limits,
  RuntimeView,
  SetupStatus,
  SnapshotInfo,
  WindowSettings,
} from "../core";
import { encodeFrame, encodeSize, encodeText, KIND_CLIPBOARD, KIND_CLOSED, KIND_JPEG } from "../display/protocol";
import { arrowCursor, drawDesktop, type GuestScreenState } from "./desktop";

const LIMITS: Limits = {
  name_max_chars: 64,
  cpus_min: 1,
  cpus_max: 64,
  memory_mib_min: 2048,
  memory_mib_max: 512 * 1024,
  disk_gib_min: 32,
  disk_gib_max: 4096,
  display_min: 640,
  display_max: 8192,
};

const ALL_VERSIONS = [
  { version: "26", name: "Tahoe" },
  { version: "15", name: "Sequoia" },
  { version: "14", name: "Sonoma" },
  { version: "13", name: "Ventura" },
  { version: "12", name: "Monterey" },
];
const MODELS = [
  { id: "iMacPro1,1", name: "iMac Pro (2017)" },
  { id: "MacPro7,1", name: "Mac Pro (2019)" },
  { id: "iMac20,1", name: "iMac 27-inch (2020)" },
  { id: "MacBookPro16,1", name: "MacBook Pro 16-inch (2019)" },
];

export type Scenario = "ready" | "first-run" | "first-run-vz" | "slow" | "one-model";

export interface FakeCoreOptions {
  scenario: Scenario;
  hostOs: string;
  /** Pretend a newer release exists (`?update=1`). */
  update?: boolean;
}

export interface FakeCoreHandle {
  /** Every input event the guest received, as short strings: `key 65515 down`, `pointer 10,20 b=1`. */
  inputLog: string[];
  /** The release pages the window asked the browser to open. */
  openedUrls: string[];
  guestClipboard: string;
  /** Whether the install steps advance on their own. Tests turn it off and call `setInstall`. */
  autoInstall: boolean;
  setInstall(phase: SetupStatus["install"]["phase"], percent: number | null, message?: string): void;
  /** The guest copies text: the window should put it on the host clipboard. */
  guestCopy(text: string): void;
  /** Closes the open screen as if the VM had stopped. */
  dropScreen(): void;
  nativeFrame(jpeg: Uint8Array): void;
  /** While true, a duplicate stops at 40% until `releaseDuplicate` is called (so a test can see the progress). */
  holdDuplicate: boolean;
  releaseDuplicate(): void;
  /** Delay or fail a captured snapshot list to exercise out-of-order replies. */
  beforeSnapshotReply?: (id: string) => Promise<void>;
  devices(): Device[];
}

declare global {
  interface Window {
    __fakeCore?: FakeCoreHandle;
  }
}

interface ChannelLike {
  onmessage: (data: ArrayBuffer) => void;
}

const HOST_CPUS = 8;

function validate(spec: DeviceSpec): void {
  const l = LIMITS;
  if (spec.name.trim() === "") throw "invalid device spec: the name is empty";
  if ([...spec.name.trim()].length > l.name_max_chars)
    throw `invalid device spec: the name is longer than ${l.name_max_chars} characters`;
  if (spec.image.kind === "recovery" && spec.image.version.trim() === "")
    throw "invalid device spec: the macOS version is empty";
  if (spec.image.kind === "disk" && spec.image.path.trim() === "")
    throw "invalid device spec: the disk image path is empty";
  if (spec.cpus < l.cpus_min || spec.cpus > l.cpus_max)
    throw `invalid device spec: cpus must be ${l.cpus_min} to ${l.cpus_max}`;
  if (spec.memory_mib < l.memory_mib_min || spec.memory_mib > l.memory_mib_max)
    throw `invalid device spec: memory_mib must be ${l.memory_mib_min} to ${l.memory_mib_max}`;
  if (spec.disk_gib < l.disk_gib_min || spec.disk_gib > l.disk_gib_max)
    throw `invalid device spec: disk_gib must be ${l.disk_gib_min} to ${l.disk_gib_max}`;
  const d = spec.display;
  if ([d.width, d.height].some((n) => n < l.display_min || n > l.display_max))
    throw `invalid device spec: the display must be ${l.display_min} to ${l.display_max} pixels each way`;
  if (spec.image.kind === "recovery" && Number.parseInt(spec.image.version, 10) > 26)
    throw `invalid device spec: the qemu backend runs macOS up to 26, not ${spec.image.version}`;
}

function newSpec(name: string, version = "26"): DeviceSpec {
  return {
    name,
    model: "iMacPro1,1",
    image: { kind: "recovery", version },
    cpus: 4,
    memory_mib: 8192,
    disk_gib: 80,
    display: { width: 1280, height: 800, hidpi: false },
  };
}

export function installFakeCore(opts: FakeCoreOptions): FakeCoreHandle {
  let nextId = 1;
  const id = () => `00000000-0000-4000-8000-${String(nextId++).padStart(12, "0")}`;
  const devices: Device[] = [];
  const runtimes = new Map<string, RuntimeView>();
  const snapshots = new Map<string, SnapshotInfo[]>();
  const now = () => Math.floor(Date.now() / 1000);
  const slow = opts.scenario === "slow";
  const vz = opts.scenario === "first-run-vz";
  const fresh = opts.scenario === "first-run" || vz;
  const backend = vz ? "vz" : "qemu";

  const add = (spec: DeviceSpec, state: Device["state"]): Device => {
    const d: Device = { id: id(), spec, state, backend, setup: "done", created_at: now() - 86400 };
    devices.push(d);
    return d;
  };
  const runtimeFor = (d: Device): RuntimeView => ({
    accelerator: vz ? "vz" : slow ? "tcg" : "kvm",
    slow,
    accelerator_reason: vz ? "Apple Virtualization framework" : slow
      ? "No hypervisor is usable on this host, so QEMU emulates the CPU (TCG): macOS runs very slowly."
      : "KVM is available and /dev/kvm is writable.",
    applied: { cpus: d.spec.cpus, memory_mib: d.spec.memory_mib, disk_gib: d.spec.disk_gib },
    notes: slow
      ? ["CPUs were clamped to 4 for TCG."]
      : [
          "KVM needs kvm.ignore_msrs=1 for macOS guests: run `echo 1 | sudo tee /sys/module/kvm/parameters/ignore_msrs`.",
        ],
    started_at: now(),
    pid: 4242,
    screen: true,
  });

  if (!fresh) {
    const a = add(newSpec("Sequoia dev", "15"), "running");
    a.spec.cpus = 6;
    a.spec.memory_mib = 16384;
    a.spec.disk_gib = 120;
    runtimes.set(a.id, runtimeFor(a));
    add(newSpec("Sonoma test", "14"), "stopped");
    add(newSpec("Tahoe clean", "26"), "stopped");
    snapshots.set(a.id, [{ name: "clean", created_at: now() - 3600, includes_memory: true }]);
  }

  let settings: WindowSettings = {
    cmd_key: "meta",
    option_key: "alt",
    release_chord: "ctrl+alt",
    accelerator: "auto",
    clipboard_sync: true,
    check_updates: true,
    setup_dismissed: !fresh,
    shared_folders: {},
    writable_shares: [],
  };

  let osk = !fresh || vz;
  let install: SetupStatus["install"] = { phase: "idle", percent: null, message: "Nothing is installing." };
  let releasePreparation: (() => void) | undefined;

  const setupStatus = (): SetupStatus => ({
    state:
      install.phase === "downloading" || install.phase === "installing"
        ? "in_progress"
        : osk
          ? "done"
          : "required",
    osk_stored: osk,
    install,
    stub: null,
  });

  // The screen: one open display at a time is enough for the window.
  let channel: ChannelLike | null = null;
  let screenFor: string | null = null;
  const screen: GuestScreenState = {
    width: 1280,
    height: 800,
    text: "",
    held: [],
    pointer: { x: 640, y: 400, buttons: 0 },
    clipboard: "",
    deviceName: "",
    clock: "9:41",
  };
  const canvas = document.createElement("canvas");
  let tick: ReturnType<typeof setInterval> | undefined;

  const send = (bytes: Uint8Array) => {
    const copy = bytes.slice().buffer;
    channel?.onmessage(copy);
  };
  const paint = (full: boolean) => {
    if (!channel) return;
    canvas.width = screen.width;
    canvas.height = screen.height;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    drawDesktop(ctx, screen);
    const rect = full ? { x: 0, y: 0, w: screen.width, h: screen.height } : { x: 0, y: 0, w: screen.width, h: 28 };
    const data = ctx.getImageData(rect.x, rect.y, rect.w, rect.h).data;
    send(encodeFrame(rect.x, rect.y, rect.w, rect.h, data));
  };
  const closeScreen = (reason: string) => {
    if (tick) clearInterval(tick);
    tick = undefined;
    if (channel) send(encodeText(KIND_CLOSED, reason));
    channel = null;
    screenFor = null;
  };

  const handle: FakeCoreHandle = {
    inputLog: [],
    openedUrls: [],
    guestClipboard: "",
    autoInstall: true,
    setInstall(phase, percent, message) {
      install = { phase, percent, message: message ?? phase };
      if (phase === "idle" || phase === "failed") releasePreparation?.();
    },
    guestCopy(text) {
      screen.clipboard = text;
      handle.guestClipboard = text;
      send(encodeText(KIND_CLIPBOARD, text));
      paint(true);
    },
    dropScreen: () => closeScreen("the connection closed"),
    nativeFrame(jpeg) {
      if (tick) clearInterval(tick);
      tick = undefined;
      const packet = new Uint8Array(jpeg.length + 1);
      packet[0] = KIND_JPEG;
      packet.set(jpeg, 1);
      send(packet);
    },
    holdDuplicate: false,
    releaseDuplicate() {
      handle.holdDuplicate = false;
      releaseHeld?.();
    },
    devices: () => devices,
  };
  let releaseHeld: (() => void) | undefined;
  window.__fakeCore = handle;

  const find = (idv: string): Device => {
    const d = devices.find((x) => x.id === idv);
    if (!d) throw `no device ${idv}`;
    return d;
  };

  const appInfo = (): AppInfo => ({
    version: "0.1.0",
    backend,
    data_dir: opts.hostOs === "windows" ? "C:\\Users\\you\\AppData\\Roaming\\macos-emulator" : "/home/you/.local/share/macos-emulator",
    host_os: opts.hostOs,
    host_cpus: HOST_CPUS,
    max_macos_major: vz ? null : 26,
    // `one-model` is a backend with a short version list and a single Mac model, as the vz backend can be.
    macos_versions: vz ? [{ version: "latest", name: "(download from Apple)" }, { version: "15.2", name: "(local IPSW)" }] : ALL_VERSIONS.slice(0, opts.scenario === "one-model" ? 3 : 5),
    models: vz ? [{ id: "VirtualMac2,1", name: "Virtual Mac" }] : opts.scenario === "one-model" ? MODELS.slice(0, 1) : MODELS,
    unavailable_reason: null,
    default_spec: { ...newSpec("macOS", vz ? "latest" : "26"), model: vz ? "VirtualMac2,1" : MODELS[0].id, display: { width: 1920, height: 1080, hidpi: false } },
    limits: LIMITS,
  });

  mockIPC(
    async (cmd, args) => {
      const a = (args ?? {}) as Record<string, unknown>;
      await Promise.resolve();
      switch (cmd) {
        case "app_info":
          return appInfo();
        case "list_devices":
          return structuredClone(devices);
        case "create_device": {
          const spec = a.spec as DeviceSpec;
          validate(spec);
          if (fresh && spec.image.kind === "recovery") {
            handle.setInstall("downloading", 0, "Downloading macOS from Apple");
            if (!handle.autoInstall) {
              await new Promise<void>((resolve) => (releasePreparation = resolve));
              releasePreparation = undefined;
              const result = setupStatus().install;
              if (result.phase === "failed") throw result.message;
            }
            handle.setInstall("idle", null, "Ready to start the device.");
          }
          const created = add(spec, "stopped");
          if (spec.image.kind === "recovery") created.setup = "required";
          return structuredClone(created);
        }
        case "update_device": {
          const d = find(a.id as string);
          const spec = a.spec as DeviceSpec;
          validate(spec);
          if (!["stopped", "error", "quarantined"].includes(d.state))
            throw `invalid device spec: stop the device before editing it; it is ${d.state}`;
          if (JSON.stringify(spec.image) !== JSON.stringify(d.spec.image))
            throw "invalid device spec: the macOS image cannot change once the device is made";
          if (spec.disk_gib < d.spec.disk_gib)
            throw `invalid device spec: the disk can grow but not shrink (it is ${d.spec.disk_gib} GiB)`;
          d.spec = spec;
          return structuredClone(d);
        }
        case "duplicate_device": {
          const src = find(a.id as string);
          if (!["stopped", "error", "quarantined"].includes(src.state))
            throw `invalid device spec: stop the device before duplicating it; it is ${src.state}`;
          const spec = structuredClone(src.spec);
          spec.name = a.name as string;
          validate(spec);
          // The real core reports the disk copy's progress over a channel while it works.
          const report = (fraction: number) => (a.onProgress as unknown as { onmessage: (m: { fraction: number }) => void }).onmessage({ fraction });
          const tick = () => new Promise((r) => setTimeout(r, 15));
          for (const f of [0, 0.2, 0.4]) {
            report(f);
            await tick();
          }
          if (handle.holdDuplicate) await new Promise<void>((r) => (releaseHeld = r));
          for (const f of [0.7, 1]) {
            report(f);
            await tick();
          }
          return structuredClone(add(spec, "stopped"));
        }
        case "delete_device": {
          const d = find(a.id as string);
          if (d.state === "running") throw "cannot delete a device that is running";
          delete settings.shared_folders[d.id];
          settings.writable_shares = settings.writable_shares.filter((id) => id !== d.id);
          devices.splice(devices.indexOf(d), 1);
          return null;
        }
        case "device_action": {
          const d = find(a.id as string);
          switch (a.action) {
            case "start":
              if (d.state === "running") throw "cannot start a device that is running";
              d.state = "running";
              if (d.setup === "required") d.setup = "in_progress";
              runtimes.set(d.id, runtimeFor(d));
              return null;
            case "stop":
              if (d.state !== "running") throw `cannot stop a device that is ${d.state}`;
              d.state = "stopped";
              runtimes.delete(d.id);
              if (screenFor === d.id) closeScreen("the VM stopped");
              return null;
            case "reset":
              if (screenFor === d.id) closeScreen("the VM restarted");
              return null;
            case "snapshot":
              snapshots.set(d.id, [
                ...(snapshots.get(d.id) ?? []).filter((s) => s.name !== "snapshot"),
                { name: "snapshot", created_at: now(), includes_memory: d.state === "running" },
              ]);
              return null;
          }
          throw `unknown action ${String(a.action)}`;
        }
        case "list_snapshots": {
          const list = structuredClone(snapshots.get(a.id as string) ?? []);
          await handle.beforeSnapshotReply?.(a.id as string);
          return list;
        }
        case "save_snapshot": {
          const d = find(a.id as string);
          const name = (a.name as string).trim();
          if (!name) throw "invalid device spec: the snapshot name is empty";
          snapshots.set(d.id, [
            ...(snapshots.get(d.id) ?? []).filter((s) => s.name !== name),
            { name, created_at: now(), includes_memory: d.state === "running" },
          ]);
          return null;
        }
        case "restore_snapshot": {
          const list = snapshots.get(a.id as string) ?? [];
          if (!list.some((s) => s.name === a.name)) throw `Snapshot '${String(a.name)}' does not exist`;
          return null;
        }
        case "delete_snapshot":
          snapshots.set(
            a.id as string,
            (snapshots.get(a.id as string) ?? []).filter((s) => s.name !== a.name),
          );
          return null;
        case "runtime_info":
          return structuredClone(runtimes.get(a.id as string) ?? null);
        case "display_open": {
          const d = find(a.id as string);
          if (d.state !== "running") throw "the device is not running";
          channel = a.onEvent as unknown as ChannelLike;
          screenFor = d.id;
          screen.width = d.spec.display.width;
          screen.height = d.spec.display.height;
          screen.deviceName = d.spec.name;
          screen.text = "";
          const info = { width: screen.width, height: screen.height, name: "fake-qemu" };
          // The channel messages come after the command returns, like the real one.
          setTimeout(() => {
            send(encodeSize(screen.width, screen.height));
            send(arrowCursor());
            paint(true);
          }, 0);
          tick = setInterval(() => {
            const t = new Date();
            screen.clock = `${t.getHours()}:${String(t.getMinutes()).padStart(2, "0")}`;
            paint(false);
          }, 1000);
          return info;
        }
        case "display_close":
          if (screenFor === a.id) {
            if (tick) clearInterval(tick);
            tick = undefined;
            channel = null;
            screenFor = null;
          }
          return null;
        case "display_key": {
          if (screenFor !== a.id) throw "the screen is not open";
          const keysym = a.keysym as number;
          const down = a.down as boolean;
          handle.inputLog.push(`key ${keysym} ${down ? "down" : "up"}`);
          screen.held = down ? [...new Set([...screen.held, keysym])] : screen.held.filter((k) => k !== keysym);
          if (down) {
            if (keysym === 0xff08) screen.text = screen.text.slice(0, -1);
            else if (keysym === 0xff0d) screen.text += "\n";
            else if (keysym >= 0x20 && keysym <= 0x10ffff && !(keysym >= 0xff00 && keysym < 0x01000000))
              screen.text += String.fromCodePoint(keysym >= 0x01000000 ? keysym - 0x01000000 : keysym);
          }
          paint(true);
          return null;
        }
        case "display_pointer": {
          if (screenFor !== a.id) throw "the screen is not open";
          screen.pointer = { x: a.x as number, y: a.y as number, buttons: a.buttons as number };
          handle.inputLog.push(`pointer ${a.x},${a.y} b=${a.buttons}`);
          paint(true);
          return null;
        }
        case "display_cut_text":
          if (screenFor !== a.id) throw "the screen is not open";
          screen.clipboard = a.text as string;
          handle.guestClipboard = a.text as string;
          handle.inputLog.push(`cuttext ${a.text}`);
          paint(true);
          return null;
        case "save_screenshot": {
          const png = args as unknown as Uint8Array;
          if (!(png instanceof Uint8Array) || png[0] !== 0x89) throw "that is not a PNG";
          return `/home/you/Pictures/macOS Emulator/screenshot-${now()}.png`;
        }
        case "set_shared_folder": {
          const d = find(a.id as string);
          if (d.backend !== "vz") throw "Unsupported backend";
          if (d.state !== "stopped" && (a.choose || d.state !== "error")) throw "Power off the device first";
          const path = a.choose ? "/Users/you/Shared" : null;
          settings.writable_shares = settings.writable_shares.filter((id) => id !== d.id);
          if (path) {
            settings.shared_folders[d.id] = path;
            if (a.writable) settings.writable_shares.push(d.id);
          } else {
            delete settings.shared_folders[d.id];
          }
          return { path, applied: false, note: path ? "Check the shared folder after startup." : "Folder access removed." };
        }
        case "check_for_update":
          return settings.check_updates && opts.update
            ? { current: "0.1.0", latest: "9.9.9", url: "https://github.com/MHughesDev/mac/releases/tag/v9.9.9", name: "macOS Emulator v9.9.9" }
            : null;
        case "open_release_page":
          handle.openedUrls.push(String(a.url));
          return null;
        case "get_settings":
          return structuredClone(settings);
        case "set_settings": {
          const s = a.settings as WindowSettings;
          if (s.cmd_key === s.option_key) throw "Command and Option cannot be the same host key";
          settings = structuredClone({ ...s, shared_folders: settings.shared_folders, writable_shares: settings.writable_shares });
          return structuredClone(settings);
        }
        case "setup_status":
          return structuredClone(setupStatus());
        case "setup_store_osk": {
          const key = String(a.key).trim();
          if (key.length !== 64) throw `the OSK key is 64 ASCII characters; this one has ${key.length}`;
          osk = true;
          return null;
        }
        case "setup_clear_osk":
          osk = false;
          return null;
        case "setup_start_install": {
          const d = find(a.id as string);
          if (d.setup !== "required" || d.state !== "stopped") throw "device is not awaiting setup";
          d.setup = "in_progress";
          d.state = "running";
          runtimes.set(d.id, runtimeFor(d));
          return null;
        }
        case "setup_complete": {
          const d = find(a.id as string);
          if (d.setup !== "in_progress") throw "setup is not in progress";
          d.state = "stopped";
          d.setup = "done";
          runtimes.delete(d.id);
          if (screenFor === d.id) closeScreen("the VM stopped");
          snapshots.set(d.id, [{ name: "clean", created_at: now(), includes_memory: false }]);
          handle.setInstall("done", 100, "The clean snapshot was saved.");
          return null;
        }
        case "plugin:dialog|open":
          return "/home/you/Shared";
        case "plugin:window|set_fullscreen":
        case "plugin:window|is_fullscreen":
          return false;
        default:
          throw `unknown command ${cmd}`;
      }
    },
    { shouldMockEvents: true },
  );
  return handle;
}
