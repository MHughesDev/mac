import { useEffect, useRef, useState } from "react";
import { listSnapshots, type Device, type SnapshotInfo, type WindowSettings } from "../core";
import { ZOOMS, type Zoom } from "../display/layout";
import { inTauriWindow } from "../fullscreen";
import { Button, cx, inputClass } from "./ui";

type Panel = "snapshots" | "clipboard" | "folder" | null;

export interface ToolbarProps {
  device: Device | null;
  settings: WindowSettings;
  zoom: Zoom;
  fullscreen: boolean;
  busy: boolean;
  sharedFolder: string | null;
  guestClipboard: string | null;
  onPower: () => void;
  onReset: () => void;
  onSaveSnapshot: (name: string) => void;
  onRestoreSnapshot: (name: string) => void;
  onDeleteSnapshot: (name: string) => void;
  onScreenshot: () => void;
  onToggleClipboardSync: (on: boolean) => void;
  onSendClipboard: () => void;
  onCopyFromGuest: () => void;
  onPickFolder: (choose: boolean, writable?: boolean) => void;
  onZoom: (z: Zoom) => void;
  onFitWindow: () => void;
  onFullscreen: () => void;
}

function Icon({ d }: { d: string }) {
  return (
    <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={d} />
    </svg>
  );
}

const ICONS = {
  power: "M12 3v9M6.4 6.6a8 8 0 1 0 11.2 0",
  reset: "M3 12a9 9 0 1 0 3-6.7M3 4v5h5",
  snapshot: "M4 8h3l2-3h6l2 3h3v11H4zM12 17a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7z",
  shot: "M4 4h16v12H4zM8 20h8M12 16v4",
  clip: "M9 4h6v3H9zM7 5H5v16h14V5h-2",
  folder: "M3 6h6l2 2h10v11H3z",
  full: "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5",
};

function ToolButton(props: {
  label: string;
  icon: keyof typeof ICONS;
  onClick: () => void;
  disabled?: boolean;
  active?: boolean;
  title?: string;
}) {
  return (
    <button
      type="button"
      aria-label={props.label}
      title={props.title ?? props.label}
      disabled={props.disabled}
      onClick={props.onClick}
      className={cx(
        "flex flex-col items-center gap-0.5 rounded-md px-3 py-1.5 text-[11px] text-zinc-300 outline-none transition-colors hover:bg-zinc-800 hover:text-white focus-visible:ring-2 focus-visible:ring-sky-400 disabled:cursor-not-allowed disabled:text-zinc-600 disabled:hover:bg-transparent",
        props.active && "bg-zinc-800 text-white",
      )}
    >
      <Icon d={ICONS[props.icon]} />
      <span>{props.label}</span>
    </button>
  );
}

