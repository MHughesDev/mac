// Keyboard capture: which keys are down, the release chord, and the key events to send.
//
// A pure state machine so it can be tested without a browser: feed it `keydown` and `keyup` and it says what to
// send to the guest. While captured every key goes to the guest and none to the host; the release chord gives the
// keyboard back (and lifts every key still held in the guest, so none sticks).

import { hostModifierOf, type KeyLike, type KeyMapping, keysymFor } from "./keysym";

export type KeyAction = { type: "key"; keysym: number; down: boolean } | { type: "release" };

export type ReleaseChord = "ctrl+alt" | "ctrl+shift+alt";

export class KeyboardCapture {
  captured = false;
  /** Keys held, by physical code, with the keysym that went down (so the release matches). */
  private pressed = new Map<string, number>();

  constructor(
    public mapping: KeyMapping,
    public chord: ReleaseChord = "ctrl+alt",
  ) {}

  /** Starts sending keys to the guest. */
  capture(): void {
    this.captured = true;
  }

  /** Gives the keyboard back; returns the key-ups needed to leave no key held in the guest. */
  release(): KeyAction[] {
    const ups: KeyAction[] = [...this.pressed.values()].map((keysym) => ({
      type: "key",
      keysym,
      down: false,
    }));
    this.pressed.clear();
    this.captured = false;
    return ups;
  }

  private chordHeld(): boolean {
    const held = (...codes: string[]) => codes.some((c) => this.pressed.has(c));
    // Left Alt only: AltGr (Right Alt, sent with a phantom Control on Windows) must stay typable.
    const base = held("ControlLeft", "ControlRight") && held("AltLeft");
    return this.chord === "ctrl+alt" ? base : base && held("ShiftLeft", "ShiftRight");
  }

  /** A key went down. Returns what to send; empty when not captured (the host keeps the key). */
  keyDown(e: KeyLike): KeyAction[] {
    if (!this.captured) return [];
    const keysym = keysymFor(e, this.mapping);
    if (keysym === null) return [];
    const wasDown = this.pressed.has(e.code);
    // The first press of a key that has no chord role. Auto-repeat resends the same keysym, which is what a
    // real keyboard does.
    this.pressed.set(e.code, this.pressed.get(e.code) ?? keysym);
    const chordKey = hostModifierOf(e.code) !== null || e.code.startsWith("Shift");
    if (!wasDown && chordKey && this.chordHeld()) {
      // The chord completes on this key: lift the others, and do not send this one.
      this.pressed.delete(e.code);
      return [...this.release(), { type: "release" }];
    }
    return [{ type: "key", keysym: this.pressed.get(e.code) ?? keysym, down: true }];
  }

  /** A key went up. Sends the release for the keysym that went down. */
  keyUp(e: KeyLike): KeyAction[] {
    const keysym = this.pressed.get(e.code);
    if (keysym === undefined) return [];
    this.pressed.delete(e.code);
    return [{ type: "key", keysym, down: false }];
  }

  /** Whether the host should be stopped from acting on this key (while captured, always). */
  swallows(): boolean {
    return this.captured;
  }
}
