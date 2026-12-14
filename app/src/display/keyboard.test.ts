import { describe, expect, it } from "vitest";
import { KeyboardCapture } from "./keyboard";
import { DEFAULT_MAPPING, type KeyLike, KS } from "./keysym";

const ev = (code: string, key = code, mods: Partial<KeyLike> = {}): KeyLike => ({
  code,
  key,
  shiftKey: false,
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  ...mods,
});

const down = (keysym: number) => ({ type: "key", keysym, down: true });
const up = (keysym: number) => ({ type: "key", keysym, down: false });

describe("KeyboardCapture", () => {
  it("sends nothing until captured, and leaves the key to the host", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    expect(kb.keyDown(ev("KeyA", "a"))).toEqual([]);
    expect(kb.swallows()).toBe(false);
    kb.capture();
    expect(kb.swallows()).toBe(true);
    expect(kb.keyDown(ev("KeyA", "a"))).toEqual([down(0x61)]);
    expect(kb.keyUp(ev("KeyA", "a"))).toEqual([up(0x61)]);
  });

  it("releases the keysym that went down, even if the layout changed meanwhile", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    kb.keyDown(ev("KeyA", "a"));
    // Shift was let go first, so the up event's key is "a"; the guest still gets the up for what went down.
    expect(kb.keyDown(ev("KeyB", "B", { shiftKey: true }))).toEqual([down(0x42)]);
    expect(kb.keyUp(ev("KeyB", "b"))).toEqual([up(0x42)]);
    expect(kb.keyUp(ev("KeyA", "A"))).toEqual([up(0x61)]);
    expect(kb.keyUp(ev("KeyA", "a"))).toEqual([]);
  });

  it("sends Command shortcuts as Super plus the key", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    expect(kb.keyDown(ev("MetaLeft", "Meta", { metaKey: true }))).toEqual([down(KS.Super_L)]);
    expect(kb.keyDown(ev("KeyC", "c", { metaKey: true }))).toEqual([down(0x63)]);
  });

  it("releases on Ctrl+Alt, lifts held keys, and does not send the chord's last key", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    expect(kb.keyDown(ev("KeyA", "a"))).toEqual([down(0x61)]);
    expect(kb.keyDown(ev("ControlLeft", "Control", { ctrlKey: true }))).toEqual([down(KS.Control_L)]);
    const out = kb.keyDown(ev("AltLeft", "Alt", { ctrlKey: true, altKey: true }));
    expect(out).toContainEqual(up(0x61));
    expect(out).toContainEqual(up(KS.Control_L));
    expect(out).not.toContainEqual(down(KS.Alt_L));
    expect(out[out.length - 1]).toEqual({ type: "release" });
    expect(kb.captured).toBe(false);
    // The keys still being physically held produce nothing afterwards.
    expect(kb.keyUp(ev("AltLeft", "Alt"))).toEqual([]);
    expect(kb.keyUp(ev("ControlLeft", "Control"))).toEqual([]);
  });

  it("works whichever chord key comes last", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    kb.keyDown(ev("AltLeft", "Alt", { altKey: true }));
    const out = kb.keyDown(ev("ControlRight", "Control", { altKey: true, ctrlKey: true }));
    expect(out[out.length - 1]).toEqual({ type: "release" });
  });

  it("keeps AltGr typable: Right Alt with Control does not release", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    kb.keyDown(ev("ControlLeft", "Control", { ctrlKey: true }));
    const out = kb.keyDown(ev("AltRight", "AltGraph", { ctrlKey: true, altKey: true }));
    expect(out).toEqual([down(KS.Alt_R)]);
    expect(kb.captured).toBe(true);
  });

  it("the three-key chord needs Shift too", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING, "ctrl+shift+alt");
    kb.capture();
    kb.keyDown(ev("ControlLeft", "Control"));
    expect(kb.keyDown(ev("AltLeft", "Alt"))).toEqual([down(KS.Alt_L)]);
    const out = kb.keyDown(ev("ShiftLeft", "Shift"));
    expect(out[out.length - 1]).toEqual({ type: "release" });
    expect(kb.captured).toBe(false);
  });

  it("release() lifts everything held, once", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    kb.keyDown(ev("ShiftLeft", "Shift"));
    kb.keyDown(ev("KeyZ", "Z", { shiftKey: true }));
    const ups = kb.release();
    expect(ups).toHaveLength(2);
    expect(ups).toContainEqual(up(KS.Shift_L));
    expect(ups).toContainEqual(up(0x5a));
    expect(kb.release()).toEqual([]);
  });

  it("auto-repeat resends the same key", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    kb.keyDown(ev("KeyA", "a"));
    expect(kb.keyDown(ev("KeyA", "a"))).toEqual([down(0x61)]);
  });

  it("uses the configured mapping at the time of the press", () => {
    const kb = new KeyboardCapture(DEFAULT_MAPPING);
    kb.capture();
    kb.mapping = { cmdKey: "ctrl", optionKey: "alt" };
    expect(kb.keyDown(ev("ControlLeft", "Control"))).toEqual([down(KS.Super_L)]);
  });
});
