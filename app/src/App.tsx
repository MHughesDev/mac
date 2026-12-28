import { useCallback, useEffect, useRef, useState } from "react";
import { DeviceEditor } from "./components/DeviceEditor";
import { DeviceManager, type DuplicateView } from "./components/DeviceManager";
import { Display, type DisplayHandle } from "./components/Display";
import { RuntimeStrip } from "./components/RuntimeStrip";
import { SettingsPanel } from "./components/SettingsPanel";
import { SetupBadge, SetupWizard } from "./components/SetupWizard";
import { Toolbar } from "./components/Toolbar";
import { Badge, Button, cx, Modal } from "./components/ui";
import {
  type AppInfo,
  appInfo,
  checkForUpdate,
  createDevice,
  type Device,
  type DeviceSpec,
  deleteDevice,
  deleteSnapshot,
  deviceAction,
  duplicateDevice,
  errorText,
  getSettings,
  listDevices,
  listSnapshots,
  openReleasePage,
  restoreSnapshot,
  type RuntimeView,
  runtimeInfo,
  saveScreenshot,
  saveSnapshot,
  type SetupStatus,
  type SnapshotInfo,
  type UpdateNotice,
  setSettings,
  setSharedFolder,
  setupClearOsk,
  setupComplete,
  setupStartInstall,
  setupStatus,
  setupStoreOsk,
  updateDevice,
  type WindowSettings,
} from "./core";
import { copyName } from "./deviceForm";
import type { Zoom } from "./display/layout";
import { isFullscreen, setFullscreen } from "./fullscreen";

type View = "display" | "devices" | "settings";

interface Toast {
  kind: "info" | "error";
  text: string;
}

