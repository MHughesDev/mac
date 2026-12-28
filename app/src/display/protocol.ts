// The binary messages the Rust side sends on the display channel (src-tauri/src/display.rs). All integers are
// big-endian; the first byte is the kind.

export const KIND_SIZE = 1;
export const KIND_FRAME = 2;
export const KIND_CLIPBOARD = 3;
export const KIND_CLOSED = 4;
export const KIND_CURSOR = 5;
export const KIND_JPEG = 6;

export type DisplayMessage =
  | { kind: "jpeg"; bytes: Uint8Array }
  | { kind: "size"; width: number; height: number }
  | { kind: "frame"; x: number; y: number; w: number; h: number; rgba: Uint8ClampedArray }
  | { kind: "clipboard"; text: string }
  | { kind: "closed"; reason: string }
  /** The guest's pointer: `w * h` RGBA pixels with the hot spot on the pointer. 0x0 hides it. */
  | { kind: "cursor"; hotX: number; hotY: number; w: number; h: number; rgba: Uint8ClampedArray };

/** Turns what a channel delivers (an ArrayBuffer, or plain numbers if the transport fell back to JSON). */
export function toBytes(data: ArrayBuffer | ArrayBufferView | number[]): Uint8Array {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  return Uint8Array.from(data);
}

const text = new TextDecoder();

export function decode(data: ArrayBuffer | ArrayBufferView | number[]): DisplayMessage | null {
  const b = toBytes(data);
  if (b.length === 0) return null;
  const v = new DataView(b.buffer, b.byteOffset, b.byteLength);
  switch (b[0]) {
    case KIND_JPEG:
      if (b.length < 5 || b[1] !== 0xff || b[2] !== 0xd8) return null;
      return { kind: "jpeg", bytes: b.subarray(1) };
    case KIND_SIZE:
      if (b.length < 5) return null;
      return { kind: "size", width: v.getUint16(1), height: v.getUint16(3) };
    case KIND_FRAME: {
      if (b.length < 9) return null;
      const [x, y, w, h] = [v.getUint16(1), v.getUint16(3), v.getUint16(5), v.getUint16(7)];
      if (b.length < 9 + w * h * 4) return null;
      const rgba = new Uint8ClampedArray(b.buffer, b.byteOffset + 9, w * h * 4);
      return { kind: "frame", x, y, w, h, rgba };
    }
    case KIND_CURSOR: {
      if (b.length < 9) return null;
      const [hotX, hotY, w, h] = [v.getUint16(1), v.getUint16(3), v.getUint16(5), v.getUint16(7)];
      if (b.length < 9 + w * h * 4) return null;
      return { kind: "cursor", hotX, hotY, w, h, rgba: new Uint8ClampedArray(b.buffer, b.byteOffset + 9, w * h * 4) };
    }
    case KIND_CLIPBOARD:
      return { kind: "clipboard", text: text.decode(b.subarray(1)) };
    case KIND_CLOSED:
      return { kind: "closed", reason: text.decode(b.subarray(1)) };
    default:
      return null;
  }
}

/** The encoder, used by the fake core to speak the same protocol. */
export function encodeSize(width: number, height: number): Uint8Array {
  const b = new Uint8Array(5);
  const v = new DataView(b.buffer);
  b[0] = KIND_SIZE;
  v.setUint16(1, width);
  v.setUint16(3, height);
  return b;
}

export function encodeFrame(x: number, y: number, w: number, h: number, rgba: Uint8ClampedArray): Uint8Array {
  const b = new Uint8Array(9 + rgba.length);
  const v = new DataView(b.buffer);
  b[0] = KIND_FRAME;
  for (const [i, n] of [x, y, w, h].entries()) v.setUint16(1 + i * 2, n);
  b.set(rgba, 9);
  return b;
}

export function encodeCursor(hotX: number, hotY: number, w: number, h: number, rgba: Uint8ClampedArray): Uint8Array {
  const b = new Uint8Array(9 + rgba.length);
  const v = new DataView(b.buffer);
  b[0] = KIND_CURSOR;
  for (const [i, n] of [hotX, hotY, w, h].entries()) v.setUint16(1 + i * 2, n);
  b.set(rgba, 9);
  return b;
}

export function encodeText(kind: typeof KIND_CLIPBOARD | typeof KIND_CLOSED, s: string): Uint8Array {
  const body = new TextEncoder().encode(s);
  const b = new Uint8Array(1 + body.length);
  b[0] = kind;
  b.set(body, 1);
  return b;
}
