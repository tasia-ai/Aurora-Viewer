// Experimental control assertions only. The broker must independently establish
// trusted consent; this page does not authorize or perform a grid login.
import { ControlClient } from "./control-client.mjs";

export function installBridge(root, { base, endpoint, getSession, fetcher = fetch,
  schedule = setTimeout, unschedule = clearTimeout }) {
  const start = root.querySelector("#bridge-start");
  const confirm = root.querySelector("#bridge-confirm");
  const cancel = root.querySelector("#bridge-cancel");
  const destination = root.querySelector("#bridge-destination");
  const status = root.querySelector("#bridge-status");
  const input = document.getElementById("grid-uri");
  let generation = 0, client = null, abort = null, warning = null, enabled = true, expiry = null, owner = null;
  let address;
  try {
    const url = new URL(endpoint);
    if (url.protocol !== "wss:" || url.username || url.password || url.search || url.hash ||
        endpoint.includes("?") || endpoint.includes("#")) throw new Error();
    address = url.href;
  } catch { return { close() {}, setEnabled() {} }; }
  root.hidden = false;
  function close() {
    generation++;
    if (expiry !== null) unschedule(expiry);
    expiry = null;
    abort?.abort();
    abort = null;
    client?.logout();
    client = null;
    owner = null;
    warning = null;
    destination.textContent = "";
    status.textContent = "";
    confirm.hidden = true;
    cancel.hidden = true;
    start.disabled = !enabled;
  }
  function setEnabled(value) {
    enabled = value === true;
    if (!enabled) close();
    else start.disabled = false;
  }
  input.addEventListener("input", close);
  document.getElementById("grid-saved").addEventListener("change", close);
  cancel.addEventListener("click", () => { close(); status.textContent = "Cancelled."; });
  start.addEventListener("click", async () => {
    if (!enabled) return;
    close();
    const session = getSession();
    if (!session?.csrf) { status.textContent = "A live account session is required."; return; }
    owner = session;
    const uri = input.value;
    const id = generation;
    abort = new AbortController();
    start.disabled = true;
    cancel.hidden = false;
    status.textContent = "Preparing control assertion…";
    try {
      const response = await fetcher(new URL("bridge-ticket.php", base), {
        method: "POST", credentials: "include", cache: "no-store",
        headers: { "Content-Type": "application/json", "X-Tasia-CSRF": session.csrf },
        body: "{}", signal: abort.signal,
      });
      if (id !== generation || getSession() !== session) { if (id === generation) close(); return; }
      if (!response.ok) throw new Error();
      const payload = await response.json();
      if (id !== generation || getSession() !== session) { if (id === generation) close(); return; }
      const connected = await ControlClient.connect(address, payload.ticket, {
        signal: abort.signal,
        onClose: () => {
          if (id === generation) {
            const sameSession = getSession() === session;
            close();
            if (sameSession) status.textContent = "Control connection closed.";
          }
        },
      });
      if (id !== generation || getSession() !== session) {
        if (id === generation) close();
        connected.close();
        return;
      }
      client = connected;
      // Start before sending the attempt: shorter than the broker's 20 s
      // lifetime even when its reply is delayed. Never extend on response.
      expiry = schedule(() => {
        if (id !== generation) return;
        close();
        status.textContent = "Test preparation expired. Start again.";
      }, 15000);
      const shown = await client.attempt(uri);
      if (id !== generation || getSession() !== session) { if (id === generation) close(); return; }
      if (shown === null) {
        status.textContent = "HTTPS prepared for testing only. Login is disabled; no grid connection was made.";
        return;
      }
      warning = shown;
      destination.textContent = shown;
      confirm.hidden = false;
      status.textContent = "HTTP is unencrypted. Confirm only this exact destination.";
    } catch {
      if (id === generation) {
        const sameSession = getSession() === session;
        close();
        if (sameSession) status.textContent = "Control unavailable or cancelled.";
      }
    }
  });
  confirm.addEventListener("click", async () => {
    if (!enabled || !client || warning === null) return;
    if (getSession() !== owner) { close(); return; }
    const id = generation, shown = warning, session = getSession();
    warning = null;
    confirm.hidden = true;
    try {
      await client.confirm(shown);
      if (id === generation && getSession() !== session) { close(); return; }
      if (id === generation) {
        // A completed assertion has no further control action: close now and
        // retain only its result message, not the preparation timer or socket.
        close();
        status.textContent = "Assertion sent. This is not trusted consent or a grid login.";
      }
    } catch {
      if (id === generation) {
        const sameSession = getSession() === session;
        close();
        if (sameSession) status.textContent = "Control unavailable or cancelled.";
      }
    }
  });
  return { close, setEnabled };
}
