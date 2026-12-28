import { type AppInfo, type HostModifier, type SetupStatus, type WindowSettings } from "../core";
import { guestModifier, hostKeyLabel } from "../display/keysym";
import { Badge, Button, Field, inputClass } from "./ui";

const HOST_KEYS: HostModifier[] = ["ctrl", "alt", "meta"];
const GUEST_LABEL = { control: "Control", option: "Option", command: "Command" } as const;

const NATIVE_ACCEL: Record<string, string> = { windows: "whpx", linux: "kvm", macos: "hvf" };

export interface SettingsPanelProps {
  info: AppInfo;
  settings: WindowSettings;
  setup: SetupStatus | null;
  onChange: (s: WindowSettings) => void;
  onOpenWizard: () => void;
  onForgetOsk: () => void;
}

export function SettingsPanel({ info, settings, setup, onChange, onOpenWizard, onForgetOsk }: SettingsPanelProps) {
  const os = info.host_os;
  const key = (k: HostModifier) => hostKeyLabel(k, os);
  const mapping = { cmdKey: settings.cmd_key, optionKey: settings.option_key };

  // Choosing a key that already does the other job swaps the two, so Command and Option never collide.
  const setCmd = (k: HostModifier) =>
    onChange(k === settings.option_key ? { ...settings, cmd_key: k, option_key: settings.cmd_key } : { ...settings, cmd_key: k });
  const setOption = (k: HostModifier) =>
    onChange(k === settings.cmd_key ? { ...settings, option_key: k, cmd_key: settings.option_key } : { ...settings, option_key: k });

  const native = NATIVE_ACCEL[os];
  return (
    <div className="mx-auto flex h-full w-full max-w-3xl flex-col gap-6 overflow-auto p-6">
      <h1 className="text-lg font-semibold text-white">Settings</h1>

      <section aria-labelledby="kb" className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-5">
        <h2 id="kb" className="text-sm font-semibold text-white">
          Keyboard
        </h2>
        <p className="mt-1 text-sm text-zinc-400">A Mac keyboard has Control, Option and Command. Choose which of this computer's keys does each.</p>
        <div className="mt-4 grid grid-cols-2 gap-4">
          <Field label="Command is">
            {(id) => (
              <select id={id} className={inputClass} value={settings.cmd_key} onChange={(e) => setCmd(e.target.value as HostModifier)}>
                {HOST_KEYS.map((k) => (
                  <option key={k} value={k}>
                    {key(k)}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label="Option is">
            {(id) => (
              <select id={id} className={inputClass} value={settings.option_key} onChange={(e) => setOption(e.target.value as HostModifier)}>
                {HOST_KEYS.map((k) => (
                  <option key={k} value={k}>
                    {key(k)}
                  </option>
                ))}
              </select>
            )}
          </Field>
        </div>
        <ul className="mt-3 flex flex-wrap gap-2 text-xs" aria-label="Key mapping">
          {HOST_KEYS.map((k) => (
            <li key={k} className="rounded-md bg-zinc-800 px-2 py-1 text-zinc-300">
              {key(k)} acts as <strong className="text-white">{GUEST_LABEL[guestModifier(k, mapping)]}</strong>
            </li>
          ))}
        </ul>
        <div className="mt-4 max-w-xs">
          <Field label="Release the keyboard with" hint="Press these together while the screen has the keyboard. Right Alt is left out so AltGr keeps working.">
            {(id) => (
              <select id={id} className={inputClass} value={settings.release_chord} onChange={(e) => onChange({ ...settings, release_chord: e.target.value as WindowSettings["release_chord"] })}>
                <option value="ctrl+alt">Ctrl + Alt</option>
                <option value="ctrl+shift+alt">Ctrl + Shift + Alt</option>
              </select>
            )}
          </Field>
        </div>
      </section>

      {info.backend === "qemu" ? (
        <section aria-labelledby="accel" className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-5">
          <h2 id="accel" className="text-sm font-semibold text-white">
            Acceleration
          </h2>
          <p className="mt-1 text-sm text-zinc-400">
            Hardware acceleration makes macOS usable. Auto picks the best one this computer has{native ? ` (${native.toUpperCase()} here)` : ""} and falls back to slow emulation (TCG) when none works.
          </p>
          <div className="mt-4 max-w-xs">
            <Field label="Accelerator" hint="Takes effect the next time the app starts.">
              {(id) => (
                <select id={id} className={inputClass} value={settings.accelerator} onChange={(e) => onChange({ ...settings, accelerator: e.target.value as WindowSettings["accelerator"] })}>
                  <option value="auto">Auto (recommended)</option>
                  {native === "kvm" ? <option value="kvm">KVM (Linux)</option> : null}
                  {native === "whpx" ? <option value="whpx">WHPX (Windows)</option> : null}
                  {native === "hvf" ? <option value="hvf">HVF (Intel Mac)</option> : null}
                  <option value="tcg">TCG (slow, emulated)</option>
                </select>
              )}
            </Field>
          </div>
        </section>
      ) : null}

      <section aria-labelledby="clip" className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-5">
        <h2 id="clip" className="text-sm font-semibold text-white">
          Clipboard
        </h2>
        <label className="mt-2 flex items-center gap-2 text-sm">
          <input type="checkbox" checked={settings.clipboard_sync} onChange={(e) => onChange({ ...settings, clipboard_sync: e.target.checked })} />
          Share text between this computer and the guest
        </label>
      </section>

      <section aria-labelledby="updates" className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-5">
        <h2 id="updates" className="text-sm font-semibold text-white">
          Updates
        </h2>
        <label className="mt-2 flex items-center gap-2 text-sm">
          <input type="checkbox" checked={settings.check_updates} onChange={(e) => onChange({ ...settings, check_updates: e.target.checked })} />
          Look for a newer release on GitHub when the app starts
        </label>
        <p className="mt-1 text-xs text-zinc-500">It only shows a notice with a link. Nothing is downloaded or installed for you.</p>
      </section>

      <section aria-labelledby="osk" className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-5">
        <h2 id="osk" className="text-sm font-semibold text-white">
          macOS setup
        </h2>
        {info.backend === "qemu" ? (
          <div className="mt-2 flex items-center gap-2 text-sm text-zinc-300" data-testid="osk-state">
            OSK key: {setup?.osk_stored ? <Badge tone="good">stored</Badge> : <Badge tone="warn">not set</Badge>}
          </div>
        ) : (
          <p className="mt-2 text-sm text-zinc-400">Apple silicon uses the Virtualization framework. Select a local IPSW or download a compatible version from Apple.</p>
        )}
        {setup?.stub ? <p className="mt-2 rounded-md bg-amber-500/10 px-2 py-1.5 text-xs text-amber-300">{setup.stub}</p> : null}
        <div className="mt-3 flex gap-2">
          <Button onClick={onOpenWizard}>{info.backend === "vz" ? "Set up a Mac" : setup?.osk_stored ? "Run setup again" : "Run first-time setup"}</Button>
          {info.backend === "qemu" ? (
            <Button variant="ghost" disabled={!setup?.osk_stored} onClick={onForgetOsk}>
              Forget the OSK key
            </Button>
          ) : null}
        </div>
      </section>

      <section aria-labelledby="about" className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-5 text-sm text-zinc-400">
        <h2 id="about" className="text-sm font-semibold text-white">
          About
        </h2>
        <p className="mt-1">
          macOS Emulator {info.version} - {info.backend} backend - {info.host_os}
        </p>
        <p className="truncate" title={info.data_dir}>
          Data: {info.data_dir}
        </p>
      </section>
    </div>
  );
}