// The toolbar is keyed by device. Poll only while the panel is open, with one
// request in flight per effect. A switch, close or mutation retires its replies.
function useSnapshots(id: string | undefined, busy: boolean) {
  const [list, setList] = useState<SnapshotInfo[] | "error" | null>(null);
  useEffect(() => {
    setList(null);
    if (!id || busy) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const read = async () => {
      try {
        const result = await listSnapshots(id);
        if (active) setList(result);
      } catch {
        if (active) setList("error");
      }
      if (active) timer = setTimeout(read, 2500);
    };
    void read();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [id, busy]);
  return list;
}

export function Toolbar(p: ToolbarProps) {
  const [panel, setPanel] = useState<Panel>(null);
  const [snapName, setSnapName] = useState("");
  const snapshots = useSnapshots(panel === "snapshots" ? p.device?.id : undefined, p.busy);
  const ref = useRef<HTMLDivElement>(null);
  const running = p.device?.state === "running";
  const settled = p.device?.state === "running" || p.device?.state === "stopped";

  useEffect(() => {
    if (!panel) return;
    const away = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setPanel(null);
    };
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setPanel(null);
    document.addEventListener("mousedown", away);
    document.addEventListener("keydown", esc);
    return () => {
      document.removeEventListener("mousedown", away);
      document.removeEventListener("keydown", esc);
    };
  }, [panel]);

  const toggle = (next: Panel) => setPanel((cur) => (cur === next ? null : next));

  return (
    <div ref={ref} role="toolbar" aria-label="Device toolbar" className="relative flex items-center gap-1 border-b border-zinc-800 bg-zinc-900 px-3 py-1.5">
      <ToolButton label={running ? "Power off" : "Power on"} icon="power" disabled={!p.device || p.busy || !(running || p.device.state === "stopped" || p.device.state === "error" || p.device.state === "quarantined")} onClick={p.onPower} />
      <ToolButton label="Reset" icon="reset" disabled={!p.device || p.busy || !settled} onClick={p.onReset} title="Reset to the clean snapshot (or a blank disk)" />
      <span className="mx-1 h-8 w-px bg-zinc-800" />
      <ToolButton label="Snapshots" icon="snapshot" active={panel === "snapshots"} disabled={!p.device || !settled} onClick={() => toggle("snapshots")} />
      <ToolButton label="Screenshot" icon="shot" disabled={!running} onClick={p.onScreenshot} />
      <ToolButton label="Clipboard" icon="clip" active={panel === "clipboard"} disabled={!running || p.device?.backend === "vz" || p.guestClipboard === null} title={p.device?.backend === "vz" ? "Clipboard sharing is unavailable on the Apple display" : undefined} onClick={() => toggle("clipboard")} />
      <ToolButton label="Shared folder" icon="folder" active={panel === "folder"} disabled={!p.device} onClick={() => toggle("folder")} />

      <div className="ml-auto flex items-center gap-2">
        <label className="flex items-center gap-1.5 text-xs text-zinc-400">
          Scale
          <select
            aria-label="Scale"
            className={cx(inputClass, "w-24 py-1")}
            value={String(p.zoom)}
            onChange={(e) => {
              const value = e.target.value;
              if (value === "window") p.onFitWindow();
              else p.onZoom(value === "fit" ? "fit" : Number(value));
            }}
          >
            {ZOOMS.map((z) => (
              <option key={String(z)} value={String(z)}>
                {z === "fit" ? "Fit" : `${z}%`}
              </option>
            ))}
            {inTauriWindow() && <option value="window" disabled={!running}>Size window to guest</option>}
          </select>
        </label>
        <ToolButton label={p.fullscreen ? "Exit full screen" : "Full screen"} icon="full" active={p.fullscreen} onClick={p.onFullscreen} />
      </div>

      {panel === "snapshots" && p.device ? (
        <Popover left={170} title="Snapshots">
          <form
            className="flex gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (snapName.trim()) {
                p.onSaveSnapshot(snapName.trim());
                setSnapName("");
              }
            }}
          >
            <input aria-label="Snapshot name" className={inputClass} placeholder="Snapshot name" value={snapName} onChange={(e) => setSnapName(e.target.value)} />
            <Button type="submit" variant="primary" disabled={!snapName.trim() || p.busy}>
              Save
            </Button>
          </form>
          <ul className="mt-3 flex max-h-56 flex-col gap-1 overflow-auto" aria-label="Saved snapshots">
            {snapshots === null ? <li className="text-xs text-zinc-400">Loading snapshots…</li> : null}
            {snapshots === "error" ? <li role="alert" className="text-xs text-red-300">Could not load snapshots. Retrying…</li> : null}
            {Array.isArray(snapshots) && snapshots.length === 0 ? <li className="text-xs text-zinc-500">No snapshots yet.</li> : null}
            {Array.isArray(snapshots) && snapshots.map((s) => (
              <li key={s.name} className="flex items-center gap-2 rounded-md bg-zinc-800/60 px-2 py-1.5 text-sm">
                <span className="flex-1 truncate" title={new Date(s.created_at * 1000).toLocaleString()}>
                  {s.name}
                  <span className="ml-2 text-xs text-zinc-500">{s.includes_memory ? "with memory" : "disks only"}</span>
                </span>
                <Button variant="ghost" className="px-2 py-0.5" aria-label={`Restore ${s.name}`} disabled={p.busy} onClick={() => p.onRestoreSnapshot(s.name)}>
                  Restore
                </Button>
                <Button variant="ghost" className="px-2 py-0.5" aria-label={`Delete snapshot ${s.name}`} disabled={p.busy} onClick={() => p.onDeleteSnapshot(s.name)}>
                  Delete
                </Button>
              </li>
            ))}
          </ul>
        </Popover>
      ) : null}

      {panel === "clipboard" ? (
        <Popover left={320} title="Clipboard">
          <label className="flex items-center gap-2 text-sm">
            <input type="checkbox" checked={p.settings.clipboard_sync} onChange={(e) => p.onToggleClipboardSync(e.target.checked)} />
            Share the clipboard with the guest
          </label>
          <p className="mt-1 text-xs text-zinc-500">Text you copy on this computer is sent when you click the screen; text copied in macOS arrives here.</p>
          <div className="mt-3 flex gap-2">
            <Button onClick={p.onSendClipboard} disabled={p.guestClipboard === null}>Send to guest</Button>
            <Button onClick={p.onCopyFromGuest} disabled={!p.guestClipboard}>
              Copy from guest
            </Button>
          </div>
          {p.guestClipboard ? <p className="mt-2 truncate text-xs text-zinc-400">Guest has: {p.guestClipboard}</p> : null}
        </Popover>
      ) : null}

      {panel === "folder" && p.device ? (
        <Popover left={420} title="Shared folder">
          <FolderPanel
            key={p.device.id}
            device={p.device}
            path={p.sharedFolder}
            writable={p.settings.writable_shares.includes(p.device.id)}
            busy={p.busy}
            pick={p.onPickFolder}
          />
        </Popover>
      ) : null}
    </div>
  );
}

