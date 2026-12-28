// Full screen: the native window inside the Tauri shell, the browser's Fullscreen API in a plain browser.

import { sizeToGuest } from "./display/layout";

export function inTauriWindow(): boolean {
  return "__TAURI_INTERNALS__" in window && !("__fakeCore" in window);
}

export async function fitGuestWindow(canvas: HTMLCanvasElement, area: HTMLElement): Promise<void> {
  const { getCurrentWindow, currentMonitor, PhysicalSize, PhysicalPosition } = await import("@tauri-apps/api/window");
  const win = getCurrentWindow();
  if (await win.isMaximized()) throw new Error("Restore the window before sizing it to the guest.");
  const [monitor, inner, outer, origin, scale] = await Promise.all([
    currentMonitor(), win.innerSize(), win.outerSize(), win.outerPosition(), win.scaleFactor(),
  ]);
  if (!monitor || !canvas.isConnected || area.dataset.status !== "live" || await win.isFullscreen()) {
    throw new Error("A live guest in a desktop window is required.");
  }
  const bounds = area.getBoundingClientRect();
  const frame = { width: Math.max(0, outer.width - inner.width), height: Math.max(0, outer.height - inner.height) };
  const controls = {
    width: Math.max(0, inner.width - Math.round(bounds.width * window.devicePixelRatio)),
    height: Math.max(0, inner.height - Math.round(bounds.height * window.devicePixelRatio)),
  };
  const { size, position } = monitor.workArea;
  const next = sizeToGuest(canvas, frame, controls, {
    x: position.x, y: position.y, width: size.width, height: size.height,
  }, origin, scale);
  if (!next) throw new Error("The guest window cannot fit on this monitor. Try full screen.");
  await win.setSize(new PhysicalSize(next.width, next.height));
  if (next.x !== origin.x || next.y !== origin.y) {
    await win.setPosition(new PhysicalPosition(next.x, next.y));
  }
}

export async function isFullscreen(): Promise<boolean> {
  if (inTauriWindow()) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    return getCurrentWindow().isFullscreen();
  }
  return document.fullscreenElement !== null;
}

/** Enters or leaves full screen; returns the state it ended in. */
export async function setFullscreen(on: boolean): Promise<boolean> {
  if (inTauriWindow()) {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().setFullscreen(on);
    return on;
  }
  if (on) await document.documentElement.requestFullscreen();
  else if (document.fullscreenElement) await document.exitFullscreen();
  return document.fullscreenElement !== null;
}
