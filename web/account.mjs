// Tasia account gate of the browser viewer.
//
// Order of the browser flow: Tasia login -> the user's data -> the viewer's
// grid login -> the world. This module owns the first step: it asks the
// account service whether this browser is signed in, and only then starts the
// offline viewer renderer. The grid login is a later step and is not connected.

import {
  resolveViewerauthBase,
  signInUrl,
  normalizeSession,
  errorText,
  gridNames,
} from "./account-lib.mjs";
import { installGridLogin } from "./grid-login.mjs";
import { installBridge } from "./bridge-ui.mjs";
import { sessionLiveness } from "./session-liveness.mjs";

const meta = document.querySelector('meta[name="tasia-viewerauth"]');
let base = "";
try {
  base = resolveViewerauthBase(meta ? meta.content : "", window.location.search, window.location.href);
} catch {
  base = "";
}

const gate = document.getElementById("account-gate");
const app = document.getElementById("viewer-app");
const gateStatus = document.getElementById("account-status");
const signInLink = document.getElementById("account-signin");
const manageLinks = document.querySelectorAll("[data-account-manage]");
const accountName = document.getElementById("account-name");
const accountGrids = document.getElementById("account-grids");
const signOut = document.getElementById("account-signout");

let session = null;
let started = false;
let bridge = null;
let logoutPending = false;
const liveness = sessionLiveness({
  getSession: () => logoutPending ? null : session,
  suspend: () => bridge?.setEnabled(false),
  enable: () => { if (!document.hidden) bridge?.setEnabled(true); },
  fail: () => setGate("Your account session could not be verified. Sign in again."),
  verify: async (current, signal) => {
    const response = await fetch(new URL("session.php", base), {
      credentials: "include", cache: "no-store", headers: { Accept: "application/json" }, signal,
    });
    if (!response.ok) return false;
    const fresh = normalizeSession(await response.json());
    return fresh.username === current.username && fresh.csrf === current.csrf;
  },
});

function setGate(message, loginAvailable = true) {
  liveness.invalidate();
  session = null;
  if (gate) gate.hidden = false;
  if (app) app.hidden = true;
  if (gateStatus && message) gateStatus.textContent = message;
  if (signInLink) {
    signInLink.hidden = !loginAvailable || base === "";
    if (base !== "") signInLink.href = signInUrl(base, window.location.href);
  }
  manageLinks.forEach((link) => { link.href = base; });
}

function showSignedIn(current) {
  session = current;
  if (gate) gate.hidden = true;
  if (app) app.hidden = false;
  if (accountName) accountName.textContent = `${current.displayName} @${current.username}`;
  manageLinks.forEach((link) => { link.href = base; });
  if (accountGrids) {
    const names = gridNames(current);
    accountGrids.textContent = names.length === 0 ? "No saved grids yet." : names.join(", ");
  }
  if (started) return;
  started = true;
  const gridLogin = document.getElementById("grid-login");
  if (gridLogin) installGridLogin(gridLogin, current.grids);
  const bridgeRoot = document.getElementById("bridge-control");
  if (bridgeRoot) bridge = installBridge(bridgeRoot, {
    base,
    endpoint: document.querySelector('meta[name="tasia-bridge-wss"]')?.content || "",
    getSession: () => session,
  });
  if (document.hidden) bridge?.setEnabled(false);
  // The renderer is the offline plaza preview: no grid, no assets, no login
  // beyond this page. A grid session arrives with the transport bridge later.
  import("./viewer.mjs").catch((error) => {
    const status = document.getElementById("renderer-status");
    if (status) status.textContent = `Renderer unavailable: ${error.message}`;
  });
}

async function askSession() {
  setGate("Checking your Tasia account…");
  let response;
  try {
    response = await fetch(new URL("session.php", base), {
      credentials: "include",
      cache: "no-store",
      headers: { Accept: "application/json" },
    });
  } catch {
    setGate(errorText("network"));
    return;
  }
  if (response.status === 401) {
    let loginAvailable = true;
    try {
      const body = await response.json();
      loginAvailable = body?.login_available !== false;
    } catch {
      // Older servers and non-JSON proxy responses do not report the policy.
    }
    setGate(loginAvailable
      ? "Sign in to Tasia to continue. Your grid login comes next."
      : errorText("login_disabled"), loginAvailable);
    return;
  }
  if (!response.ok) {
    let code = response.status === 429 ? "rate_limited" : "request_failed";
    try {
      const body = await response.json();
      if (response.status !== 429 && body && typeof body.error === "string") code = body.error;
    } catch {
      // not JSON
    }
    setGate(errorText(code));
    return;
  }
  let payload;
  try {
    payload = await response.json();
  } catch {
    setGate(errorText("unreadable"));
    return;
  }
  let current;
  try {
    current = normalizeSession(payload);
  } catch {
    setGate(errorText("unreadable"));
    return;
  }
  showSignedIn(current);
}

async function signOutNow() {
  if (!session || logoutPending) return;
  logoutPending = true;
  liveness.invalidate();
  if (signOut) signOut.disabled = true;
  try {
    const response = await fetch(new URL("logout.php", base), {
      method: "POST",
      credentials: "include",
      cache: "no-store",
      headers: { "Content-Type": "application/json", "X-Tasia-CSRF": session.csrf },
      body: "{}",
    });
    if (!response.ok) throw new Error("logout_failed");
    window.location.reload();
  } catch {
    const error = document.getElementById("account-error");
    if (error) {
      error.textContent = errorText("request_failed");
      error.hidden = false;
    }
    logoutPending = false;
    await liveness.check();
  } finally {
    if (signOut) signOut.disabled = false;
  }
}

if (signOut) signOut.addEventListener("click", signOutNow);
// A hidden tab cannot keep an experimental control connection alive. Recheck
// the server session when it returns; polling also detects loss in an open tab.
document.addEventListener("visibilitychange", () => {
  if (document.hidden) liveness.invalidate();
  else if (!logoutPending) liveness.check();
});
setInterval(() => { if (!document.hidden && !logoutPending) liveness.check(); }, 30000);
if (base === "") {
  setGate("This page must be served over HTTP to reach the Tasia account.");
  if (signInLink) signInLink.hidden = true;
} else {
  if (signInLink) signInLink.href = signInUrl(base, window.location.href);
  manageLinks.forEach((link) => { link.href = base; });
  askSession();
}
