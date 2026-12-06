import { attachPlatform } from "./platform.mjs";

const canvas = document.querySelector("#viewport");
const status = document.querySelector("#status");
const context = canvas.getContext("2d");
if (!context) throw new Error("Canvas 2D is unavailable");
let x = 0.5;
let y = 0.5;
let pointer = null;
let size = { cssWidth: 1, cssHeight: 1 };
function move(event) {
  x = Math.max(0, Math.min(1, event.x / (size.cssWidth || 1)));
  y = Math.max(0, Math.min(1, event.y / (size.cssHeight || 1)));
}
attachPlatform(canvas, {
  frame(_time, metrics) {
    size = metrics;
    context.setTransform(metrics.pixelRatio, 0, 0, metrics.pixelRatio, 0, 0);
    context.clearRect(0, 0, metrics.cssWidth, metrics.cssHeight);
    context.fillStyle = "#b69af2";
    context.beginPath();
    context.arc(x * metrics.cssWidth, y * metrics.cssHeight, 12, 0, Math.PI * 2);
    context.fill();
    status.textContent = `Viewport ${Math.round(metrics.cssWidth)} × ${Math.round(metrics.cssHeight)} CSS pixels; scale ${metrics.pixelRatio}.`;
  },
  pointer(event) {
    if (event.type === "pointerdown" && pointer === null) pointer = event.id;
    if (event.id !== pointer) return;
    if (event.type === "pointerdown" || event.type === "pointermove") move(event);
    if (event.type === "pointerup" || event.type === "pointercancel") pointer = null;
  },
  key(event) {
    if (event.type !== "keydown") return;
    if (event.code === "ArrowLeft") x = Math.max(0, x - 0.02);
    if (event.code === "ArrowRight") x = Math.min(1, x + 0.02);
    if (event.code === "ArrowUp") y = Math.max(0, y - 0.02);
    if (event.code === "ArrowDown") y = Math.min(1, y + 0.02);
    return ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.code);
  },
  blur() { pointer = null; },
});
