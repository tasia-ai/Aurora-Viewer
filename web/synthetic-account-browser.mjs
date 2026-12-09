// Explicit test entrypoint: it never changes the production index or transport.
// The actual index supplies the DOM and account.mjs imports the real web-root
// modules. Fetch and WebSocket are synthetic; this does not test the network.
const output = document.querySelector("#test-results");
const results = [];
const check = (condition, message) => {
  if (!condition) throw new Error(message);
  results.push(`PASS ${message}`);
  output.textContent = results.join("\n");
};
const waitFor = async (predicate, description) => {
  const end = performance.now() + 4000;
  while (!predicate()) {
    if (performance.now() > end) throw new Error(`Timed out: ${description}`);
    await new Promise(resolve => setTimeout(resolve, 10));
  }
};
const pause = () => new Promise(resolve => setTimeout(resolve, 30));
const element = id => document.getElementById(id);
const session = { user: { username: "synthetic", display_name: "Synthetic" },
  csrf: "synthetic-csrf", data: { grids: [] } };
const ticket = "a".repeat(43);
let sessionRequests = 0, ticketRequests = 0, logoutRequests = 0;
let stallSession = false, releaseSession;
let hidden = false;
let lastSocket;
const frames = [];

class SyntheticSocket extends EventTarget {
  static OPEN = 1;
  readyState = 0;
  constructor(url) {
    super();
    if (url !== "wss://synthetic.invalid/control") throw new Error("Unexpected socket endpoint");
    lastSocket = this;
    queueMicrotask(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      this.dispatchEvent(new Event("open"));
    });
  }
  send(raw) {
    const frame = JSON.parse(raw);
    frames.push(frame.type);
    let response;
    if (frame.type === "Admit" && frame.ticket === ticket) response = { type: "Admitted" };
    else if (frame.type === "Attempt") response = { type: "Warning", url: frame.url };
    else if (frame.type === "Confirm") response = { type: "AssertionAccepted" };
    if (response) queueMicrotask(() => {
      if (this.readyState === 1) this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(response) }));
    });
  }
  close() {
    if (this.readyState === 3) return;
    this.readyState = 3;
    queueMicrotask(() => this.dispatchEvent(new Event("close")));
  }
}

try {
  // This is the only real fetch: the local server serves the checked-in web root.
  const page = await fetch("./index.html", { cache: "no-store" });
  if (!page.ok) throw new Error("Cannot load actual web/index.html");
  const parsed = new DOMParser().parseFromString(await page.text(), "text/html");
  for (const meta of parsed.head.querySelectorAll('meta[name^="tasia-"]')) document.head.append(meta);
  document.querySelector('meta[name="tasia-bridge-wss"]').content = "wss://synthetic.invalid/control";
  document.querySelector("#test-page").append(...parsed.body.querySelectorAll("main"));
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
  globalThis.WebSocket = SyntheticSocket;
  globalThis.fetch = async (input, options = {}) => {
    const url = new URL(input, location.href);
    if (url.origin !== location.origin) throw new Error("External network forbidden");
    if (url.pathname === "/viewerauth/session.php") {
      sessionRequests++;
      if (stallSession) await new Promise(resolve => { releaseSession = resolve; });
      return Response.json(session);
    }
    if (url.pathname === "/viewerauth/bridge-ticket.php") {
      ticketRequests++;
      return Response.json({ ticket });
    }
    if (url.pathname === "/viewerauth/logout.php") {
      logoutRequests++;
      return new Promise(() => {}); // Deliberately pending throughout the final test.
    }
    throw new Error(`Unexpected synthetic fetch: ${url.pathname}`);
  };
  await import("./account.mjs");
  await waitFor(() => !element("viewer-app").hidden, "account startup");
  check(!element("bridge-control").hidden && sessionRequests === 1, "actual account gate enables synthetic bridge");
  element("grid-uri").value = "http://example.invalid/login";
  const warn = async () => {
    element("bridge-start").click();
    await waitFor(() => !element("bridge-confirm").hidden, "warning");
    check(element("bridge-destination").textContent === "http://example.invalid/login", "exact synthetic warning shown");
  };
  await warn();
  lastSocket.close();
  await waitFor(() => element("bridge-confirm").hidden, "socket close clears warning");
  element("bridge-confirm").click();
  check(!frames.includes("Confirm"), "socket close prevents stale confirmation");

  await warn();
  hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  check(element("bridge-start").disabled && element("bridge-confirm").hidden && lastSocket.readyState === 3,
    "hide immediately suspends bridge and closes socket");
  stallSession = true;
  hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  await waitFor(() => typeof releaseSession === "function", "stalled revalidation");
  const oldRelease = releaseSession;
  hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  await waitFor(() => releaseSession !== oldRelease, "overlapping revalidation");
  check(element("bridge-start").disabled, "overlapping revalidation remains disabled");
  oldRelease();
  await pause();
  check(element("bridge-start").disabled, "late stale revalidation cannot re-enable bridge");
  stallSession = false;
  releaseSession();
  await waitFor(() => !element("bridge-start").disabled, "fresh verification");
  check(!element("bridge-start").disabled, "fresh successful verification re-enables bridge");

  await warn();
  const ticketsBeforeLogout = ticketRequests, sessionsBeforeLogout = sessionRequests;
  element("account-signout").click();
  await waitFor(() => logoutRequests === 1, "pending logout");
  check(element("account-signout").disabled && element("bridge-start").disabled &&
    element("bridge-confirm").hidden && lastSocket.readyState === 3, "pending logout suspends bridge");
  hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  hidden = false;
  document.dispatchEvent(new Event("visibilitychange"));
  element("bridge-start").click();
  element("bridge-confirm").click();
  await pause();
  check(element("bridge-start").disabled && ticketRequests === ticketsBeforeLogout &&
    sessionRequests === sessionsBeforeLogout && !frames.includes("Confirm"),
  "pending logout cannot restart verification, ticket or confirmation");
  document.documentElement.dataset.syntheticResult = "pass";
  output.textContent += "\nALL SYNTHETIC BROWSER TESTS PASSED";
} catch (error) {
  document.documentElement.dataset.syntheticResult = "fail";
  output.textContent += `\nFAIL ${error.stack || error.message}`;
}
