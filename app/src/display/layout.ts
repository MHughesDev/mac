// How the guest's screen sits in the window: the size of the canvas, and where a mouse position lands on the
// guest's pixels.

/** `fit` scales the screen to the space; a number is a percent of native, 100 meaning one guest pixel per device pixel. */
export type Zoom = "fit" | number;

export const ZOOMS: Zoom[] = ["fit", 50, 75, 100, 150, 200];

/** All dimensions here are physical pixels. Leave space for the window frame,
 * app controls, dock and menu bar. Preserve the origin unless it would cut off
 * the resized window, including on a monitor to the left of the primary one. */
export function sizeToGuest(
  guest: { width: number; height: number },
  frame: { width: number; height: number },
  controls: { width: number; height: number },
  work: { x: number; y: number; width: number; height: number },
  origin: { x: number; y: number },
  scale: number,
) {
  const maxWidth = work.width - frame.width;
  const maxHeight = work.height - frame.height;
  // Match the app's minimum client size in tauri.conf.json.
  const minWidth = Math.ceil(800 * scale);
  const minHeight = Math.ceil(560 * scale);
  if (guest.width <= 0 || guest.height <= 0 || maxWidth < minWidth || maxHeight < minHeight) return null;
  const availableW = maxWidth - controls.width;
  const availableH = maxHeight - controls.height;
  if (availableW <= 0 || availableH <= 0) return null;
  const ratio = Math.min(1, availableW / guest.width, availableH / guest.height);
  const width = Math.max(minWidth, Math.round(guest.width * ratio) + controls.width);
  const height = Math.max(minHeight, Math.round(guest.height * ratio) + controls.height);
  const x = Math.max(work.x, Math.min(origin.x, work.x + maxWidth - width));
  const y = Math.max(work.y, Math.min(origin.y, work.y + maxHeight - height));
  return { width, height, x, y };
}

export interface LayoutInput {
  /** The guest's framebuffer, in pixels. */
  fbW: number;
  fbH: number;
  /** The space available, in CSS pixels. */
  boxW: number;
  boxH: number;
  /** `window.devicePixelRatio`. */
  dpr: number;
  zoom: Zoom;
}

export interface Layout {
  /** The canvas's CSS size. */
  cssW: number;
  cssH: number;
  /** CSS pixels per guest pixel. */
  scale: number;
  /** Whether the picture is magnified (so it should be drawn with hard pixel edges). */
  magnified: boolean;
}

export function computeLayout(i: LayoutInput): Layout {
  if (i.fbW <= 0 || i.fbH <= 0 || i.boxW <= 0 || i.boxH <= 0) {
    return { cssW: 0, cssH: 0, scale: 1, magnified: false };
  }
  const dpr = i.dpr > 0 ? i.dpr : 1;
  const scale = i.zoom === "fit" ? Math.min(i.boxW / i.fbW, i.boxH / i.fbH) : i.zoom / 100 / dpr;
  return {
    cssW: Math.round(i.fbW * scale),
    cssH: Math.round(i.fbH * scale),
    scale,
    // More than one device pixel per guest pixel.
    magnified: scale * dpr > 1.01,
  };
}

export interface CursorPlacement {
  /** The pointer's guest position, and the hot spot inside its image (guest pixels). */
  x: number;
  y: number;
  hotX: number;
  hotY: number;
  w: number;
  h: number;
  /** CSS pixels per guest pixel. */
  scale: number;
}

/** Where the guest's pointer image goes over the canvas, in CSS pixels from the canvas's top-left corner: the
 * hot spot lands on the pointer. */
export function cursorBox(c: CursorPlacement): { left: number; top: number; width: number; height: number } {
  return {
    left: (c.x - c.hotX) * c.scale,
    top: (c.y - c.hotY) * c.scale,
    width: c.w * c.scale,
    height: c.h * c.scale,
  };
}

export interface PointerInput {
  clientX: number;
  clientY: number;
  /** The canvas's bounding box on screen. */
  rect: { left: number; top: number; width: number; height: number };
  fbW: number;
  fbH: number;
}

/** The guest pixel under the mouse, clamped to the screen; `null` while the canvas has no size. */
export function pointerToGuest(i: PointerInput): { x: number; y: number } | null {
  if (i.rect.width <= 0 || i.rect.height <= 0 || i.fbW <= 0 || i.fbH <= 0) return null;
  const fx = ((i.clientX - i.rect.left) / i.rect.width) * i.fbW;
  const fy = ((i.clientY - i.rect.top) / i.rect.height) * i.fbH;
  return {
    x: Math.min(i.fbW - 1, Math.max(0, Math.floor(fx))),
    y: Math.min(i.fbH - 1, Math.max(0, Math.floor(fy))),
  };
}

/** A browser `MouseEvent.buttons` mask as RFB's (left 1, middle 2, right 4; the browser has right 2, middle 4). */
export function rfbButtons(browserButtons: number): number {
  return (browserButtons & 1) | ((browserButtons & 4) >> 1) | ((browserButtons & 2) << 1);
}

/** The RFB wheel buttons for a wheel delta: 8 (up) or 16 (down), 0 for no movement. */
export function wheelButton(deltaY: number): number {
  return deltaY < 0 ? 8 : deltaY > 0 ? 16 : 0;
}
