import { strict as assert } from "node:assert";
import { test } from "node:test";
import { installOfflineFixture } from "./offline-fixture.mjs";

function harness(wasm) {
  const button = { disabled: true, addEventListener(_type, callback) { this.click = callback; } };
  const status = { textContent: "" };
  installOfflineFixture(button, status, wasm);
  return { button, status };
}

test("offline fixture invokes the ABI only on click and labels its result", () => {
  let calls = 0;
  const { button, status } = harness({ browser_offline_fixture_inspect() { calls++; return 1; } });
  assert.equal(calls, 0);
  assert.equal(button.disabled, false);
  button.click();
  assert.equal(calls, 1);
  assert.match(status.textContent, /Offline fixture passed.*no session/);
});

test("missing, failing and throwing ABIs never report success", () => {
  const missing = harness({});
  assert.equal(missing.button.disabled, true);
  assert.match(missing.status.textContent, /unavailable/);
  for (const fn of [() => 0, () => { throw new Error("failure"); }]) {
    const { button, status } = harness({ browser_offline_fixture_inspect: fn });
    button.click();
    assert.match(status.textContent, /failed.*no session/);
  }
});
