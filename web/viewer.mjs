const form = document.querySelector("#calculator");
const input = document.querySelector("#expression");
const status = document.querySelector("#status");
const button = form.querySelector("button");

try {
  const bindings = await import("./aurora_browser.js");
  const wasm = await bindings.default();
  try {
    if (/(?:^\?|&)limited-terrain=1(?:&|$)/.test(window.location.search)) {
      bindings.start_limited_terrain_preview();
    } else {
      bindings.start_renderer();
    }
  } catch (error) {
    document.querySelector("#renderer-status").textContent = `Renderer unavailable: ${error.message}`;
  }
  button.disabled = false;
  status.textContent = "Ready.";
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    wasm.browser_input_clear();
    for (const byte of new TextEncoder().encode(input.value)) {
      if (!wasm.browser_input_byte(byte)) {
        status.textContent = "Expression is too long.";
        return;
      }
    }
    if (!wasm.browser_calculate()) {
      status.textContent = "Calculation failed.";
      return;
    }
    const bytes = Uint8Array.from({ length: wasm.browser_output_len() }, (_, i) => wasm.browser_output_byte(i));
    status.textContent = new TextDecoder().decode(bytes);
  });
} catch (error) {
  status.textContent = `Calculator unavailable: ${error.message}`;
  document.querySelector("#renderer-status").textContent = `Renderer unavailable: ${error.message}`;
}
