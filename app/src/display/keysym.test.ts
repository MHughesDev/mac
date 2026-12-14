import { describe, expect, it } from "vitest";
import { DEFAULT_MAPPING, guestModifier, hostKeyLabel, hostModifierOf, type KeyLike, keysymFor, keysymForCodePoint, KS } from "./keysym";

const ev = (code: string, key: string, mods: Partial<KeyLike> = {}): KeyLike => ({
  code,
  key,
  shiftKey: false,
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  ...mods,
});

describe("modifier mapping", () => {
  it("makes the Windows key Command and Alt Option by default", () => {
    expect(keysymFor(ev("MetaLeft", "Meta"), DEFAULT_MAPPING)).toBe(KS.Super_L);
    expect(keysymFor(ev("MetaRight", "Meta"), DEFAULT_MAPPING)).toBe(KS.Super_R);
    expect(keysymFor(ev("AltLeft", "Alt"), DEFAULT_MAPPING)).toBe(KS.Alt_L);
    expect(keysymFor(ev("ControlLeft", "Control"), DEFAULT_MAPPING)).toBe(KS.Control_L);
    expect(keysymFor(ev("ControlRight", "Control"), DEFAULT_MAPPING)).toBe(KS.Control_R);
  });

  it("follows a configured Command and Option, and Control is whatever is left", () => {
    const ctrlIsCmd = { cmdKey: "ctrl", optionKey: "alt" } as const;
    expect(keysymFor(ev("ControlLeft", "Control"), ctrlIsCmd)).toBe(KS.Super_L);
    expect(keysymFor(ev("MetaLeft", "Meta"), ctrlIsCmd)).toBe(KS.Control_L);
    expect(guestModifier("meta", ctrlIsCmd)).toBe("control");
    const physical = { cmdKey: "alt", optionKey: "meta" } as const;
    expect(keysymFor(ev("AltRight", "Alt"), physical)).toBe(KS.Super_R);
    expect(keysymFor(ev("MetaLeft", "Meta"), physical)).toBe(KS.Alt_L);
    expect(keysymFor(ev("ControlLeft", "Control"), physical)).toBe(KS.Control_L);
  });

  it("knows which codes are modifiers", () => {
    expect(hostModifierOf("OSLeft")).toBe("meta");
    expect(hostModifierOf("KeyA")).toBeNull();
    expect(hostModifierOf("ShiftLeft")).toBeNull();
  });

  it("names the host keys for the platform", () => {
    expect(hostKeyLabel("meta", "windows")).toBe("Windows key");
    expect(hostKeyLabel("meta", "linux")).toBe("Super");
    expect(hostKeyLabel("meta", "macos")).toBe("Command");
    expect(hostKeyLabel("alt", "macos")).toBe("Option");
    expect(hostKeyLabel("alt", "windows")).toBe("Alt");
  });
});

describe("keysymFor", () => {
  it("sends printable characters by what they type", () => {
    expect(keysymFor(ev("KeyA", "a"), DEFAULT_MAPPING)).toBe(0x61);
    expect(keysymFor(ev("KeyA", "A", { shiftKey: true }), DEFAULT_MAPPING)).toBe(0x41);
    expect(keysymFor(ev("Digit1", "!", { shiftKey: true }), DEFAULT_MAPPING)).toBe(0x21);
    expect(keysymFor(ev("Quote", "é"), DEFAULT_MAPPING)).toBe(0xe9);
    expect(keysymFor(ev("KeyE", "€"), DEFAULT_MAPPING)).toBe(0x01000000 + 0x20ac);
    expect(keysymFor(ev("KeyE", "\u{1f600}"), DEFAULT_MAPPING)).toBe(0x01000000 + 0x1f600);
  });

  it("sends the physical key's US character while a modifier is held", () => {
    // Option+A on a Mac host types "a-ring": the guest must see Option and "a".
    expect(keysymFor(ev("KeyA", "å", { altKey: true }), DEFAULT_MAPPING)).toBe(0x61);
    expect(keysymFor(ev("KeyC", "c", { metaKey: true }), DEFAULT_MAPPING)).toBe(0x63);
    expect(keysymFor(ev("KeyC", "C", { ctrlKey: true, shiftKey: true }), DEFAULT_MAPPING)).toBe(0x43);
    expect(keysymFor(ev("Digit2", "@", { ctrlKey: true, shiftKey: true }), DEFAULT_MAPPING)).toBe(0x40);
  });

  it("maps editing, navigation, function and keypad keys", () => {
    const k = (code: string) => keysymFor(ev(code, code), DEFAULT_MAPPING);
    expect(k("Enter")).toBe(0xff0d);
    expect(k("Backspace")).toBe(0xff08);
    expect(k("Escape")).toBe(0xff1b);
    expect(k("ArrowLeft")).toBe(0xff51);
    expect(k("ArrowDown")).toBe(0xff54);
    expect(k("F1")).toBe(0xffbe);
    expect(k("F12")).toBe(0xffc9);
    expect(k("Numpad5")).toBe(0xffb5);
    expect(k("NumpadAdd")).toBe(0xffab);
    expect(k("ShiftRight")).toBe(KS.Shift_R);
  });

  it("falls back to the physical key for dead keys and ignores the unknown", () => {
    expect(keysymFor(ev("KeyE", "Dead"), DEFAULT_MAPPING)).toBe(0x65);
    expect(keysymFor(ev("IntlBackslash", "Unidentified"), DEFAULT_MAPPING)).toBeNull();
    expect(keysymFor(ev("MediaPlayPause", "MediaPlayPause"), DEFAULT_MAPPING)).toBeNull();
  });

  it("puts code points outside Latin-1 in the Unicode keysym range", () => {
    expect(keysymForCodePoint(0x41)).toBe(0x41);
    expect(keysymForCodePoint(0xff)).toBe(0xff);
    expect(keysymForCodePoint(0x100)).toBe(0x01000100);
  });
});
