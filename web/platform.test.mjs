import { strict as assert } from "node:assert";
import { viewportMetrics, pointerPosition, attachPlatform } from "./platform.mjs";

assert.deepEqual(viewportMetrics(100.5, 50, 2), {
  cssWidth: 100.5, cssHeight: 50, pixelRatio: 2, pixelWidth: 201, pixelHeight: 100,
});
assert.equal(viewportMetrics(-1, NaN, 0).pixelWidth, 0);
assert.equal(viewportMetrics(1, 1, 0).pixelRatio, 1);
assert.deepEqual(pointerPosition(12, 19, { left: 2, top: 4 }), { x: 10, y: 15 });

class Target {
  listeners = new Map();
  addEventListener(type, callback) { this.listeners.set(type, callback); }
  removeEventListener(type) { this.listeners.delete(type); }
  emit(type, event = {}) { this.listeners.get(type)?.(event); }
}
const host = new Target();
host.devicePixelRatio = 2;
host.requestAnimationFrame = callback => { host.frame = callback; return 7; };
host.cancelAnimationFrame = id => { host.cancelled = id; };
const canvas = new Target();
canvas.getBoundingClientRect = () => ({ left: 2, top: 4, width: 100, height: 50 });
canvas.focus = () => { canvas.focused = true; };
canvas.setPointerCapture = id => { canvas.captured = id; };
let received;
let frames = 0;
const dispose = attachPlatform(canvas, {
  frame() { frames++; }, pointer(event) { received = event; }, key() {}, blur() {},
}, host);
host.frame(1);
assert.equal(frames, 1);
assert.equal(canvas.width, 200);
canvas.emit("pointerdown", { pointerId: 3, clientX: 12, clientY: 19, button: 0, buttons: 1 });
assert.equal(canvas.captured, 3);
assert.equal(received.x, 10);
assert.equal(received.y, 15);
dispose();
dispose();
assert.equal(host.cancelled, 7);
assert.equal(canvas.listeners.size, 0);
assert.equal(host.listeners.size, 0);
