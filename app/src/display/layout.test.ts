import { describe, expect, it } from "vitest";
import { computeLayout, cursorBox, pointerToGuest, rfbButtons, wheelButton } from "./layout";

const base = { fbW: 1920, fbH: 1080, boxW: 960, boxH: 800, dpr: 1 };

describe("computeLayout", () => {
  it("fits the screen into the space, keeping the shape", () => {
    const l = computeLayout({ ...base, zoom: "fit" });
    expect(l).toMatchObject({ cssW: 960, cssH: 540, scale: 0.5, magnified: false });
  });

  it("fits by height when the space is wide and short", () => {
    const l = computeLayout({ ...base, boxW: 4000, boxH: 540, zoom: "fit" });
    expect(l.cssH).toBe(540);
    expect(l.cssW).toBe(960);
  });

  it("scales up a small screen to fill the space, with hard pixel edges", () => {
    const l = computeLayout({ ...base, fbW: 640, fbH: 400, boxW: 1280, boxH: 800, zoom: "fit" });
    expect(l).toMatchObject({ cssW: 1280, cssH: 800, magnified: true });
  });

  it("makes 100% one guest pixel per device pixel, whatever the pixel ratio", () => {
    expect(computeLayout({ ...base, zoom: 100 })).toMatchObject({ cssW: 1920, cssH: 1080 });
    const hidpi = computeLayout({ ...base, dpr: 2, zoom: 100 });
    expect(hidpi).toMatchObject({ cssW: 960, cssH: 540, scale: 0.5, magnified: false });
    expect(computeLayout({ ...base, dpr: 2, zoom: 200 })).toMatchObject({ cssW: 1920, magnified: true });
    expect(computeLayout({ ...base, dpr: 1.5, zoom: 50 }).cssW).toBe(640);
  });

  it("gives nothing for an empty screen or space", () => {
    expect(computeLayout({ ...base, fbW: 0, zoom: "fit" }).cssW).toBe(0);
    expect(computeLayout({ ...base, boxW: 0, zoom: 100 }).cssH).toBe(0);
  });
});

describe("pointerToGuest", () => {
  const rect = { left: 100, top: 50, width: 960, height: 540 };
  const at = (clientX: number, clientY: number) => pointerToGuest({ clientX, clientY, rect, fbW: 1920, fbH: 1080 });

  it("scales a position on the canvas to guest pixels", () => {
    expect(at(100, 50)).toEqual({ x: 0, y: 0 });
    expect(at(580, 320)).toEqual({ x: 960, y: 540 });
    expect(at(1059, 589)).toEqual({ x: 1918, y: 1078 });
  });

  it("clamps outside the canvas to the edge", () => {
    expect(at(-50, 9999)).toEqual({ x: 0, y: 1079 });
    expect(at(5000, -5)).toEqual({ x: 1919, y: 0 });
  });

  it("returns null without a size", () => {
    expect(pointerToGuest({ clientX: 1, clientY: 1, rect: { ...rect, width: 0 }, fbW: 10, fbH: 10 })).toBeNull();
    expect(pointerToGuest({ clientX: 1, clientY: 1, rect, fbW: 0, fbH: 10 })).toBeNull();
  });
});

describe("buttons", () => {
  it("swaps the browser's right and middle bits for RFB's", () => {
    expect(rfbButtons(1)).toBe(1); // left
    expect(rfbButtons(2)).toBe(4); // browser right -> RFB right
    expect(rfbButtons(4)).toBe(2); // browser middle -> RFB middle
    expect(rfbButtons(1 | 2 | 4)).toBe(7);
    expect(rfbButtons(0)).toBe(0);
  });

  it("maps the wheel to RFB buttons 4 and 5", () => {
    expect(wheelButton(-120)).toBe(8);
    expect(wheelButton(120)).toBe(16);
    expect(wheelButton(0)).toBe(0);
  });
});

describe("cursorBox", () => {
  it("puts the hot spot on the pointer and scales with the screen", () => {
    expect(cursorBox({ x: 100, y: 50, hotX: 4, hotY: 2, w: 16, h: 24, scale: 1 })).toEqual({ left: 96, top: 48, width: 16, height: 24 });
    expect(cursorBox({ x: 100, y: 50, hotX: 4, hotY: 2, w: 16, h: 24, scale: 0.5 })).toEqual({ left: 48, top: 24, width: 8, height: 12 });
  });
});
