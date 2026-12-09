import { strict as assert } from "node:assert";

// Exercise the real gate module with local responses only; no server or grid.
const nodes = Object.fromEntries(
  ["account-gate", "viewer-app", "account-status", "account-signin"].map((id) => [id, {}]),
);
globalThis.document = {
  hidden: false,
  querySelector: () => null,
  querySelectorAll: () => [],
  getElementById: (id) => nodes[id] ?? null,
  addEventListener: () => {},
};
globalThis.window = { location: { href: "https://viewer.example/", search: "" } };
globalThis.setInterval = () => 0;

async function check(status, body, expected, suffix, signInHidden = false) {
  globalThis.fetch = async () => ({
    status, ok: false,
    json: async () => { if (body === null) throw new Error("not JSON"); return body; },
  });
  await import(`./account.mjs?${suffix}`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(nodes["account-status"].textContent, expected);
  assert.equal(nodes["account-gate"].hidden, false);
  assert.equal(nodes["viewer-app"].hidden, true);
  assert.equal(nodes["account-signin"].hidden, signInHidden);
}

await check(401, { error: "session_invalid", login_available: false },
  "Account sign-in is currently disabled by the service operator.", "closed", true);
await check(401, { error: "session_invalid", login_available: true },
  "Sign in to Tasia to continue. Your grid login comes next.", "open");
await check(401, { error: "session_invalid" },
  "Sign in to Tasia to continue. Your grid login comes next.", "legacy");
await check(401, null,
  "Sign in to Tasia to continue. Your grid login comes next.", "invalid");
await check(503, { error: "login_disabled" },
  "Account sign-in is currently disabled by the service operator.", "disabled");
await check(429, null, "Too many attempts. Wait a few minutes and try again.", "proxy");
await check(403, null, "Something went wrong. Try again.", "denied");
console.log("account: denial handling passed");
