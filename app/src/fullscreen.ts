// Full screen: the native window inside the Tauri shell, the browser's Fullscreen API in a plain browser.

function inTauriWindow(): boolean {
  return "__TAURI_INTERNALS__" in window && !("__fakeCore" in window);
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
