export function installOfflineFixture(button, status, wasm) {
  if (typeof wasm?.browser_offline_fixture_inspect !== "function") {
    status.textContent = "Offline fixture unavailable: the local WebAssembly build lacks the fixture.";
    return;
  }
  button.disabled = false;
  status.textContent = "Ready: offline synthetic fixture only.";
  button.addEventListener("click", () => {
    try {
      status.textContent = wasm.browser_offline_fixture_inspect() === 1
        ? "Offline fixture passed: synthetic response inspected; no session was created."
        : "Offline fixture failed: no session was created.";
    } catch {
      status.textContent = "Offline fixture failed: no session was created.";
    }
  });
}

if (typeof document !== "undefined") {
  const button = document.querySelector("#run-fixture");
  const status = document.querySelector("#fixture-status");
  try {
    const bindings = await import("./aurora_browser.js");
    const wasm = await bindings.default();
    installOfflineFixture(button, status, wasm);
  } catch {
    status.textContent = "Offline fixture unavailable: build the local WebAssembly bundle and open it with a suitable local browser setup.";
  }
}
