import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useState } from "react";
import type { AppInfo, Device, DeviceSpec } from "../core";
import {
  type DeviceForm,
  formFromSpec,
  modelLabel,
  RESOLUTIONS,
  resolutionKey,
  setResolution,
  specFromForm,
  validateForm,
} from "../deviceForm";
import { Badge, Button, Field, inputClass, Modal } from "./ui";

export interface DeviceEditorProps {
  info: AppInfo;
  /** The device being edited, or null to create. */
  device: Device | null;
  onSubmit: (spec: DeviceSpec) => Promise<void>;
  onClose: () => void;
}

export function DeviceEditor({ info, device, onSubmit, onClose }: DeviceEditorProps) {
  const editing = device !== null;
  const base = device?.spec ?? info.default_spec;
  const [form, setForm] = useState<DeviceForm>(() => formFromSpec({ ...base, name: editing ? base.name : "" }));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [touched, setTouched] = useState(false);
  const versions = info.macos_versions;
  const errors = validateForm(form, { limits: info.limits, minDiskGiB: editing ? base.disk_gib : undefined });
  const invalid = Object.keys(errors).length > 0;
  const show = (k: keyof typeof errors) => (touched ? errors[k] : undefined);
  // Errors show once the person has changed something, or tried to save.
  const set = <K extends keyof DeviceForm>(k: K, v: DeviceForm[K]) => {
    setTouched(true);
    setForm((f) => ({ ...f, [k]: v }));
  };
  const num = (v: string) => (v === "" ? Number.NaN : Number(v));
  const l = info.limits;

  const submit = async () => {
    setTouched(true);
    if (invalid || saving) return;
    setSaving(true);
    setError(null);
    try {
      await onSubmit(specFromForm(form, base));
    } catch (e) {
      setError(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
      setSaving(false);
    }
  };

  const pickDisk = async () => {
    const chosen = await openDialog({ multiple: false, title: "Choose a disk image" });
    if (typeof chosen === "string") set("diskPath", chosen);
  };

  return (
    <Modal
      title={editing ? `Edit ${base.name}` : "Create a device"}
      wide
      onClose={saving ? undefined : onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose} disabled={saving}>
            Cancel
          </Button>
          <Button variant="primary" disabled={saving || (touched && invalid)} onClick={submit}>
            {saving ? (editing ? "Saving..." : "Preparing device...") : editing ? "Save changes" : "Create device"}
          </Button>
        </>
      }
    >
      <form
        className="grid grid-cols-2 gap-x-4 gap-y-3"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <div className="col-span-2">
          <Field label="Name" error={show("name")}>
            {(id) => <input id={id} className={inputClass} value={form.name} maxLength={l.name_max_chars * 2} onChange={(e) => set("name", e.target.value)} />}
          </Field>
        </div>

        {info.models.length > 1 ? (
          <div className="col-span-2">
          <Field label="Mac model" hint="The Mac the guest believes it is running on.">
            {(id) => (
              <select id={id} className={inputClass} value={form.model} onChange={(e) => set("model", e.target.value)}>
                {!info.models.some((m) => m.id === form.model) ? <option value={form.model}>{form.model}</option> : null}
                {info.models.map((m) => (
                  <option key={m.id} value={m.id}>
                    {modelLabel(m.id, info.models)}
                  </option>
                ))}
              </select>
            )}
          </Field>
          </div>
        ) : null}

        {editing ? (
          <div className="col-span-2 text-sm text-zinc-400">
            {base.image.kind === "recovery" ? `Installs macOS ${base.image.version}` : `Boots ${base.image.path}`}. The macOS image cannot change after the device is made.
          </div>
        ) : (
          <>
            <Field label="Operating system" hint={info.max_macos_major ? `Intel Macs end at macOS ${info.max_macos_major}, so that is the newest this host runs.` : undefined}>
              {(id) => (
                <select id={id} className={inputClass} value={form.imageKind === "disk" ? "disk" : form.version} onChange={(e) => (e.target.value === "disk" ? set("imageKind", "disk") : setForm((f) => ({ ...f, imageKind: "recovery", version: e.target.value })))}>
                  {versions.map((v) => (
                    <option key={v.version} value={v.version}>
                      macOS {v.version} {v.name}
                    </option>
                  ))}
                  {info.backend === "qemu" ? <option value="disk">Use an existing disk image...</option> : null}
                </select>
              )}
            </Field>
            {form.imageKind === "disk" ? (
              <Field label="Disk image" error={show("diskPath")}>
                {(id) => (
                  <div className="flex gap-2">
                    <input id={id} className={inputClass} value={form.diskPath} onChange={(e) => set("diskPath", e.target.value)} />
                    <Button onClick={pickDisk}>Browse...</Button>
                  </div>
                )}
              </Field>
            ) : (
              <div />
            )}
          </>
        )}

        <Field label="CPUs" error={show("cpus")} hint={`${l.cpus_min} to ${l.cpus_max}. This computer has ${info.host_cpus}; more than that is clamped at start.`}>
          {(id) => <input id={id} type="number" className={inputClass} value={Number.isNaN(form.cpus) ? "" : form.cpus} onChange={(e) => set("cpus", num(e.target.value))} />}
        </Field>
        <Field label="Memory (GiB)" error={show("memory")} hint="macOS needs at least 2 GiB; 8 or more is comfortable.">
          {(id) => <input id={id} type="number" step="0.5" className={inputClass} value={Number.isNaN(form.memoryGiB) ? "" : form.memoryGiB} onChange={(e) => set("memoryGiB", num(e.target.value))} />}
        </Field>
        <Field label="Disk (GiB)" error={show("disk")} hint={editing ? "The disk can grow, never shrink." : `${l.disk_gib_min} to ${l.disk_gib_max}. Sparse: it uses space as the guest fills it.`}>
          {(id) => <input id={id} type="number" className={inputClass} value={Number.isNaN(form.diskGiB) ? "" : form.diskGiB} onChange={(e) => set("diskGiB", num(e.target.value))} />}
        </Field>
        <Field label="Resolution">
          {(id) => (
            <select id={id} className={inputClass} value={form.resolution} onChange={(e) => setForm((f) => setResolution(f, e.target.value))}>
              {RESOLUTIONS.map((r) => (
                <option key={r.label} value={resolutionKey(r.width, r.height)}>
                  {r.label}
                </option>
              ))}
              <option value="custom">Custom...</option>
            </select>
          )}
        </Field>
        {form.resolution === "custom" ? (
          <>
            <Field label="Width (px)" error={show("width")}>
              {(id) => <input id={id} type="number" className={inputClass} value={Number.isNaN(form.width) ? "" : form.width} onChange={(e) => set("width", num(e.target.value))} />}
            </Field>
            <Field label="Height (px)" error={show("height")}>
              {(id) => <input id={id} type="number" className={inputClass} value={Number.isNaN(form.height) ? "" : form.height} onChange={(e) => set("height", num(e.target.value))} />}
            </Field>
          </>
        ) : null}
        <label className="col-span-2 flex items-center gap-2 text-sm">
          <input type="checkbox" checked={form.hidpi} onChange={(e) => set("hidpi", e.target.checked)} />
          Retina (HiDPI): macOS draws at twice the resolution <Badge>2x</Badge>
        </label>
        {error ? (
          <p role="alert" className="col-span-2 rounded-md bg-red-500/10 px-3 py-2 text-sm text-red-300">
            {error}
          </p>
        ) : null}
        {/* Enter in a field submits. */}
        <button type="submit" hidden />
      </form>
    </Modal>
  );
}
