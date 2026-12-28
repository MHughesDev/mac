import { describe, expect, it } from "vitest";
import { decode, encodeCursor, encodeFrame, encodeSize, encodeText, KIND_CLIPBOARD, KIND_CLOSED, toBytes } from "./protocol";

describe("display protocol", () => {
  it("preserves JPEG bytes from the native display and rejects malformed headers", () => {
    const data = Uint8Array.from([42, 6, 255, 216, 255, 217]);
    expect(decode(data.subarray(1))).toEqual({ kind: "jpeg", bytes: data.subarray(2) });
    expect(decode([6, 255, 216])).toBeNull();
    expect(decode([6, 0, 0, 1, 2])).toBeNull();
  });
  it("decodes the layout the Rust side writes", () => {
    // The same bytes src-tauri/src/display.rs asserts in its tests.
    expect(decode(new Uint8Array([1, 1, 2, 3, 4]))).toEqual({ kind: "size", width: 0x0102, height: 0x0304 });
    const m = decode(new Uint8Array([2, 0, 1, 0, 2, 0, 1, 0, 2, 9, 9, 9, 9, 9, 9, 9, 9]));
    expect(m).toMatchObject({ kind: "frame", x: 1, y: 2, w: 1, h: 2 });
    expect(m?.kind === "frame" && [...m.rgba]).toEqual(Array(8).fill(9));
    expect(decode(new Uint8Array([3, 0xc3, 0xa9]))).toEqual({ kind: "clipboard", text: "é" });
    expect(decode(new Uint8Array([4, 98, 121, 101]))).toEqual({ kind: "closed", reason: "bye" });
  });

  it("decodes the cursor message the Rust side writes", () => {
    // The same bytes src-tauri/src/display.rs asserts in its tests.
    const m = decode(new Uint8Array([5, 0, 1, 0, 2, 0, 1, 0, 1, 9, 8, 7, 255]));
    expect(m).toMatchObject({ kind: "cursor", hotX: 1, hotY: 2, w: 1, h: 1 });
    expect(m?.kind === "cursor" && [...m.rgba]).toEqual([9, 8, 7, 255]);
    // 0x0 hides the pointer.
    expect(decode(encodeCursor(0, 0, 0, 0, new Uint8ClampedArray(0)))).toMatchObject({ kind: "cursor", w: 0, h: 0 });
    expect(decode(new Uint8Array([5, 0, 0, 0, 0, 0, 2, 0, 2, 1, 2, 3]))).toBeNull(); // 2x2 needs 16 bytes
  });

  it("round-trips through the encoders", () => {
    expect(decode(encodeSize(1920, 1080))).toEqual({ kind: "size", width: 1920, height: 1080 });
    const rgba = new Uint8ClampedArray([1, 2, 3, 255, 4, 5, 6, 255]);
    const f = decode(encodeFrame(10, 20, 2, 1, rgba));
    expect(f).toMatchObject({ kind: "frame", x: 10, y: 20, w: 2, h: 1 });
    expect(f?.kind === "frame" && [...f.rgba]).toEqual([...rgba]);
    expect(decode(encodeText(KIND_CLIPBOARD, "copy \u{1f600}"))).toEqual({ kind: "clipboard", text: "copy \u{1f600}" });
    expect(decode(encodeText(KIND_CLOSED, ""))).toEqual({ kind: "closed", reason: "" });
  });

  it("refuses short or unknown messages instead of reading past the end", () => {
    expect(decode(new Uint8Array([]))).toBeNull();
    expect(decode(new Uint8Array([1, 0, 1]))).toBeNull();
    expect(decode(new Uint8Array([2, 0, 0, 0, 0, 0, 2, 0, 2, 1, 2, 3]))).toBeNull(); // 2x2 needs 16 bytes
    expect(decode(new Uint8Array([9, 1, 2]))).toBeNull();
  });

  it("accepts an ArrayBuffer, a view with an offset, or plain numbers", () => {
    const bytes = encodeSize(3, 4);
    expect(decode(bytes.buffer as ArrayBuffer)).toEqual({ kind: "size", width: 3, height: 4 });
    const padded = new Uint8Array(bytes.length + 3);
    padded.set(bytes, 3);
    expect(decode(padded.subarray(3))).toEqual({ kind: "size", width: 3, height: 4 });
    expect(decode([...bytes])).toEqual({ kind: "size", width: 3, height: 4 });
    expect(toBytes([1, 2]).length).toBe(2);
  });
});
