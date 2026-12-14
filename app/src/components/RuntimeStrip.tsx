import { useState } from "react";
import type { RuntimeView } from "../core";
import { Badge } from "./ui";

/** Under the toolbar: how the running device is accelerated, the "slow" warning, and the notes. */
export function RuntimeStrip({ runtime }: { runtime: RuntimeView }) {
  const [open, setOpen] = useState(false);
  const hasMore = runtime.notes.length > 0;
  return (
    <div data-testid="runtime-strip" className="border-b border-zinc-800 bg-zinc-900/70 px-4 py-1.5 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <Badge tone={runtime.slow ? "warn" : "good"} title={runtime.accelerator_reason}>
          {runtime.accelerator.toUpperCase()}
        </Badge>
        {runtime.slow ? (
          <span role="alert" className="text-amber-300">
            Slow: no hardware acceleration, so macOS runs very slowly.
          </span>
        ) : (
          <span className="text-zinc-400">{runtime.accelerator_reason}</span>
        )}
        <span className="text-zinc-500">
          {runtime.applied.cpus} CPU, {runtime.applied.memory_mib / 1024} GiB
        </span>
        {hasMore ? (
          <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="ml-auto text-sky-300 hover:underline">
            {open ? "Hide" : "Show"} {runtime.notes.length} note{runtime.notes.length === 1 ? "" : "s"}
          </button>
        ) : null}
      </div>
      {open ? (
        <ul className="mt-1.5 list-disc pl-5 text-zinc-300" aria-label="Runtime notes">
          {runtime.notes.map((n) => (
            <li key={n}>{n}</li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}
