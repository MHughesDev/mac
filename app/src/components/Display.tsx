import { useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  type Device,
  displayClose,
  displayCutText,
  displayKey,
  displayOpen,
  displayPointer,
  errorText,
  type WindowSettings,
} from "../core";
import { decode } from "../display/protocol";
import { fitGuestWindow } from "../fullscreen";
import { InputQueue } from "../display/inputQueue";
import { KeyboardCapture } from "../display/keyboard";
import { type KeyAction } from "../display/keyboard";
import { computeLayout, cursorBox, pointerToGuest, rfbButtons, type Zoom, wheelButton } from "../display/layout";
import { cx, Button } from "./ui";

export interface DisplayHandle {
  fitWindow(): Promise<void>;
  /** The current screen as a PNG, or null when nothing is shown. */
  screenshot(): Promise<Uint8Array | null>;
  /** False for empty text, null if the display was retired during a host clipboard read. */
  sendClipboard(): Promise<boolean | null>;
  /** Writes the guest's last copied text to the host clipboard. */
  copyFromGuest(): Promise<boolean>;
  captureKeyboard(): void;
  releaseKeyboard(): void;
}

type Status = "idle" | "connecting" | "live" | "closed";

export interface DisplayProps {
  immersive: boolean;
  device: Device | null;
  settings: WindowSettings;
  zoom: Zoom;
  handleRef: React.Ref<DisplayHandle>;
  onCapture: (captured: boolean) => void;
  /** Null while disconnected. An empty string means the connected guest has no copied text. */
  onGuestClipboard: (text: string | null) => void;
  onMessage: (text: string) => void;
  onPowerOn: () => void;
  empty: React.ReactNode;
  /** A key that changes when the VM was replaced under the same device (reset, restore): reconnect. */
  epoch: number;
}

const CHORD_LABEL: Record<string, string> = { "ctrl+alt": "Ctrl+Alt", "ctrl+shift+alt": "Ctrl+Shift+Alt" };

