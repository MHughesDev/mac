import type { Device, MacosRelease, RuntimeView } from "../core";
import { formatMemory, versionLabel } from "../deviceForm";
import { Badge, Button, ProgressBar } from "./ui";

/** A duplicate in progress: `fraction` is 0 to 1, or null before the first report. */
export interface DuplicateView {
  source: string;
  name: string;
  fraction: number | null;
}

export interface DeviceManagerProps {
  devices: Device[];
  /** The core's macOS versions, for the labels. */
  releases: MacosRelease[];
  selectedId: string | null;
  runtimes: Record<string, RuntimeView | null>;
  busy: boolean;
  unavailableReason: string | null;
  duplicating?: DuplicateView | null;
  onSelect: (id: string) => void;
  onCreate: () => void;
  onEdit: (d: Device) => void;
  onDuplicate: (d: Device) => void;
  onDelete: (d: Device) => void;
  onPower: (d: Device) => void;
  onShow: (d: Device) => void;
}

const TONES = {
  running: "good",
  stopped: "neutral",
  error: "bad",
  quarantined: "bad",
} as const;

export function DeviceManager(p: DeviceManagerProps) {
  return (
    <div className="mx-auto flex h-full w-full max-w-5xl flex-col gap-4 overflow-auto p-6">
      <div className="flex items-center justify-between">
        <div>
          <h1 className="text-lg font-semibold text-white">Device manager</h1>
          <p className="text-sm text-zinc-400">Each device is its own Mac with its own disk. Stop a device before you edit it.</p>
        </div>
        <Button variant="primary" onClick={p.onCreate} disabled={p.unavailableReason !== null}>
          Create device
        </Button>
      </div>
      {p.unavailableReason ? (
        <p role="alert" className="rounded-md bg-amber-500/10 px-3 py-2 text-sm text-amber-300">
          Devices cannot run on this computer: {p.unavailableReason}.
        </p>
      ) : null}
      {p.duplicating ? (
        <section aria-label="Duplicating" className="flex flex-col gap-2 rounded-lg border border-zinc-800 p-3">
          <p className="text-sm text-zinc-200">
            Copying {p.duplicating.source} to {p.duplicating.name}
            {p.duplicating.fraction === null ? "" : ` (${Math.round(p.duplicating.fraction * 100)}%)`}
          </p>
          <ProgressBar percent={p.duplicating.fraction === null ? null : p.duplicating.fraction * 100} label="Duplicate progress" />
        </section>
      ) : null}
      {p.devices.length === 0 ? (
        <div className="rounded-xl border border-dashed border-zinc-700 p-10 text-center">
          <p className="text-sm text-zinc-300">No devices yet.</p>
          <p className="mt-1 text-xs text-zinc-500">Create one to install macOS.</p>
        </div>
      ) : (
        <table className="w-full text-left text-sm" aria-label="Devices">
          <thead className="text-xs uppercase tracking-wide text-zinc-500">
            <tr>
              <th className="py-2 pr-3 font-medium">Name</th>
              <th className="py-2 pr-3 font-medium">System</th>
              <th className="py-2 pr-3 font-medium">Resources</th>
              <th className="py-2 pr-3 font-medium">Display</th>
              <th className="py-2 pr-3 font-medium">State</th>
              <th className="py-2 font-medium">
                <span className="sr-only">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {p.devices.map((d) => {
              const rt = p.runtimes[d.id];
              const idle = d.state === "stopped" || d.state === "error" || d.state === "quarantined";
              return (
                <tr key={d.id} data-testid={`device-row-${d.spec.name}`} aria-selected={d.id === p.selectedId} className={d.id === p.selectedId ? "bg-sky-500/5" : undefined} onClick={() => p.onSelect(d.id)}>
                  <td className="border-t border-zinc-800 py-3 pr-3 font-medium text-white">{d.spec.name}</td>
                  <td className="border-t border-zinc-800 py-3 pr-3 text-zinc-300">{d.spec.image.kind === "recovery" ? versionLabel(d.spec.image.version, p.releases) : "Disk image"}</td>
                  <td className="border-t border-zinc-800 py-3 pr-3 text-zinc-300">
                    {d.spec.cpus} CPU, {formatMemory(d.spec.memory_mib)}, {d.spec.disk_gib} GiB
                  </td>
                  <td className="border-t border-zinc-800 py-3 pr-3 text-zinc-300">
                    {d.spec.display.width} x {d.spec.display.height}
                    {d.spec.display.hidpi ? " (Retina)" : ""}
                  </td>
                  <td className="border-t border-zinc-800 py-3 pr-3">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <Badge tone={(TONES as Record<string, "good" | "neutral" | "bad">)[d.state] ?? "info"}>{d.state}</Badge>
                      {rt ? (
                        <Badge tone={rt.slow ? "warn" : "info"} title={rt.accelerator_reason}>
                          {rt.accelerator.toUpperCase()}
                        </Badge>
                      ) : null}
                      {rt?.slow ? <Badge tone="warn">slow</Badge> : null}
                    </div>
                  </td>
                  <td className="border-t border-zinc-800 py-3">
                    <div className="flex justify-end gap-1">
                      {d.state === "running" ? (
                        <Button variant="ghost" aria-label={`Show ${d.spec.name}`} onClick={() => p.onShow(d)}>
                          Show
                        </Button>
                      ) : null}
                      <Button variant="ghost" aria-label={`${d.state === "running" ? "Power off" : "Power on"} ${d.spec.name}`} disabled={p.busy || !(d.state === "running" || idle)} onClick={() => p.onPower(d)}>
                        {d.state === "running" ? "Power off" : "Power on"}
                      </Button>
                      <Button variant="ghost" aria-label={`Edit ${d.spec.name}`} disabled={p.busy || !idle} title={idle ? undefined : "Stop the device to edit it"} onClick={() => p.onEdit(d)}>
                        Edit
                      </Button>
                      <Button variant="ghost" aria-label={`Duplicate ${d.spec.name}`} disabled={p.busy || !idle} title={idle ? undefined : "Stop the device to duplicate it"} onClick={() => p.onDuplicate(d)}>
                        Duplicate
                      </Button>
                      <Button variant="ghost" aria-label={`Delete ${d.spec.name}`} disabled={p.busy || !idle} onClick={() => p.onDelete(d)}>
                        Delete
                      </Button>
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
      <RuntimeNotes devices={p.devices} runtimes={p.runtimes} />
    </div>
  );
}

function RuntimeNotes({ devices, runtimes }: { devices: Device[]; runtimes: Record<string, RuntimeView | null> }) {
  const running = devices.filter((d) => runtimes[d.id]);
  if (running.length === 0) return null;
  return (
    <section aria-label="Runtime notes" className="flex flex-col gap-3">
      {running.map((d) => {
        const rt = runtimes[d.id];
        if (!rt) return null;
        return (
          <div key={d.id} className="rounded-lg border border-zinc-800 bg-zinc-900/60 p-4">
            <h2 className="text-sm font-semibold text-white">{d.spec.name} is running</h2>
            <p className="mt-1 text-sm text-zinc-300">
              {rt.accelerator.toUpperCase()}: {rt.accelerator_reason}
            </p>
            <p className="mt-1 text-xs text-zinc-500">
              Got {rt.applied.cpus} CPU, {formatMemory(rt.applied.memory_mib)}, {rt.applied.disk_gib} GiB.
            </p>
            {rt.slow ? <p className="mt-2 rounded-md bg-amber-500/10 px-2 py-1.5 text-sm text-amber-300">Slow: this device runs without hardware acceleration, so macOS will be very slow. Install a hypervisor driver (KVM, WHPX or HVF) and restart the device.</p> : null}
            {rt.notes.length > 0 ? (
              <ul className="mt-2 list-disc pl-5 text-sm text-zinc-300">
                {rt.notes.map((n) => (
                  <li key={n}>{n}</li>
                ))}
              </ul>
            ) : null}
          </div>
        );
      })}
    </section>
  );
}
