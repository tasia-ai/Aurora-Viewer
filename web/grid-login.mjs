// Local-only grid selection. This module has no transport or credential inputs.
export function gridUri(value) {
  try {
    const url = new URL(value.trim());
    if (!["http:", "https:"].includes(url.protocol) || !url.hostname ||
        url.username || url.password || url.hash) return null;
    return url.href;
  } catch {
    return null;
  }
}

export function httpConsentApplies(value, consentedUri) {
  const uri = gridUri(value);
  return uri !== null && new URL(uri).protocol === "http:" && uri === consentedUri;
}

export function installGridLogin(root, grids) {
  const select = root.querySelector("#grid-saved");
  const input = root.querySelector("#grid-uri");
  const consent = root.querySelector("#grid-http-consent");
  const warning = root.querySelector("#grid-http-warning");
  const status = root.querySelector("#grid-uri-status");
  let consentedUri = null;

  for (const grid of grids) {
    if (!gridUri(grid.uri)) continue;
    const option = document.createElement("option");
    option.value = grid.uri;
    option.textContent = grid.name;
    select.append(option);
  }
  function update() {
    const uri = gridUri(input.value);
    // Any edit revokes consent, even if a later edit restores the old URI.
    consentedUri = null;
    consent.checked = false;
    warning.hidden = !uri || new URL(uri).protocol !== "http:";
    status.textContent = input.value.trim() && !uri
      ? "Enter an absolute HTTP or HTTPS grid URI without credentials or a fragment."
      : "";
  }
  select.addEventListener("change", () => {
    input.value = select.value;
    update();
  });
  input.addEventListener("input", () => {
    select.value = "";
    update();
  });
  consent.addEventListener("change", () => {
    consentedUri = consent.checked ? gridUri(input.value) : null;
    consent.checked = httpConsentApplies(input.value, consentedUri);
  });
  root.addEventListener("submit", (event) => event.preventDefault());
  update();
}
