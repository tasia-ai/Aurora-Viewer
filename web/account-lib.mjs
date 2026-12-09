// Pure helpers of the browser account gate. The DOM wiring lives in
// account.mjs; keeping the values here lets Node test them without a page.

const HTTP = /^https?:$/;

/**
 * Base URL of the Tasia account service (`/viewerauth/`).
 *
 * The deployment-controlled meta tag selects the service; an absent or invalid
 * value falls back to the page's origin. Never accept a URL from a page link:
 * it could direct the sign-in button to an attacker-controlled service.
 */
export function resolveViewerauthBase(metaContent, search, href) {
  for (const candidate of [metaContent, "/viewerauth/"]) {
    if (typeof candidate !== "string") continue;
    const value = candidate.trim();
    if (value === "") continue;
    let url;
    try {
      url = new URL(value, href);
    } catch {
      continue;
    }
    if (!HTTP.test(url.protocol)) continue;
    if (new URL(href).protocol === "https:" && url.protocol !== "https:") continue;
    if (url.username || url.password) continue;
    if (!url.pathname.endsWith("/")) url.pathname += "/";
    url.search = "";
    url.hash = "";
    return url.href;
  }
  throw new Error("no viewerauth base");
}

/** The account page URL that sends the browser back after signing in. */
export function signInUrl(base, returnUrl) {
  const url = new URL(base);
  url.searchParams.set("return", returnUrl);
  return url.href;
}

/** Validate a session payload and keep only what the page displays. */
export function normalizeSession(payload) {
  if (!payload || typeof payload !== "object") throw new Error("invalid_session");
  const user = payload.user;
  if (!user || typeof user !== "object" || typeof user.username !== "string" || user.username === "") {
    throw new Error("invalid_session");
  }
  const data = payload.data && typeof payload.data === "object" ? payload.data : {};
  const grids = Array.isArray(data.grids)
    ? data.grids
        .filter((grid) => grid && typeof grid === "object" && typeof grid.name === "string" && grid.name !== "")
        .map((grid) => ({
          name: grid.name,
          uri: typeof grid.uri === "string" ? grid.uri : "",
        }))
    : [];
  return {
    username: user.username,
    displayName: typeof user.display_name === "string" && user.display_name !== "" ? user.display_name : user.username,
    csrf: typeof payload.csrf === "string" ? payload.csrf : "",
    grids,
  };
}

const MESSAGES = {
  invalid_credentials: "Wrong account name or password.",
  rate_limited: "Too many attempts. Wait a few minutes and try again.",
  username_taken: "That account name is already taken.",
  registration_disabled: "Creating accounts is closed right now.",
  login_disabled: "Account sign-in is currently disabled by the service operator.",
  session_invalid: "Your session ended. Sign in again.",
  csrf_invalid: "Your session changed. Reload the page.",
  origin_required: "Open the viewer from the Tasia site.",
  origin_not_allowed: "Open the viewer from the Tasia site.",
  request_failed: "Something went wrong. Try again.",
  network: "The account service could not be reached. Check your connection and try again.",
  unreadable: "The account service sent an unreadable answer.",
};

/** A short, user-facing sentence for an error code or an unknown failure. */
export function errorText(code) {
  return (typeof code === "string" && MESSAGES[code]) || MESSAGES.request_failed;
}

/** Saved grid names, for the account summary. */
export function gridNames(session) {
  return session && Array.isArray(session.grids) ? session.grids.map((grid) => grid.name) : [];
}