function FolderPanel({ device, path, writable, busy, pick }: {
  device: Device;
  path: string | null;
  writable: boolean;
  busy: boolean;
  pick: ToolbarProps["onPickFolder"];
}) {
  // Every native picker starts with its own consent choice, including after cancellation.
  const [allowChanges, setAllowChanges] = useState(false);
  if (device.backend !== "vz") {
    return (
      <p data-testid="shared-folder-note" className="text-sm text-zinc-300">
        This QEMU guest cannot mount a host folder. Folder sharing is available on Apple silicon.
      </p>
    );
  }
  const stopped = device.state === "stopped";
  const canRemove = !!path && (stopped || device.state === "error");
  return (
    <>
      <p className="break-all text-sm text-zinc-100" data-testid="shared-folder-path">
        {path ?? "No folder chosen"}
      </p>
      {path && (
        <p className="mt-1 text-xs text-zinc-300" data-testid="shared-folder-access">
          {writable ? "Read and write" : "Read only"} · {device.spec.name}
        </p>
      )}
      <p className="mt-2 text-xs text-zinc-400" data-testid="shared-folder-note">
        {!stopped && "Power off the device to choose a folder. "}
        {path
          ? "After startup, check /Volumes/My Shared Files/Shared in the guest. Removing access leaves your files in place."
          : "Choose a dedicated folder. The guest will be able to read everything inside it."}
      </p>
      {stopped && (
        <label className="mt-3 flex items-start gap-2 text-sm">
          <input type="checkbox" className="mt-1" disabled={busy} checked={allowChanges}
            onChange={(e) => setAllowChanges(e.target.checked)} />
          Allow the guest to edit and delete files in the next folder I choose
        </label>
      )}
      <div className="mt-3 flex gap-2">
        <Button
          disabled={busy || !stopped}
          variant={allowChanges ? "danger" : "primary"}
          onClick={() => {
            setAllowChanges(false);
            pick(true, allowChanges);
          }}
        >
          {allowChanges ? "Choose writable folder…" : "Choose folder…"}
        </Button>
        <Button variant="ghost" disabled={busy || !canRemove} onClick={() => {
          setAllowChanges(false);
          pick(false);
        }}>
          Remove
        </Button>
      </div>
    </>
  );
}

function Popover({ title, left, children }: { title: string; left: number; children: React.ReactNode }) {
  return (
    <section aria-label={title} className="absolute top-full z-30 mt-1 w-80 rounded-lg border border-zinc-700 bg-zinc-900 p-3 shadow-xl" style={{ left: `clamp(0px, ${left}px, 100% - 20rem)` }}>
      <h3 className="mb-2 text-xs font-semibold uppercase tracking-wide text-zinc-400">{title}</h3>
      {children}
    </section>
  );
}
