import { useState } from "react";
import type { AppInfo, SetupStatus, WindowSettings } from "../core";
import { errorText } from "../core";
import { Badge, Button, Field, inputClass, Modal, ProgressBar } from "./ui";

export const OSK_LENGTH = 64;

const STEPS = ["Welcome", "OSK key", "Acceleration", "Install"] as const;

const ACCEL_CHOICES: { id: WindowSettings["accelerator"]; title: string; text: string; hosts?: string[] }[] = [
  { id: "auto", title: "Auto (recommended)", text: "Use the best accelerator this computer has, and fall back to slow emulation if none works." },
  { id: "kvm", title: "KVM", text: "Linux's built-in hypervisor. Needs /dev/kvm.", hosts: ["linux"] },
  { id: "whpx", title: "WHPX", text: "Windows Hypervisor Platform. Turn it on in Windows Features.", hosts: ["windows"] },
  { id: "hvf", title: "HVF", text: "Apple's Hypervisor framework, on Intel Macs.", hosts: ["macos"] },
  { id: "tcg", title: "TCG (slow)", text: "Pure emulation. Works anywhere, but macOS will be very slow." },
];

export interface WizardProps {
  info: AppInfo;
  settings: WindowSettings;
  setup: SetupStatus;
  onSaveAccelerator: (a: WindowSettings["accelerator"]) => Promise<void>;
  onStoreOsk: (key: string) => Promise<void>;
  /** Creates the first device and starts installing macOS onto it. */
  onInstall: (version: string) => Promise<void>;
  onClose: () => void;
}

