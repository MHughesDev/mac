import { useCallback, useEffect, useState } from "react";
import {
  type AppInfo,
  appInfo,
  type Device,
  type DeviceAction,
  deviceAction,
  inTauri,
  listDevices,
} from "./core";

// MAC-E1 placeholders: the display, the toolbar and the device manager are laid out and wired to the core, but the
// core has no working backend yet (QEMU is MAC-E2), so the list stays empty and every action reports
// "not implemented". The real window is MAC-E5.

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [devices, setDevices] = useState<Device[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (!inTauri) return;
    try {
      setDevices(await listDevices());
    } catch (e) {
      setMessage(String(e));
    }
  }, []);

  useEffect(() => {
    if (!inTauri) {
      setMessage("Running in a browser: open the macOS Emulator app to reach the core.");
      return;
    }
    appInfo()
      .then(setInfo)
      .catch((e: unknown) => setMessage(String(e)));
    void refresh();
  }, [refresh]);

  const device = devices.find((d) => d.id === selected) ?? null;

  const act = async (action: DeviceAction) => {
    if (!device) return;
    setMessage(null);
    try {
      await deviceAction(device.id, action);
    } catch (e) {
      setMessage(String(e));
    }
    await refresh();
  };

  const running = device?.state === "running";

  return (
    <div className="shell">
      <header className="toolbar" aria-label="Device toolbar">
        <span className="title">macOS Emulator</span>
        <div className="actions">
          <ToolButton
            label={running ? "Power off" : "Power on"}
            icon="⏻"
            disabled={!device}
            onClick={() => act(running ? "stop" : "start")}
          />
          <ToolButton label="Reset" icon="↺" disabled={!device} onClick={() => act("reset")} />
          <ToolButton label="Snapshot" icon="◫" disabled={!device} onClick={() => act("snapshot")} />
          <ToolButton
            label="Screenshot"
            icon="⎙"
            disabled
            title="Screenshots come with the display (MAC-E5)"
            onClick={() => {}}
          />
        </div>
      </header>

      <aside className="manager" aria-label="Device manager">
        <h2>Devices</h2>
        {devices.length === 0 ? (
          <p className="empty">
            No devices yet. Creating a device needs the QEMU backend, which is not built yet.
          </p>
        ) : (
          <ul>
            {devices.map((d) => (
              <li key={d.id}>
                <button
                  type="button"
                  className={d.id === selected ? "device selected" : "device"}
                  onClick={() => setSelected(d.id)}
                >
                  <span className="name">{d.spec.name}</span>
                  <span className={`state state-${d.state}`}>{d.state}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
        <button type="button" className="create" disabled title="Device creation comes with MAC-E2">
          + New device
        </button>
      </aside>

      <main className="display" aria-label="Display">
        <div className="screen">
          <p>{device ? `${device.spec.name} is ${device.state}` : "No device running"}</p>
          <p className="hint">The guest's screen appears here.</p>
        </div>
      </main>

      <footer className="status" role="status">
        {message ? (
          <span className="message">{message}</span>
        ) : info ? (
          <span>
            v{info.version} · backend {info.backend} · {info.data_dir}
          </span>
        ) : (
          <span>Starting…</span>
        )}
      </footer>
    </div>
  );
}

function ToolButton(props: {
  label: string;
  icon: string;
  disabled?: boolean;
  title?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="tool"
      aria-label={props.label}
      title={props.title ?? props.label}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      <span aria-hidden="true">{props.icon}</span>
      <span className="tool-label">{props.label}</span>
    </button>
  );
}
