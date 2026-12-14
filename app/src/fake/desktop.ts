import { encodeCursor } from "../display/protocol";

// A made-up macOS desktop, drawn on a canvas, for the fake core's screen. Not Apple artwork: gradients, rounded
// rectangles and text, enough to see scaling, input and updates working.

export interface GuestScreenState {
  width: number;
  height: number;
  /** What was typed into the editor window. */
  text: string;
  /** Keysyms currently held. */
  held: number[];
  pointer: { x: number; y: number; buttons: number };
  clipboard: string;
  deviceName: string;
  clock: string;
}

function roundRect(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arcTo(x + w, y, x + w, y + h, r);
  ctx.arcTo(x + w, y + h, x, y + h, r);
  ctx.arcTo(x, y + h, x, y, r);
  ctx.arcTo(x, y, x + w, y, r);
  ctx.closePath();
}

const NAMES: Record<number, string> = {
  0xffeb: "Command",
  0xffec: "Command",
  0xffe9: "Option",
  0xffea: "Option",
  0xffe3: "Control",
  0xffe4: "Control",
  0xffe1: "Shift",
  0xffe2: "Shift",
};

export function drawDesktop(ctx: CanvasRenderingContext2D, s: GuestScreenState): void {
  const { width: w, height: h } = s;
  const wall = ctx.createLinearGradient(0, 0, w, h);
  wall.addColorStop(0, "#1d2b64");
  wall.addColorStop(0.55, "#6a3a8f");
  wall.addColorStop(1, "#f08a5d");
  ctx.fillStyle = wall;
  ctx.fillRect(0, 0, w, h);

  // Menu bar.
  ctx.fillStyle = "rgba(20,20,24,0.55)";
  ctx.fillRect(0, 0, w, 28);
  ctx.fillStyle = "#fff";
  ctx.font = "600 14px system-ui, sans-serif";
  ctx.textBaseline = "middle";
  ctx.fillText("\u{f8ff}  TextEdit    File    Edit    Format    View    Window    Help", 14, 14);
  ctx.textAlign = "right";
  const mods = [...new Set(s.held.map((k) => NAMES[k]).filter(Boolean))];
  ctx.fillText(`${mods.length ? `${mods.join(" + ")}   ` : ""}${s.clock}`, w - 14, 14);
  ctx.textAlign = "left";

  // A window.
  const ww = Math.min(640, w - 120);
  const wh = Math.min(380, h - 240);
  const wx = Math.round((w - ww) / 2);
  const wy = 90;
  ctx.save();
  ctx.shadowColor = "rgba(0,0,0,0.45)";
  ctx.shadowBlur = 30;
  ctx.shadowOffsetY = 12;
  ctx.fillStyle = "#f6f6f7";
  roundRect(ctx, wx, wy, ww, wh, 12);
  ctx.fill();
  ctx.restore();
  ctx.fillStyle = "#e4e4e7";
  ctx.fillRect(wx, wy + 11, ww, 36);
  roundRect(ctx, wx, wy, ww, 20, 12);
  ctx.fill();
  for (const [i, c] of ["#ff5f57", "#febc2e", "#28c840"].entries()) {
    ctx.fillStyle = c;
    ctx.beginPath();
    ctx.arc(wx + 20 + i * 22, wy + 22, 6.5, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.fillStyle = "#52525b";
  ctx.font = "600 13px system-ui, sans-serif";
  ctx.textAlign = "center";
  ctx.fillText(`Untitled - ${s.deviceName}`, wx + ww / 2, wy + 22);
  ctx.textAlign = "left";
  ctx.fillStyle = "#18181b";
  ctx.font = "16px ui-monospace, monospace";
  const lines = `${s.text}|`.split("\n");
  for (const [i, line] of lines.entries()) ctx.fillText(line, wx + 24, wy + 74 + i * 24, ww - 48);
  if (s.clipboard) {
    ctx.fillStyle = "#71717a";
    ctx.font = "13px system-ui, sans-serif";
    ctx.fillText(`Clipboard: ${s.clipboard}`, wx + 24, wy + wh - 20, ww - 48);
  }

  // Dock.
  const icons = ["#3b82f6", "#22c55e", "#f59e0b", "#ef4444", "#a855f7", "#14b8a6"];
  const dw = icons.length * 64 + 24;
  ctx.fillStyle = "rgba(255,255,255,0.22)";
  roundRect(ctx, Math.round((w - dw) / 2), h - 84, dw, 70, 20);
  ctx.fill();
  for (const [i, c] of icons.entries()) {
    ctx.fillStyle = c;
    roundRect(ctx, Math.round((w - dw) / 2) + 18 + i * 64, h - 74, 50, 50, 12);
    ctx.fill();
  }

  // The pointer is not part of the picture: the guest sends its shape separately (the cursor pseudo-encoding),
  // and the window draws it (`arrowCursor`).
}

/** The pointer's image as the cursor message carries it: a white arrow with a black edge, hot spot at its tip. */
export function arrowCursor(): Uint8Array {
  const w = 16;
  const h = 24;
  const c = document.createElement("canvas");
  c.width = w;
  c.height = h;
  const ctx = c.getContext("2d");
  if (!ctx) return encodeCursor(0, 0, 0, 0, new Uint8ClampedArray(0));
  ctx.fillStyle = "#fff";
  ctx.strokeStyle = "#000";
  ctx.lineWidth = 1.5;
  ctx.beginPath();
  ctx.moveTo(1, 1);
  ctx.lineTo(1, 19);
  ctx.lineTo(6, 15);
  ctx.lineTo(10, 23);
  ctx.lineTo(13, 21);
  ctx.lineTo(9, 14);
  ctx.lineTo(15, 14);
  ctx.closePath();
  ctx.fill();
  ctx.stroke();
  return encodeCursor(0, 0, w, h, ctx.getImageData(0, 0, w, h).data);
}
