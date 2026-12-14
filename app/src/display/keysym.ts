// Host keys to X11 keysyms (what RFB sends), with a Mac keyboard on a PC: which host key is the guest's Command,
// which its Option, and which its Control.
//
// macOS under QEMU reads Left GUI (Super_L) as Command and Alt_L as Option, so those are the keysyms to send.

import type { HostModifier } from "../core";

export const KS = {
  Shift_L: 0xffe1,
  Shift_R: 0xffe2,
  Control_L: 0xffe3,
  Control_R: 0xffe4,
  Caps_Lock: 0xffe5,
  Alt_L: 0xffe9,
  Alt_R: 0xffea,
  Super_L: 0xffeb,
  Super_R: 0xffec,
} as const;

/** The keys on a Mac keyboard that modify. */
export type GuestModifier = "control" | "option" | "command";

export interface KeyMapping {
  /** The host key that acts as Command. */
  cmdKey: HostModifier;
  /** The host key that acts as Option. */
  optionKey: HostModifier;
}

/** The mapping for macOS hosts and the default elsewhere: the Windows key is Command, Alt is Option. */
export const DEFAULT_MAPPING: KeyMapping = { cmdKey: "meta", optionKey: "alt" };

/** What a host modifier does in the guest: Command and Option as configured, and the third is Control. */
export function guestModifier(host: HostModifier, m: KeyMapping): GuestModifier {
  if (host === m.cmdKey) return "command";
  if (host === m.optionKey) return "option";
  return "control";
}

const GUEST_KEYSYM: Record<GuestModifier, [number, number]> = {
  control: [KS.Control_L, KS.Control_R],
  option: [KS.Alt_L, KS.Alt_R],
  command: [KS.Super_L, KS.Super_R],
};

const HOST_MODIFIER_CODES: Record<string, [HostModifier, 0 | 1]> = {
  ControlLeft: ["ctrl", 0],
  ControlRight: ["ctrl", 1],
  AltLeft: ["alt", 0],
  AltRight: ["alt", 1],
  MetaLeft: ["meta", 0],
  MetaRight: ["meta", 1],
  OSLeft: ["meta", 0],
  OSRight: ["meta", 1],
};

const FIXED: Record<string, number> = {
  ShiftLeft: KS.Shift_L,
  ShiftRight: KS.Shift_R,
  CapsLock: KS.Caps_Lock,
  Backspace: 0xff08,
  Tab: 0xff09,
  Enter: 0xff0d,
  NumpadEnter: 0xff8d,
  Escape: 0xff1b,
  Delete: 0xffff,
  Insert: 0xff63,
  Home: 0xff50,
  End: 0xff57,
  PageUp: 0xff55,
  PageDown: 0xff56,
  ArrowLeft: 0xff51,
  ArrowUp: 0xff52,
  ArrowRight: 0xff53,
  ArrowDown: 0xff54,
  ContextMenu: 0xff67,
  PrintScreen: 0xff61,
  Pause: 0xff13,
  ScrollLock: 0xff14,
  NumLock: 0xff7f,
  NumpadDecimal: 0xffae,
  NumpadAdd: 0xffab,
  NumpadSubtract: 0xffad,
  NumpadMultiply: 0xffaa,
  NumpadDivide: 0xffaf,
  NumpadEqual: 0xffbd,
};
for (let n = 0; n <= 9; n++) FIXED[`Numpad${n}`] = 0xffb0 + n;
for (let n = 1; n <= 24; n++) FIXED[`F${n}`] = 0xffbd + n;

/** The US-layout character a physical key makes: used when a modifier would change what the layout types. */
function usChar(code: string, shift: boolean): number | null {
  let m = /^Key([A-Z])$/.exec(code);
  if (m?.[1]) return (shift ? m[1] : m[1].toLowerCase()).charCodeAt(0);
  m = /^Digit([0-9])$/.exec(code);
  if (m?.[1]) {
    return shift ? ")!@#$%^&*(".charCodeAt(Number(m[1])) : m[1].charCodeAt(0);
  }
  const plain: Record<string, [string, string]> = {
    Space: [" ", " "],
    Minus: ["-", "_"],
    Equal: ["=", "+"],
    BracketLeft: ["[", "{"],
    BracketRight: ["]", "}"],
    Backslash: ["\\", "|"],
    Semicolon: [";", ":"],
    Quote: ["'", '"'],
    Backquote: ["`", "~"],
    Comma: [",", "<"],
    Period: [".", ">"],
    Slash: ["/", "?"],
  };
  const pair = plain[code];
  return pair ? pair[shift ? 1 : 0].charCodeAt(0) : null;
}

/** The keysym for a Unicode code point: Latin-1 as is, anything else in the 0x01000000 range. */
export function keysymForCodePoint(cp: number): number {
  if ((cp >= 0x20 && cp <= 0x7e) || (cp >= 0xa0 && cp <= 0xff)) return cp;
  return 0x01000000 + cp;
}

export interface KeyLike {
  code: string;
  key: string;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}

/** Whether `code` is a modifier on the host (Ctrl, Alt or Win/Super/Command), and which one. */
export function hostModifierOf(code: string): HostModifier | null {
  return HOST_MODIFIER_CODES[code]?.[0] ?? null;
}

/** The keysym to send for this key event, or `null` for a key with no meaning in the guest. */
export function keysymFor(e: KeyLike, m: KeyMapping): number | null {
  const mod = HOST_MODIFIER_CODES[e.code];
  if (mod) return GUEST_KEYSYM[guestModifier(mod[0], m)][mod[1]];
  // AltGr reports as AltRight on most platforms; Windows also sends a phantom Control with it, which is harmless.
  const fixed = FIXED[e.code];
  if (fixed !== undefined) return fixed;
  // With a command-style modifier held, the layout's character is the wrong one to send (Option+A is "å" on a Mac
  // host): send the physical key's US character and let the guest's own layout interpret it with the modifier.
  if (e.ctrlKey || e.altKey || e.metaKey) {
    const us = usChar(e.code, e.shiftKey);
    if (us !== null) return keysymForCodePoint(us);
  }
  const cp = e.key.length > 0 ? e.key.codePointAt(0) : undefined;
  if (cp !== undefined && [...e.key].length === 1) return keysymForCodePoint(cp);
  // Dead keys and the like: fall back to the physical key.
  const us = usChar(e.code, e.shiftKey);
  return us === null ? null : keysymForCodePoint(us);
}

/** The label for a host key in the settings, on this host. */
export function hostKeyLabel(k: HostModifier, hostOs: string): string {
  if (k === "ctrl") return "Ctrl";
  if (k === "alt") return hostOs === "macos" ? "Option" : "Alt";
  return hostOs === "windows" ? "Windows key" : hostOs === "macos" ? "Command" : "Super";
}