export function SetupWizard(p: WizardProps) {
  const vz = p.info.backend === "vz";
  const [step, setStep] = useState(vz ? 3 : p.setup.osk_stored ? 2 : 0);
  const [osk, setOsk] = useState("");
  const [accel, setAccel] = useState(p.settings.accelerator);
  const versions = p.info.macos_versions;
  const [version, setVersion] = useState(versions[0]?.version ?? "26");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const trimmed = osk.trim();
  const oskError = osk !== "" && trimmed.length !== OSK_LENGTH ? `The OSK key is ${OSK_LENGTH} characters; this has ${trimmed.length}.` : null;

  const guard = async (f: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const inst = p.setup.install;
  const installing = inst.phase === "downloading" || inst.phase === "installing";

  return (
    <Modal
      title="Set up macOS Emulator"
      wide
      onClose={busy ? undefined : p.onClose}
      footer={
        <>
          <Button variant="ghost" onClick={p.onClose} disabled={busy}>
            Skip for now
          </Button>
          {step > 0 && step < 3 ? (
            <Button onClick={() => setStep(step - 1)} disabled={busy}>
              Back
            </Button>
          ) : null}
          {step === 0 ? (
            <Button variant="primary" onClick={() => setStep(1)}>
              Get started
            </Button>
          ) : null}
          {step === 1 ? (
            <Button
              variant="primary"
              disabled={busy || trimmed.length !== OSK_LENGTH}
              onClick={() =>
                guard(async () => {
                  await p.onStoreOsk(trimmed);
                  setOsk("");
                  setStep(2);
                })
              }
            >
              Save key
            </Button>
          ) : null}
          {step === 2 ? (
            <Button
              variant="primary"
              disabled={busy}
              onClick={() =>
                guard(async () => {
                  await p.onSaveAccelerator(accel);
                  setStep(3);
                })
              }
            >
              Continue
            </Button>
          ) : null}
          {step === 3 ? (
            <Button variant="primary" disabled={busy || installing} onClick={() => guard(() => p.onInstall(version))}>
              {busy ? "Preparing device..." : error || inst.phase === "failed" ? "Try again" : "Create device and install"}
            </Button>
          ) : null}
        </>
      }
    >
      {vz ? (
        <p className="mb-4 text-sm text-zinc-300">
          This Mac uses Apple’s Virtualization framework. Choose the latest compatible release or a local restore image (IPSW).
          Allow Screen Recording for vz-helper when prompted. After installation, finish Setup Assistant in the device window.
        </p>
      ) : (
        <ol className="mb-5 flex items-center gap-2 text-xs" aria-label="Setup steps">
          {STEPS.map((s, i) => (
            <li key={s} aria-current={i === step ? "step" : undefined} className="flex items-center gap-2">
              <span className={`flex h-5 w-5 items-center justify-center rounded-full text-[11px] font-semibold ${i < step ? "bg-emerald-500 text-white" : i === step ? "bg-sky-500 text-white" : "bg-zinc-800 text-zinc-400"}`}>{i + 1}</span>
              <span className={i === step ? "text-white" : "text-zinc-500"}>{s}</span>
              {i < STEPS.length - 1 ? <span className="h-px w-6 bg-zinc-700" /> : null}
            </li>
          ))}
        </ol>
      )}

      {p.setup.stub ? (
        <p data-testid="setup-stub" className="mb-4 rounded-md bg-amber-500/10 px-3 py-2 text-xs text-amber-300">
          {p.setup.stub}
        </p>
      ) : null}

      {step === 0 ? (
        <div className="space-y-3 text-sm text-zinc-300">
          <p>This runs real macOS in a window. It takes three things from you, once:</p>
          <ul className="list-disc space-y-1 pl-5">
            <li>The OSK key, which macOS checks for at boot.</li>
            <li>An acceleration choice. The default is fine for most computers.</li>
            <li>A macOS version to download from Apple and install.</li>
          </ul>
          <p className="text-zinc-400">macOS is downloaded from Apple, never bundled. Apple's licence allows macOS only on Apple-branded hardware: use this on a Mac, or accept that you are outside the licence on other hardware.</p>
        </div>
      ) : null}

      {step === 1 ? (
        <div className="space-y-3">
          <p className="text-sm text-zinc-300">Paste the OSK key. It is kept in this computer's keychain, never in a file, and you will not be asked again.</p>
          <Field label="OSK key" error={oskError} hint={`${OSK_LENGTH} characters`}>
            {(id) => <input id={id} type="password" autoComplete="off" spellCheck={false} className={inputClass} value={osk} onChange={(e) => setOsk(e.target.value)} />}
          </Field>
        </div>
      ) : null}

      {step === 2 ? (
        <fieldset className="space-y-2">
          <legend className="mb-2 text-sm text-zinc-300">How should macOS be accelerated?</legend>
          <p className="text-xs text-zinc-400">Changes to the accelerator take effect when the app next starts.</p>
          {ACCEL_CHOICES.filter((c) => !c.hosts || c.hosts.includes(p.info.host_os)).map((c) => (
            <label key={c.id} className={`flex cursor-pointer items-start gap-3 rounded-lg border p-3 ${accel === c.id ? "border-sky-500 bg-sky-500/5" : "border-zinc-800 hover:border-zinc-700"}`}>
              <input type="radio" name="accel" className="mt-1" checked={accel === c.id} onChange={() => setAccel(c.id)} />
              <span>
                <span className="flex items-center gap-2 text-sm font-medium text-white">
                  {c.title}
                  {c.hosts?.includes(p.info.host_os) ? <Badge tone="info">this computer</Badge> : null}
                </span>
                <span className="text-xs text-zinc-400">{c.text}</span>
              </span>
            </label>
          ))}
        </fieldset>
      ) : null}

      {step === 3 ? (
        <div className="space-y-4">
          {!installing ? (
            <Field label="macOS version">
              {(id) => (
                <select id={id} className={inputClass} disabled={busy} value={version} onChange={(e) => setVersion(e.target.value)}>
                  {versions.map((v) => (
                    <option key={v.version} value={v.version}>
                      macOS {v.version} {v.name}
                    </option>
                  ))}
                </select>
              )}
            </Field>
          ) : null}
          {inst.phase !== "done" ? (
            <div data-testid="install-state" data-phase={inst.phase}>
              <div className="mb-1 flex items-center justify-between text-sm">
                <span className="text-zinc-200">{inst.message}</span>
                <SetupBadge setup={p.setup} />
              </div>
              <ProgressBar percent={installing ? inst.percent : 0} label="Install progress" />
            </div>
          ) : null}
        </div>
      ) : null}

      {error ? (
        <p role="alert" className="mt-4 rounded-md bg-red-500/10 px-3 py-2 text-sm text-red-300">
          {error}
        </p>
      ) : null}
    </Modal>
  );
}

export function SetupBadge({ setup }: { setup: SetupStatus }) {
  if (setup.install.phase === "failed") return <Badge tone="bad">failed</Badge>;
  if (setup.state === "in_progress") return <Badge tone="info">in progress</Badge>;
  if (setup.state === "done") return <Badge tone="good">done</Badge>;
  return <Badge tone="warn">required</Badge>;
}
