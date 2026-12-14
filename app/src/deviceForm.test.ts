import { describe, expect, it } from "vitest";
import type { DeviceSpec, Limits } from "./core";
import { copyName, formFromSpec, formatMemory, setResolution, specFromForm, validateForm, versionLabel, versionsUpTo } from "./deviceForm";

const limits: Limits = {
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

const spec: DeviceSpec = {
  name: "Work Mac",
  model: "iMacPro1,1",
  image: { kind: "recovery", version: "15" },
  cpus: 4,
  memory_mib: 8192,
  disk_gib: 80,
  display: { width: 1920, height: 1080, hidpi: false },
};

describe("the device form", () => {
  it("round-trips a spec and keeps what the form does not edit", () => {
    const f = formFromSpec(spec);
    expect(f).toMatchObject({ name: "Work Mac", version: "15", memoryGiB: 8, resolution: "1920x1080", hidpi: false });
    expect(specFromForm(f, spec)).toEqual(spec);
    const edited = specFromForm({ ...f, name: "  New  ", memoryGiB: 4.5, hidpi: true }, spec);
    expect(edited).toMatchObject({ name: "New", memory_mib: 4608, model: "iMacPro1,1" });
    expect(edited.display.hidpi).toBe(true);
  });

  it("recognises a custom resolution and presets", () => {
    const custom = formFromSpec({ ...spec, display: { width: 1000, height: 700, hidpi: false } });
    expect(custom.resolution).toBe("custom");
    expect(setResolution(custom, "2560x1440")).toMatchObject({ resolution: "2560x1440", width: 2560, height: 1440 });
    expect(setResolution(custom, "custom").width).toBe(1000);
  });

  it("can describe a disk image instead of a download", () => {
    const f = { ...formFromSpec(spec), imageKind: "disk" as const, diskPath: " /images/mac.qcow2 " };
    expect(specFromForm(f, spec).image).toEqual({ kind: "disk", path: "/images/mac.qcow2" });
    expect(validateForm({ ...f, diskPath: " " }, { limits }).diskPath).toBeDefined();
  });

  it("accepts a valid form and enforces each of the core's limits", () => {
    const ok = formFromSpec(spec);
    expect(validateForm(ok, { limits })).toEqual({});
    const errs = (patch: Partial<typeof ok>) => validateForm({ ...ok, ...patch }, { limits });
    expect(errs({ name: " " }).name).toBeDefined();
    expect(errs({ name: "x".repeat(65) }).name).toContain("64");
    expect(errs({ cpus: 0 }).cpus).toBeDefined();
    expect(errs({ cpus: 65 }).cpus).toBeDefined();
    expect(errs({ cpus: 2.5 }).cpus).toBeDefined();
    expect(errs({ cpus: Number.NaN }).cpus).toBeDefined();
    expect(errs({ memoryGiB: 1 }).memory).toContain("2 GiB");
    expect(errs({ memoryGiB: 513 }).memory).toBeDefined();
    expect(errs({ memoryGiB: 2 }).memory).toBeUndefined();
    expect(errs({ diskGiB: 31 }).disk).toBeDefined();
    expect(errs({ diskGiB: 4097 }).disk).toBeDefined();
    expect(errs({ width: 639 }).width).toBeDefined();
    expect(errs({ height: 8193 }).height).toBeDefined();
  });

  it("does not let an edit shrink the disk", () => {
    const f = formFromSpec(spec);
    const c = { limits, minDiskGiB: 80 };
    expect(validateForm({ ...f, diskGiB: 120 }, c)).toEqual({});
    expect(validateForm({ ...f, diskGiB: 60 }, c).disk).toContain("not shrink");
    // A device at the minimum has nothing to explain beyond the range.
    expect(validateForm({ ...f, diskGiB: 8 }, { limits, minDiskGiB: 32 }).disk).toContain("32");
  });

  it("offers only the macOS versions the backend runs", () => {
    expect(versionsUpTo(26).map((v) => v.version)).toEqual(["26", "15", "14", "13", "12"]);
    expect(versionsUpTo(15).map((v) => v.version)).toEqual(["15", "14", "13", "12"]);
    expect(versionsUpTo(null)).toHaveLength(5);
    expect(versionLabel("15")).toBe("macOS 15 Sequoia");
    expect(versionLabel("99")).toBe("macOS 99");
  });

  it("names copies and formats memory", () => {
    expect(copyName("Mac", ["Mac"], 64)).toBe("Mac copy");
    expect(copyName("Mac", ["Mac", "Mac copy"], 64)).toBe("Mac copy 2");
    expect(copyName("Mac", ["Mac copy", "Mac copy 2"], 64)).toBe("Mac copy 3");
    expect([...copyName("x".repeat(64), [], 64)].length).toBeLessThanOrEqual(64);
    expect(formatMemory(8192)).toBe("8 GiB");
    expect(formatMemory(4608)).toBe("4.5 GiB");
  });
});
