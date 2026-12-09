import { test } from "node:test";
import assert from "node:assert/strict";
import { sessionLiveness } from "./session-liveness.mjs";

function fixture(verify, timeoutMs = 30) {
  let session = {}, enabled = true, failures = 0;
  const liveness = sessionLiveness({ getSession: () => session, verify, timeoutMs,
    suspend: () => { enabled = false; }, enable: () => { enabled = true; },
    fail: () => { failures++; enabled = false; },
  });
  return { liveness, enabled: () => enabled, failures: () => failures,
    replace: () => { session = {}; } };
}
test("single flight suspends immediately and only successful verification enables", async () => {
  let resolve, calls = 0;
  const f = fixture(() => { calls++; return new Promise(r => { resolve = r; }); });
  const a = f.liveness.check(), b = f.liveness.check();
  await Promise.resolve();
  assert.equal(a, b); assert.equal(calls, 1); assert.equal(f.enabled(), false);
  resolve(true); assert.equal(await a, true); assert.equal(f.enabled(), true);
});
test("hung verification fails closed even when fetch ignores abort", async () => {
  const f = fixture(() => new Promise(() => {}), 10);
  assert.equal(await f.liveness.check(), false);
  assert.equal(f.enabled(), false); assert.equal(f.failures(), 1);
});
test("logout invalidation and changed session defeat late success", async () => {
  let resolve;
  const f = fixture(() => new Promise(r => { resolve = r; }));
  const pending = f.liveness.check();
  await Promise.resolve();
  f.liveness.invalidate(); resolve(true);
  assert.equal(await pending, false); assert.equal(f.enabled(), false);
  let finish;
  const g = fixture(() => new Promise(r => { finish = r; }));
  const check = g.liveness.check(); await Promise.resolve(); g.replace(); finish(true);
  assert.equal(await check, false); assert.equal(g.enabled(), false);
});
test("a new check after invalidation waits for the old flight and ignores its late reply", async () => {
  const replies = [];
  let calls = 0;
  const f = fixture(() => { calls++; return new Promise(r => replies.push(r)); });
  const first = f.liveness.check(); await Promise.resolve();
  f.liveness.invalidate();
  const second = f.liveness.check();
  assert.equal(await first, false);
  await Promise.resolve(); await Promise.resolve();
  assert.equal(calls, 2);
  replies[0](true);
  assert.equal(f.enabled(), false);
  replies[1](true);
  assert.equal(await second, true);
  assert.equal(f.enabled(), true);
});
