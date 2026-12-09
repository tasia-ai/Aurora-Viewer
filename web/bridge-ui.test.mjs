import { test } from "node:test";
import assert from "node:assert/strict";
import { installBridge } from "./bridge-ui.mjs";

class Element extends EventTarget {
  hidden = true; disabled = false; textContent = ""; value = "";
  click() { this.dispatchEvent(new Event("click")); }
}
class Socket extends EventTarget {
  static OPEN = 1;
  static last;
  readyState = 0;
  frames = [];
  constructor(url) { super(); this.url = url; Socket.last = this; }
  open() { this.readyState = 1; this.dispatchEvent(new Event("open")); }
  send(frame) { this.frames.push(JSON.parse(frame)); }
  reply(value) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(value) })); }
  close() { this.readyState = 3; }
  disconnect() { this.readyState = 3; this.dispatchEvent(new Event("close")); }
}
globalThis.WebSocket = Socket;
const tick = () => new Promise(resolve => setImmediate(resolve));
function fixture(endpoint = "wss://broker.invalid/control", timers = {}) {
  const elements = Object.fromEntries(["bridge-start", "bridge-confirm", "bridge-cancel", "bridge-destination", "bridge-status", "grid-uri", "grid-saved"].map(id => [id, new Element()]));
  globalThis.document = { getElementById: id => elements[id] };
  const root = { hidden: true, querySelector: id => elements[id.slice(1)] };
  elements["grid-uri"].value = "http://EXAMPLE.invalid:80/login?x=1";
  let session = { csrf: "synthetic" }, requests = [];
  const bridge = installBridge(root, { base: "https://account.invalid/", endpoint,
    getSession: () => session,
    fetcher: async (url, options) => { requests.push({ url, options }); return { ok: true, json: async () => ({ ticket: "a".repeat(43) }) }; },
    ...timers,
  });
  return { elements, root, requests, bridge, lose: () => { session = null; } };
}
async function warning(f) {
  f.elements["bridge-start"].click(); await tick();
  const socket = Socket.last;
  socket.open(); socket.reply({ type: "Admitted" }); await tick();
  socket.reply({ type: "Warning", url: "http://example.invalid/login?x=1" }); await tick();
  return socket;
}
test("disabled by default and rejects endpoint overrides", () => {
  for (const endpoint of ["", "ws://localhost/", "wss://broker.invalid/?override=1"]) {
    const f = fixture(endpoint);
    assert.equal(f.root.hidden, true);
    f.elements["bridge-start"].click();
    assert.equal(f.requests.length, 0);
  }
});
test("explicit exact confirmation and no replay", async () => {
  const f = fixture(), socket = await warning(f);
  assert.equal(f.requests[0].options.headers["X-Tasia-CSRF"], "synthetic");
  assert.equal(f.elements["bridge-destination"].textContent, "http://example.invalid/login?x=1");
  assert.deepEqual(socket.frames.map(x => x.type), ["Admit", "Attempt"]);
  f.elements["bridge-confirm"].click();
  f.elements["bridge-confirm"].click();
  assert.equal(socket.frames.filter(x => x.type === "Confirm").length, 1);
  socket.reply({ type: "AssertionAccepted" }); await tick();
  assert.match(f.elements["bridge-status"].textContent, /not trusted consent/);
  f.bridge.close();
  assert.equal(socket.readyState, 3);
});
test("edit, cancellation and session loss reject stale continuations", async () => {
  let f = fixture(), socket = await warning(f);
  f.elements["grid-uri"].dispatchEvent(new Event("input"));
  f.elements["bridge-confirm"].click();
  assert.equal(socket.readyState, 3);
  assert.equal(socket.frames.some(x => x.type === "Confirm"), false);
  f = fixture(); f.elements["bridge-start"].click(); await tick();
  socket = Socket.last; f.elements["bridge-cancel"].click(); socket.open(); await tick();
  assert.equal(socket.frames.length, 0);
  f = fixture(); f.elements["bridge-start"].click(); await tick();
  socket = Socket.last; f.lose(); f.bridge.close(); socket.open(); await tick();
  assert.equal(socket.frames.length, 0);
});
test("idle peer disconnect clears the warning and disables replay", async () => {
  const f = fixture(), socket = await warning(f);
  socket.disconnect();
  assert.equal(f.elements["bridge-destination"].textContent, "");
  assert.equal(f.elements["bridge-confirm"].hidden, true);
  f.elements["bridge-confirm"].click();
  assert.equal(socket.frames.some(x => x.type === "Confirm"), false);
});
test("suspension blocks new attempts until re-enabled", async () => {
  const f = fixture(), socket = await warning(f);
  f.bridge.setEnabled(false);
  assert.equal(socket.readyState, 3);
  assert.equal(f.elements["bridge-start"].disabled, true);
  f.elements["bridge-start"].click();
  assert.equal(f.requests.length, 1);
  f.bridge.setEnabled(true);
  assert.equal(f.elements["bridge-start"].disabled, false);
});
test("HTTPS reaches only the disabled test state and rejects a warning reply", async () => {
  let f = fixture();
  f.elements["grid-uri"].value = "https://example.invalid/login";
  f.elements["bridge-start"].click(); await tick();
  let socket = Socket.last;
  socket.open(); socket.reply({ type: "Admitted" }); await tick();
  socket.reply({ type: "Prepared", url: "https://example.invalid/login" }); await tick();
  assert.match(f.elements["bridge-status"].textContent, /testing only.*disabled/);
  assert.equal(f.elements["bridge-confirm"].hidden, true);
  f.bridge.close();
  f = fixture(); f.elements["grid-uri"].value = "https://example.invalid/login";
  f.elements["bridge-start"].click(); await tick();
  socket = Socket.last; socket.open(); socket.reply({ type: "Admitted" }); await tick();
  socket.reply({ type: "Warning", url: "https://example.invalid/login" }); await tick();
  assert.equal(socket.readyState, 3);
});
test("HTTPS prepared destination mismatch closes the connection", async () => {
  const f = fixture(); f.elements["grid-uri"].value = "https://example.invalid/login";
  f.elements["bridge-start"].click(); await tick();
  const socket = Socket.last; socket.open(); socket.reply({ type: "Admitted" }); await tick();
  socket.reply({ type: "Prepared", url: "https://other.invalid/login" }); await tick();
  assert.equal(socket.readyState, 3);
});
test("prepared state expires on its original bounded timer and clears on edit", async () => {
  let next = 0;
  const pending = new Map();
  const timers = { schedule: (fn, delay) => { assert.equal(delay, 15000); pending.set(++next, fn); return next; },
    unschedule: id => pending.delete(id) };
  const f = fixture(undefined, timers); f.elements["grid-uri"].value = "https://example.invalid/login";
  f.elements["bridge-start"].click(); await tick();
  let socket = Socket.last; socket.open(); socket.reply({ type: "Admitted" }); await tick();
  const expiry = [...pending.values()][0];
  socket.reply({ type: "Prepared", url: "https://example.invalid/login" }); await tick();
  assert.equal(pending.size, 1);
  expiry();
  assert.equal(socket.readyState, 3);
  assert.match(f.elements["bridge-status"].textContent, /expired/);
  assert.equal(f.elements["bridge-confirm"].hidden, true);
  assert.equal(pending.size, 0);
  f.elements["bridge-start"].click(); await tick();
  socket = Socket.last; socket.open(); socket.reply({ type: "Admitted" }); await tick();
  const stale = [...pending.values()][0];
  f.elements["grid-uri"].dispatchEvent(new Event("input"));
  stale();
  assert.equal(f.elements["bridge-status"].textContent, "");
  assert.equal(pending.size, 0);
});
test("completed HTTP assertion closes control and cancels its preparation timer", async () => {
  const pending = new Map();
  const timers = { schedule: fn => { pending.set(1, fn); return 1; }, unschedule: id => pending.delete(id) };
  const f = fixture(undefined, timers), socket = await warning(f);
  const stale = pending.get(1);
  f.elements["bridge-confirm"].click();
  socket.reply({ type: "AssertionAccepted" }); await tick();
  assert.equal(pending.size, 0);
  assert.equal(socket.readyState, 3);
  assert.equal(f.elements["bridge-cancel"].hidden, true);
  assert.equal(f.elements["bridge-destination"].textContent, "");
  const status = f.elements["bridge-status"].textContent;
  assert.match(status, /not trusted consent/);
  stale();
  assert.equal(f.elements["bridge-status"].textContent, status);
});
test("session loss during ticket and admission resets the current UI", async () => {
  let release;
  const f = fixture(undefined, { fetcher: () => new Promise(resolve => { release = resolve; }) });
  f.elements["bridge-start"].click();
  f.lose();
  release({ ok: true, json: async () => ({ ticket: "a".repeat(43) }) });
  await tick();
  assert.equal(f.elements["bridge-start"].disabled, false);
  assert.equal(f.elements["bridge-cancel"].hidden, true);
  assert.equal(f.elements["bridge-status"].textContent, "");

  const g = fixture();
  g.elements["bridge-start"].click(); await tick();
  const socket = Socket.last;
  socket.open(); g.lose(); socket.reply({ type: "Admitted" }); await tick();
  assert.equal(socket.readyState, 3);
  assert.equal(socket.frames.some(frame => frame.type === "Attempt"), false);
  assert.equal(g.elements["bridge-start"].disabled, false);
  assert.equal(g.elements["bridge-cancel"].hidden, true);
  assert.equal(g.elements["bridge-status"].textContent, "");
});