export function Display(p: DisplayProps) {
  const { device, settings, onGuestClipboard } = p;
  const running = device?.state === "running";
  const wrapRef = useRef<HTMLDivElement>(null);
  const boxRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  // The canvas is reused across devices. Only a painted frame owns a capture.
  const frameOwner = useRef<symbol | null>(null);
  const [status, setStatus] = useState<Status>("idle");
  const [closedReason, setClosedReason] = useState("");
  const [fb, setFb] = useState({ w: 0, h: 0 });
  const fbRef = useRef({ w: 0, h: 0 });
  const [box, setBox] = useState({ w: 0, h: 0 });
  const [dpr, setDpr] = useState(window.devicePixelRatio || 1);
  const [captured, setCaptured] = useState(false);
  const [reconnects, setReconnects] = useState(0);
  // The guest's pointer, drawn here over the canvas: its image, and where the mouse last was in guest pixels.
  const cursorRef = useRef<HTMLCanvasElement>(null);
  const cursorShape = useRef<{ hotX: number; hotY: number; w: number; h: number } | null>(null);
  const cursorAt = useRef<{ x: number; y: number } | null>(null);
  const heldButtons = useRef(0);
  const scaleRef = useRef(1);
  // Whether the guest has sent a pointer image: without one the host's pointer stays visible.
  const [hasCursor, setHasCursor] = useState(false);
  const lastGuestText = useRef("");
  const lastSentText = useRef("");
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const onMessageRef = useRef(p.onMessage);
  onMessageRef.current = p.onMessage;
  const onCaptureRef = useRef(p.onCapture);
  onCaptureRef.current = p.onCapture;

  const id = device?.id ?? null;
  const queue = useMemo(() => new InputQueue((e) => onMessageRef.current(errorText(e))), []);
  const keyboard = useMemo(
    () => new KeyboardCapture({ cmdKey: "meta", optionKey: "alt" }, "ctrl+alt"),
    [],
  );
  keyboard.mapping = { cmdKey: settings.cmd_key, optionKey: settings.option_key };
  keyboard.chord = settings.release_chord;

  const setCapturedState = useCallback((c: boolean) => {
    setCaptured(c);
    onCaptureRef.current(c);
  }, []);

  const sendActions = useCallback(
    (actions: KeyAction[]) => {
      if (!id) return;
      for (const a of actions) {
        if (a.type === "key") queue.push({ run: () => displayKey(id, a.keysym, a.down) });
        else setCapturedState(false);
      }
    },
    [id, queue, setCapturedState],
  );

  const releasePointer = useCallback(() => {
    const point = cursorAt.current;
    if (heldButtons.current && id && point) {
      queue.push({ run: () => displayPointer(id, point.x, point.y, 0) });
    }
    heldButtons.current = 0;
  }, [id, queue]);

  const release = useCallback(() => {
    releasePointer();
    if (!keyboard.captured) return;
    sendActions(keyboard.release());
    setCapturedState(false);
  }, [keyboard, releasePointer, sendActions, setCapturedState]);

  // Retire the previous screen before the browser can paint it under a different device.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `epoch` and `reconnects` are reconnect triggers.
  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    const clearFrame = () => {
      frameOwner.current = null;
      lastGuestText.current = "";
      lastSentText.current = "";
      onGuestClipboard(null);
      fbRef.current = { w: 0, h: 0 };
      if (canvas) {
        canvas.width = 0;
        canvas.height = 0;
      }
    };
    const painted = () => {
      if (frameOwner.current !== null) return;
      frameOwner.current = Symbol();
      if (device?.backend === "qemu") onGuestClipboard(lastGuestText.current);
      setStatus("live");
    };
    clearFrame();
    if (!id || !running) {
      setStatus("idle");
      return;
    }
    let cancelled = false;
    let closed = false;
    let decoding = false;
    let pending: Uint8Array | null = null;
    setStatus("connecting");
    setClosedReason("");
    cursorShape.current = null;
    setHasCursor(false);
    const ctx = () => canvasRef.current?.getContext("2d") ?? null;
    // Decode one native JPEG at a time. A slow webview keeps only the latest
    // pending image, and an old session can never paint over a new guest.
    const paintNative = async () => {
      if (decoding) return;
      decoding = true;
      try {
        while (pending && !cancelled && !closed) {
          const blob = new Blob([new Uint8Array(pending)], { type: "image/jpeg" });
          pending = null;
          const image = await createImageBitmap(blob);
          try {
            const c = canvasRef.current;
            if (cancelled || closed || !c) return;
            const { width: w, height: h } = image;
            if (w < 1 || h < 1 || w > 8192 || h > 8192) throw new Error("Invalid display dimensions");
            if (fbRef.current.w !== w || fbRef.current.h !== h || c.width !== w || c.height !== h) {
              frameOwner.current = null;
              c.width = w;
              c.height = h;
              fbRef.current = { w, h };
              setFb({ w, h });
            }
            const g = ctx();
            if (!g) return;
            g.drawImage(image, 0, 0);
            painted();
          } finally {
            image.close();
          }
        }
      } catch (error) {
        if (cancelled || closed) return;
        closed = true;
        clearFrame();
        setClosedReason(errorText(error));
        setStatus("closed");
        release();
        void displayClose(id).catch(() => {});
      } finally {
        decoding = false;
      }
    };
    displayOpen(id, (data) => {
      if (cancelled || closed) return;
      const m = decode(data);
      if (!m) return;
      switch (m.kind) {
        case "jpeg":
          pending = m.bytes;
          void paintNative();
          break;
        case "size": {
          // A resize clears the backing store. Wait for pixels before allowing a capture.
          frameOwner.current = null;
          const c = canvasRef.current;
          if (c) {
            c.width = m.width;
            c.height = m.height;
          }
          fbRef.current = { w: m.width, h: m.height };
          setFb({ w: m.width, h: m.height });
          setStatus("connecting");
          break;
        }
        case "frame": {
          const g = ctx();
          if (!g || !m.w || !m.h || m.x >= g.canvas.width || m.y >= g.canvas.height) break;
          g.putImageData(new ImageData(m.rgba as Uint8ClampedArray<ArrayBuffer>, m.w, m.h), m.x, m.y);
          painted();
          break;
        }
        case "cursor": {
          const c = cursorRef.current;
          if (!c) break;
          if (m.w === 0 || m.h === 0) {
            cursorShape.current = null;
          } else {
            c.width = m.w;
            c.height = m.h;
            c.getContext("2d")?.putImageData(new ImageData(m.rgba as Uint8ClampedArray<ArrayBuffer>, m.w, m.h), 0, 0);
            cursorShape.current = { hotX: m.hotX, hotY: m.hotY, w: m.w, h: m.h };
          }
          setHasCursor(cursorShape.current !== null);
          placeCursorRef.current();
          break;
        }
        case "clipboard":
          lastGuestText.current = m.text;
          if (frameOwner.current !== null) onGuestClipboard(m.text);
          if (settingsRef.current.clipboard_sync) {
            lastSentText.current = m.text;
            void navigator.clipboard?.writeText(m.text).catch(() => {});
          }
          break;
        case "closed":
          closed = true;
          clearFrame();
          heldButtons.current = 0;
          setStatus("closed");
          setClosedReason(m.reason);
          if (keyboard.captured) {
            keyboard.release();
            setCapturedState(false);
          }
          break;
      }
    }).catch((e) => {
      if (cancelled) return;
      closed = true;
      clearFrame();
      setStatus("closed");
      setClosedReason(errorText(e));
    });
    return () => {
      cancelled = true;
      clearFrame();
      pending = null;
      void displayClose(id).catch(() => {});
    };
  }, [id, running, p.epoch, reconnects, keyboard, setCapturedState, release, device?.backend, onGuestClipboard]);

  // The space the screen has, and the display's pixel ratio. (The box exists once there is a device.)
  const hasDevice = device !== null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `hasDevice` is when the box appears.
  useEffect(() => {
    const el = boxRef.current;
    if (!el) return;
    const measure = () => {
      setBox({ w: el.clientWidth, h: el.clientHeight });
      setDpr(window.devicePixelRatio || 1);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    window.addEventListener("resize", measure);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [hasDevice]);

  // Losing focus gives the keyboard back, so no key stays held in the guest.
  useEffect(() => {
    const onBlur = () => release();
    window.addEventListener("blur", onBlur);
    return () => window.removeEventListener("blur", onBlur);
  }, [release]);

  // Releasing on any change of device.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `id` is the trigger.
  useEffect(() => release, [id]);

  const layout = computeLayout({ fbW: fb.w, fbH: fb.h, boxW: box.w, boxH: box.h, dpr, zoom: p.zoom });
  scaleRef.current = layout.scale;

  // Puts the guest's pointer image where the guest's pointer is; shown only while the keyboard is captured,
  // when the host's own pointer is hidden so there is one pointer, the guest's.
  const placeCursor = useCallback(() => {
    const el = cursorRef.current;
    if (!el) return;
    const shape = cursorShape.current;
    const at = cursorAt.current;
    if (!shape || !at || !keyboard.captured) {
      el.style.display = "none";
      return;
    }
    const b = cursorBox({ ...at, ...shape, scale: scaleRef.current });
    el.style.display = "block";
    el.style.left = `${b.left}px`;
    el.style.top = `${b.top}px`;
    el.style.width = `${b.width}px`;
    el.style.height = `${b.height}px`;
  }, [keyboard]);
  const placeCursorRef = useRef(placeCursor);
  placeCursorRef.current = placeCursor;
  // biome-ignore lint/correctness/useExhaustiveDependencies: these are what moves or hides the image.
  useEffect(() => placeCursor(), [placeCursor, captured, layout.scale]);

  const pushPointer = (e: React.MouseEvent, buttons: number, coalesce: boolean) => {
    const c = canvasRef.current;
    if (!c || !id) return;
    const g = pointerToGuest({
      clientX: e.clientX,
      clientY: e.clientY,
      rect: c.getBoundingClientRect(),
      fbW: fbRef.current.w,
      fbH: fbRef.current.h,
    });
    if (!g) return;
    cursorAt.current = g;
    heldButtons.current = buttons & 7;
    placeCursor();
    queue.push({
      coalesceKey: coalesce ? `move-${buttons}` : undefined,
      run: () => displayPointer(id, g.x, g.y, buttons),
    });
  };

  const syncClipboardToGuest = useCallback(async () => {
    const owner = frameOwner.current;
    if (!id || owner === null || device?.backend === "vz" || !settingsRef.current.clipboard_sync) return;
    try {
      const text = await navigator.clipboard.readText();
      if (owner !== frameOwner.current || !settingsRef.current.clipboard_sync) return;
      if (text && text !== lastSentText.current) {
        lastSentText.current = text;
        await displayCutText(id, text);
      }
    } catch {
      // The browser refused clipboard access; the manual buttons explain it.
    }
  }, [id, device?.backend]);

  const capture = useCallback(() => {
    if (keyboard.captured) return;
    keyboard.capture();
    setCapturedState(true);
    wrapRef.current?.focus();
    void syncClipboardToGuest();
  }, [keyboard, setCapturedState, syncClipboardToGuest]);

  useImperativeHandle(
    p.handleRef,
    () => ({
      fitWindow: async () => {
        if (!canvasRef.current || !boxRef.current) throw new Error("No guest display is open.");
        await fitGuestWindow(canvasRef.current, boxRef.current);
      },
      screenshot: async () => {
        const c = canvasRef.current;
        const owner = frameOwner.current;
        if (!c || owner === null) return null;
        const png = await new Promise<Blob | null>((resolve) => c.toBlob(resolve, "image/png"));
        if (!png || frameOwner.current !== owner) return null;
        const bytes = await png.arrayBuffer();
        return frameOwner.current === owner ? new Uint8Array(bytes) : null;
      },
      sendClipboard: async () => {
        const owner = frameOwner.current;
        if (!id || owner === null) return null;
        const text = await navigator.clipboard.readText();
        if (owner !== frameOwner.current) return null;
        if (!text) return false;
        lastSentText.current = text;
        await displayCutText(id, text);
        return true;
      },
      copyFromGuest: async () => {
        if (frameOwner.current === null || !lastGuestText.current) return false;
        await navigator.clipboard.writeText(lastGuestText.current);
        return true;
      },
      captureKeyboard: capture,
      releaseKeyboard: release,
    }),
    [id, capture, release],
  );

  if (!device) return <div className="flex h-full items-center justify-center">{p.empty}</div>;

  const live = status === "live";
  return (
    <div
      ref={boxRef}
      className={cx("relative flex h-full w-full items-center justify-center", p.immersive ? "overflow-hidden bg-black" : "overflow-auto bg-black/40")}
      style={p.immersive ? { backgroundColor: "#000" } : undefined}
      data-testid="display-area"
      data-status={status}
    >
      <div
        ref={wrapRef}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the guest's screen takes the keyboard when captured.
        tabIndex={0}
        role="application"
        aria-label={`${device.spec.name} screen`}
        data-captured={captured}
        className={cx(
          "relative shrink-0 outline-none",
          live ? "block" : "hidden",
          p.immersive ? "overflow-hidden" : captured ? "ring-2 ring-sky-400" : "ring-1 ring-zinc-700",
        )}
        style={{ width: layout.cssW || undefined, height: layout.cssH || undefined }}
        onMouseDown={(e) => {
          e.preventDefault();
          capture();
          pushPointer(e, rfbButtons(e.buttons), false);
        }}
        onMouseUp={(e) => pushPointer(e, rfbButtons(e.buttons), false)}
        onMouseMove={(e) => pushPointer(e, rfbButtons(e.buttons), true)}
        onWheel={(e) => {
          const wheel = wheelButton(e.deltaY);
          if (!wheel) return;
          const base = rfbButtons(e.buttons);
          pushPointer(e, base | wheel, false);
          pushPointer(e, base, false);
        }}
        onMouseLeave={() => {
          releasePointer();
          cursorAt.current = null;
          placeCursor();
        }}
        onContextMenu={(e) => e.preventDefault()}
        onKeyDown={(e) => {
          if (!keyboard.captured) return;
          e.preventDefault();
          e.stopPropagation();
          sendActions(keyboard.keyDown(e.nativeEvent));
        }}
        onKeyUp={(e) => {
          if (!keyboard.captured) return;
          e.preventDefault();
          e.stopPropagation();
          sendActions(keyboard.keyUp(e.nativeEvent));
        }}
        onBlur={release}
      >
        <canvas
          ref={canvasRef}
          data-testid="guest-canvas"
          className={cx("block h-full w-full", captured && hasCursor ? "cursor-none" : "cursor-default")}
          style={{ imageRendering: layout.magnified ? "pixelated" : "auto" }}
        />
        <canvas
          ref={cursorRef}
          data-testid="guest-cursor"
          aria-hidden="true"
          className="pointer-events-none absolute"
          style={{ display: "none", imageRendering: layout.magnified ? "pixelated" : "auto" }}
        />
        {!p.immersive && <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
          <span
            data-testid="capture-hint"
            className={cx(
              "rounded-full px-3 py-1 text-xs font-medium shadow-lg backdrop-blur",
              captured ? "bg-sky-500/90 text-white" : "bg-black/60 text-zinc-200",
            )}
          >
            {captured
              ? `Keyboard captured. Press ${CHORD_LABEL[settings.release_chord]} to release.`
              : "Click the screen to capture the keyboard"}
          </span>
        </div>}
      </div>

      {!live ? (
        <div className="absolute inset-0 flex items-center justify-center p-6">
          <div className="max-w-md rounded-xl border border-zinc-800 bg-zinc-900/90 p-6 text-center">
            {status === "connecting" ? (
              <p className="text-sm text-zinc-300">Connecting to the screen...</p>
            ) : status === "closed" ? (
              <>
                <p className="text-sm font-medium text-white">The screen disconnected</p>
                <p className="mt-1 text-xs text-zinc-400">{closedReason}</p>
                <Button className="mt-4" variant="primary" onClick={() => setReconnects((n) => n + 1)}>
                  Reconnect
                </Button>
              </>
            ) : device.state === "stopped" ? (
              <>
                <p className="text-sm font-medium text-white">{device.spec.name} is powered off</p>
                <Button className="mt-4" variant="primary" onClick={p.onPowerOn}>
                  Power on
                </Button>
              </>
            ) : (
              <p className="text-sm text-zinc-300">
                {device.spec.name} is {device.state}
                {device.state === "error" || device.state === "quarantined" ? ". Power on to try again." : "..."}
              </p>
            )}
          </div>
        </div>
      ) : null}
    </div>
  );
}