interface Confirm {
  title: string;
  text: string;
  action: string;
  danger?: boolean;
  run: () => Promise<void>;
}

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [devices, setDevices] = useState<Device[]>([]);
  const [runtimes, setRuntimes] = useState<Record<string, RuntimeView | null>>({});
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [settings, setSettingsState] = useState<WindowSettings | null>(null);
  const [setup, setSetup] = useState<SetupStatus | null>(null);
  const [snapshots, setSnapshots] = useState<SnapshotInfo[]>([]);
  const [view, setView] = useState<View>("display");
  const [zoom, setZoom] = useState<Zoom>("fit");
  const [fullscreen, setFs] = useState(false);
  const [showExit, setShowExit] = useState(false);
  const [toast, setToast] = useState<Toast | null>(null);
  const [busy, setBusy] = useState(false);
  const [duplicating, setDuplicating] = useState<DuplicateView | null>(null);
  const [editor, setEditor] = useState<{ device: Device | null } | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [wizard, setWizard] = useState(false);
  const pendingInstall = useRef<Device | null>(null);
  const [wizardShown, setWizardShown] = useState(false);
  const [epoch, setEpoch] = useState(0);
  const [captured, setCaptured] = useState(false);
  const [guestClip, setGuestClip] = useState("");
  const [update, setUpdate] = useState<UpdateNotice | null>(null);
  const [updateDismissed, setUpdateDismissed] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const displayRef = useRef<DisplayHandle>(null);

  const say = useCallback((text: string, kind: Toast["kind"] = "info") => setToast({ kind, text }), []);
  const fail = useCallback((e: unknown) => say(errorText(e), "error"), [say]);

  const refresh = useCallback(async () => {
    try {
      const list = await listDevices();
      setDevices(list);
      const rts = await Promise.all(list.map(async (d) => [d.id, d.state === "running" ? await runtimeInfo(d.id) : null] as const));
      setRuntimes(Object.fromEntries(rts));
      setSetup(await setupStatus());
    } catch (e) {
      fail(e);
    }
  }, [fail]);

  useEffect(() => {
    Promise.all([appInfo(), getSettings()])
      .then(([i, s]) => {
        setInfo(i);
        setSettingsState(s);
      })
      .catch((e) => setLoadError(errorText(e)));
    void refresh();
    const t = setInterval(() => void refresh(), 2500);
    return () => clearInterval(t);
  }, [refresh]);

  // Once, at startup: is there a newer release? Only a notice comes of it; a failed check shows nothing.
  useEffect(() => {
    if (!settings) return;
    void checkForUpdate()
      .then(setUpdate)
      .catch(() => setUpdate(null));
    // Only the first load of the settings: changing the toggle takes effect at the next start.
  }, [settings === null]);

  // Keep a valid selection: the first running device, else the first one.
  useEffect(() => {
    if (devices.length === 0) {
      if (selectedId !== null) setSelectedId(null);
      return;
    }
    if (!devices.some((d) => d.id === selectedId)) {
      setSelectedId((devices.find((d) => d.state === "running") ?? devices[0])?.id ?? null);
    }
  }, [devices, selectedId]);

  // The first-run wizard opens once when setup is required and was not skipped.
  useEffect(() => {
    if (setup && settings && !wizardShown && devices.length === 0 && !settings.setup_dismissed) {
      setWizardShown(true);
      setWizard(true);
    }
  }, [setup, settings, wizardShown, devices.length]);

  useEffect(() => {
    if (!toast || toast.kind === "error") return;
    const t = setTimeout(() => setToast(null), 6000);
    return () => clearTimeout(t);
  }, [toast]);

  useEffect(() => {
    const sync = () => void isFullscreen().then(setFs).catch(fail);
    document.addEventListener("fullscreenchange", sync);
    return () => document.removeEventListener("fullscreenchange", sync);
  }, [fail]);

  useEffect(() => {
    if (!fullscreen) return;
    let hide: ReturnType<typeof setTimeout>;
    let resize: ReturnType<typeof setTimeout>;
    const reveal = () => {
      setShowExit(true);
      clearTimeout(hide);
      hide = setTimeout(() => setShowExit(false), 2000);
    };
    const onMove = (event: MouseEvent) => {
      if (event.clientY < 52) reveal();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      displayRef.current?.releaseKeyboard();
      void setFullscreen(false).then(setFs).catch(fail);
    };
    // Native fullscreen changes do not generate a DOM fullscreenchange event.
    const onResize = () => {
      clearTimeout(resize);
      resize = setTimeout(() => void isFullscreen().then(setFs).catch(fail), 350);
    };
    reveal();
    window.addEventListener("mousemove", onMove);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("resize", onResize);
    return () => {
      clearTimeout(hide);
      clearTimeout(resize);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("resize", onResize);
      displayRef.current?.releaseKeyboard();
    };
  }, [fullscreen, fail]);

  const device = devices.find((d) => d.id === selectedId) ?? null;
  const runtime = device ? (runtimes[device.id] ?? null) : null;

  useEffect(() => {
    if (!device || view !== "display") {
      setSnapshots([]);
      return;
    }
    listSnapshots(device.id)
      .then(setSnapshots)
      .catch(() => setSnapshots([]));
  }, [device, view]);

  const run = useCallback(
    async (f: () => Promise<unknown>, done?: string) => {
      setBusy(true);
      try {
        await f();
        if (done) say(done);
      } catch (e) {
        fail(e);
      } finally {
        setBusy(false);
        await refresh();
      }
    },
    [fail, refresh, say],
  );

  const power = (d: Device) =>
    run(() => deviceAction(d.id, d.state === "running" ? "stop" : "start"), d.state === "running" ? `${d.spec.name} powered off` : `${d.spec.name} is starting`);

  const saveSettings = async (next: WindowSettings) => {
    const prev = settings;
    setSettingsState(next);
    try {
      setSettingsState(await setSettings(next));
    } catch (e) {
      setSettingsState(prev);
      fail(e);
    }
  };

  const toggleFullscreen = async () => {
    try {
      setFs(await setFullscreen(!fullscreen));
    } catch (e) {
      fail(e);
    }
  };

  const screenshot = async () => {
    if (!device) return;
    const png = await displayRef.current?.screenshot();
    if (!png) return say("There is no screen to capture yet.", "error");
    try {
      say(`Screenshot saved to ${await saveScreenshot(device.spec.name, png)}`);
    } catch (e) {
      fail(e);
    }
  };

  const clip = async (f: () => Promise<boolean> | undefined, ok: string, none: string) => {
    try {
      say((await f()) ? ok : none);
    } catch {
      say("The system refused clipboard access. Allow it for this window and try again.", "error");
    }
  };

  const sharedFolder = device && settings ? (settings.shared_folders[device.id] ?? null) : null;

  if (loadError) {
    return (
      <div className="flex h-full items-center justify-center p-8">
        <p role="alert" className="max-w-lg rounded-xl border border-red-500/30 bg-red-500/10 p-5 text-sm text-red-200">
          The emulator could not start: {loadError}
        </p>
      </div>
    );
  }
  if (!info || !settings) {
    return <div className="flex h-full items-center justify-center text-sm text-zinc-400">Starting...</div>;
  }

  const usable = info.unavailable_reason === null;
  const closeWizard = () => {
    pendingInstall.current = null;
    setWizard(false);
    if (!settings.setup_dismissed) void saveSettings({ ...settings, setup_dismissed: true });
  };
  // Preparation is global. Once it finishes, use the selected device's persisted setup status,
  // including after restarting the app or powering on from Device Manager.
  const selectedSetup: SetupStatus | null = setup && (setup.install.phase === "idle" || setup.install.phase === "done")
    ? { ...setup, state: device?.setup ?? "required" }
    : setup;

  return (
    <div className="flex h-full flex-col">
      {!fullscreen ? (
        <header className="flex items-center gap-3 border-b border-zinc-800 bg-zinc-950 px-4 py-2">
          <span className="text-sm font-semibold tracking-tight text-white">macOS Emulator</span>
          <nav aria-label="Views" className="flex gap-1">
            {(["display", "devices", "settings"] as const).map((v) => (
              <button
                key={v}
                type="button"
                aria-current={view === v ? "page" : undefined}
                onClick={() => setView(v)}
                className={cx("rounded-md px-3 py-1 text-sm capitalize outline-none focus-visible:ring-2 focus-visible:ring-sky-400", view === v ? "bg-zinc-800 text-white" : "text-zinc-400 hover:text-white")}
              >
                {v === "display" ? "Screen" : v === "devices" ? "Devices" : "Settings"}
              </button>
            ))}
          </nav>
          <div className="ml-auto flex items-center gap-3">
            {devices.length > 0 ? (
              <select aria-label="Device" className="rounded-md border border-zinc-700 bg-zinc-900 px-2 py-1 text-sm text-zinc-100" value={selectedId ?? ""} onChange={(e) => setSelectedId(e.target.value)}>
                {devices.map((d) => (
                  <option key={d.id} value={d.id}>
                    {d.spec.name} ({d.state})
                  </option>
                ))}
              </select>
            ) : null}
            {selectedSetup ? (
              <button type="button" data-testid="setup-chip" onClick={() => device?.setup === "in_progress" ? setView("display") : setWizard(true)} title="Open setup" className="flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-zinc-400 hover:bg-zinc-800">
                Setup <SetupBadge setup={selectedSetup} />
              </button>
            ) : null}
          </div>
        </header>
      ) : null}

      {update && !updateDismissed && !fullscreen ? (
        <div role="status" data-testid="update-notice" className="flex items-center gap-3 border-b border-sky-900 bg-sky-950 px-4 py-1.5 text-sm text-sky-100">
          <span>
            macOS Emulator {update.latest} is available (you have {update.current}).
          </span>
          <button type="button" className="rounded px-2 py-0.5 underline outline-none hover:text-white focus-visible:ring-2 focus-visible:ring-sky-400" onClick={() => void openReleasePage(update.url).catch((e) => setToast({ kind: "error", text: errorText(e) }))}>
            See what is new
          </button>
          <button type="button" aria-label="Dismiss" className="ml-auto rounded px-2 py-0.5 hover:text-white" onClick={() => setUpdateDismissed(true)}>
            Dismiss
          </button>
        </div>
      ) : null}

      {view === "display" ? (
        <>
          {fullscreen ? (
            showExit ? (
              <button
                type="button"
                className="fixed left-1/2 top-2 z-50 -translate-x-1/2 rounded-full bg-zinc-900/90 px-4 py-2 text-sm text-white shadow-lg"
                aria-label="Exit full screen"
                onClick={() => void toggleFullscreen()}
              >
                Exit full screen · Esc
              </button>
            ) : null
          ) : <Toolbar
            device={device}
            settings={settings}
            zoom={zoom}
            fullscreen={fullscreen}
            snapshots={snapshots}
            busy={busy}
            sharedFolder={sharedFolder}
            sharedFolderNote={null}
            guestClipboard={guestClip}
            onPower={() => device && void power(device)}
            onReset={() =>
              device &&
              setConfirm({
                title: `Reset ${device.spec.name}?`,
                text: "The device goes back to its clean snapshot, or to a blank disk if it has none. Anything since then is lost.",
                action: "Reset",
                danger: true,
                run: () =>
                  run(async () => {
                    await deviceAction(device.id, "reset");
                    setEpoch((n) => n + 1);
                  }, `${device.spec.name} was reset`),
              })
            }
            onSaveSnapshot={(name) => device && void run(() => saveSnapshot(device.id, name), `Snapshot "${name}" saved`).then(() => listSnapshots(device.id).then(setSnapshots))}
            onRestoreSnapshot={(name) =>
              device &&
              void run(async () => {
                await restoreSnapshot(device.id, name);
                setEpoch((n) => n + 1);
              }, `Restored "${name}"`)
            }
            onDeleteSnapshot={(name) => device && void run(() => deleteSnapshot(device.id, name), `Snapshot "${name}" deleted`).then(() => listSnapshots(device.id).then(setSnapshots))}
            onScreenshot={() => void screenshot()}
            onToggleClipboardSync={(on) => void saveSettings({ ...settings, clipboard_sync: on })}
            onSendClipboard={() => void clip(() => displayRef.current?.sendClipboard(), "Sent your clipboard to the guest.", "Your clipboard has no text.")}
            onCopyFromGuest={() => void clip(() => displayRef.current?.copyFromGuest(), "Copied the guest's text.", "The guest has not copied anything.")}
            onPickFolder={(path) =>
              device &&
              void run(async () => {
                const r = await setSharedFolder(device.id, path);
                setSettingsState(await getSettings());
                say(r.applied ? "Shared folder set." : r.note);
              })
            }
            onZoom={setZoom}
            onFitWindow={() => {
              void displayRef.current?.fitWindow().then(() => setZoom("fit")).catch(fail);
            }}
            onFullscreen={() => void toggleFullscreen()}
          />}
          {runtime && !fullscreen ? <RuntimeStrip runtime={runtime} /> : null}
          {!fullscreen && device?.setup === "in_progress" && (device.state === "running" || device.state === "stopped") ? (
            <section aria-label="Finish macOS setup" className="flex items-center gap-3 bg-sky-950 px-4 py-2 text-sm text-sky-100">
              <p className="flex-1">
                {device.backend === "vz" ? "Finish Setup Assistant." : "Finish installing macOS and complete Setup Assistant."}
                {" "}Once the desktop appears, save a clean snapshot for resets.
              </p>
              <Button disabled={busy} onClick={() => setConfirm({
                title: `Finish setup for ${device.spec.name}?`,
                text: "Continue only after reaching the macOS desktop. Save any open work first. This stops the device, removes setup media and saves its current disk as the clean reset point.",
                action: "Stop and save",
                run: () => run(() => setupComplete(device.id), "Setup complete. Power on to use your Mac."),
              })}>
                Finish setup
              </Button>
            </section>
          ) : null}
          <main className="min-h-0 flex-1">
            <Display
              device={device}
              settings={settings}
              immersive={fullscreen}
              zoom={fullscreen ? "fit" : zoom}
              handleRef={displayRef}
              epoch={epoch}
              onCapture={setCaptured}
              onMessage={(t) => say(t, "error")}
              onPowerOn={() => device && void power(device)}
              empty={
                <div className="max-w-sm rounded-xl border border-dashed border-zinc-700 p-8 text-center">
                  <p className="text-sm text-zinc-200">{usable ? "No devices yet" : "This computer cannot run devices"}</p>
                  <p className="mt-1 text-xs text-zinc-500">{usable ? "Create a device to install macOS." : info.unavailable_reason}</p>
                  {usable ? (
                    <Button className="mt-4" variant="primary" onClick={() => setEditor({ device: null })}>
                      Create device
                    </Button>
                  ) : null}
                </div>
              }
            />
          </main>
        </>
      ) : null}

      {view === "devices" ? (
        <main className="min-h-0 flex-1">
          <DeviceManager
            devices={devices}
            releases={info.macos_versions}
            selectedId={selectedId}
            runtimes={runtimes}
            busy={busy}
            unavailableReason={info.unavailable_reason}
            onSelect={setSelectedId}
            onCreate={() => setEditor({ device: null })}
            onEdit={(d) => setEditor({ device: d })}
            duplicating={duplicating}
            onDuplicate={(d) =>
              void run(
                async () => {
                  const name = copyName(d.spec.name, devices.map((x) => x.spec.name), info.limits.name_max_chars);
                  setDuplicating({ source: d.spec.name, name, fraction: null });
                  try {
                    const copy = await duplicateDevice(d.id, name, (fraction) => setDuplicating({ source: d.spec.name, name, fraction }));
                    setSelectedId(copy.id);
                  } finally {
                    setDuplicating(null);
                  }
                },
                `Duplicated ${d.spec.name}. The copy has its own copy of the disk and no snapshots.`,
              )
            }
            onDelete={(d) =>
              setConfirm({
                title: `Delete ${d.spec.name}?`,
                text: "Its disk and snapshots are removed for good.",
                action: "Delete",
                danger: true,
                run: () => run(() => deleteDevice(d.id), `Deleted ${d.spec.name}`),
              })
            }
            onPower={(d) => void power(d)}
            onShow={(d) => {
              setSelectedId(d.id);
              setView("display");
            }}
          />
        </main>
      ) : null}

      {view === "settings" ? (
        <main className="min-h-0 flex-1">
          <SettingsPanel
            info={info}
            settings={settings}
            setup={setup}
            onChange={(s) => void saveSettings(s)}
            onOpenWizard={() => setWizard(true)}
            onForgetOsk={() => void run(() => setupClearOsk(), "The OSK key was forgotten.")}
          />
        </main>
      ) : null}

      {!fullscreen ? (
        <footer role="status" className="flex items-center gap-3 border-t border-zinc-800 bg-zinc-950 px-4 py-1 text-xs text-zinc-500">
          {toast ? (
            <span data-testid="toast" className={cx("flex items-center gap-2", toast.kind === "error" ? "text-red-300" : "text-zinc-200")}>
              {toast.text}
              <button type="button" aria-label="Dismiss message" className="text-zinc-500 hover:text-white" onClick={() => setToast(null)}>
                x
              </button>
            </span>
          ) : (
            <span>
              v{info.version} - {info.backend} backend - {info.host_os}
            </span>
          )}
          {captured ? <Badge tone="info">keyboard captured</Badge> : null}
        </footer>
      ) : null}

      {editor ? (
        <DeviceEditor
          info={info}
          device={editor.device}
          onClose={() => setEditor(null)}
          onSubmit={async (spec: DeviceSpec) => {
            const d = editor.device ? await updateDevice(editor.device.id, spec) : await createDevice(spec);
            setEditor(null);
            setSelectedId(d.id);
            say(editor.device ? `Saved ${d.spec.name}` : `Created ${d.spec.name}`);
            await refresh();
          }}
        />
      ) : null}

      {confirm ? (
        <Modal
          title={confirm.title}
          onClose={() => setConfirm(null)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setConfirm(null)}>
                Cancel
              </Button>
              <Button
                variant={confirm.danger ? "danger" : "primary"}
                onClick={() => {
                  const c = confirm;
                  setConfirm(null);
                  void c.run();
                }}
              >
                {confirm.action}
              </Button>
            </>
          }
        >
          <p className="text-sm text-zinc-300">{confirm.text}</p>
        </Modal>
      ) : null}

      {wizard && setup ? (
        <SetupWizard
          info={info}
          settings={settings}
          setup={setup}
          onClose={closeWizard}
          onSaveAccelerator={(a) => saveSettings({ ...settings, accelerator: a })}
          onStoreOsk={async (key) => {
            await setupStoreOsk(key);
            setSetup(await setupStatus());
          }}
          onInstall={async (version) => {
            const spec: DeviceSpec = { ...info.default_spec, name: `macOS ${version}`, image: { kind: "recovery", version } };
            let created: Device;
            try {
              // A failed boot can be retried without creating another disk.
              const pending = pendingInstall.current;
              created = pending?.spec.image.kind === "recovery" && pending.spec.image.version === version
                ? pending
                : await createDevice(spec);
              pendingInstall.current = created;
              await setupStartInstall(created.id);
            } finally {
              await refresh();
            }
            setSelectedId(created.id);
            setView("display");
            closeWizard();
          }}
        />
      ) : null}
      <GuestClipboardSync onText={setGuestClip} handleRef={displayRef} active={view === "display"} />
    </div>
  );
}

/** Mirrors the guest's last copied text into the toolbar's clipboard panel. */
function GuestClipboardSync({ onText, handleRef, active }: { onText: (t: string) => void; handleRef: React.RefObject<DisplayHandle | null>; active: boolean }) {
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => onText(handleRef.current?.guestClipboard() ?? ""), 500);
    return () => clearInterval(t);
  }, [onText, handleRef, active]);
  return null;
}
