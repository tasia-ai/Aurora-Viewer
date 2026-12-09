# Browser offline calculator

## Standalone offline fixture

`offline-fixture.html` bypasses the account page and runs one fixed synthetic
login response through the shared in-memory connector and parser. It accepts no
grid address or credentials, creates no session, and displays only pass/fail.
It is a parser fixture, not a grid login or connectivity test. Build the local
browser Wasm bundle as described below; the page loads only that bundle and its
local scripts and stylesheet. Some browsers restrict module loading from
`file:` URLs; use a browser configuration that permits local file modules, or
an explicitly isolated local-only host if permitted. The fixture itself makes
no network requests. Its time is injected as zero for this one-shot inspection;
expiry and rollback are tested independently.
The generated Wasm and page click handler have been exercised in Node with
local files; the page has not yet been validated in an actual browser.

The entry page loads the viewer's calculator and starts its actual renderer
asynchronously against the page canvas. Unsupported adapters and device features
fail closed. Initialization alone is not a scene frame: scene submission,
viewer UI and grid connections are not connected. Build `aurora-browser` for
`wasm32-unknown-unknown`, then run `wasm-bindgen --target web --out-dir web`
on the resulting `aurora_browser.wasm` and serve `web` over HTTP. A local dev
bundle has been generated; the account-gated flow has not been validated end to end.

## Tasia account gate

The browser flow is: Tasia login, then the user's data, then the viewer's grid
login, then the world. `index.html` starts with `account.mjs`, which asks the
account service (`/viewerauth/session.php`) whether this browser is signed in.
The renderer is only started after a live session, so the offline preview is
never shown as if it were a grid session.

- The service base defaults to `/viewerauth/` on the page's own origin. Change
  it with `<meta name="tasia-viewerauth" content="https://webapi.tasiaviewer.work/viewerauth/">`
  at deployment time. A query parameter cannot replace the configured service;
  HTTPS pages reject HTTP account endpoints.
- "Sign in" opens the account page with `?return=<this page>`. The account page
  only redirects to a return URL on its own origin or in `allowed_origins`
  (`backend/private/config.php`); anyone else falls back to `viewer_url`.
- A cross-origin service needs `allowed_origins` and a compatible
  `SameSite`/`Secure` cookie policy. Same-site subdomains can use a host-only
  API cookie; a shared-domain cookie is not required.
- The grid login and the transport bridge are not connected. The preview says
  so, and the account summary only lists the grids saved in the user's data.

`account.test.mjs` checks the pure helpers in `account-lib.mjs` with Node;
`account.mjs` is the DOM wiring. No credentialed request, grid connection or
real account is needed to run the test.

The separate `probe.mjs` is an offline platform experiment, not a browser build of Tasia Viewer.
It draws a marker with Canvas 2D and forwards normalized viewport, pointer and
keyboard events through a small adapter. It does not load desktop scenes, assets,
settings or credentials, connect to any grid, or claim feature parity.

The earlier adapter remains in the repository for future integration.
`platform.test.mjs` exercises geometry,
input delivery and disposal with fake event targets; run it with Node in an
approved test environment. Neither the tests nor the browser probe have yet
been run.

The separate probe does not integrate with the renderer. A real port still requires
Wasm-compatible dependencies, an asynchronous browser lifecycle, a compatible
GPU renderer and assets, storage, permissions, browser networking and an explicit
protocol/transport design. Preserve the existing permission checks and desktop
features while implementing and validating those pieces. No browser grid
connectivity should be inferred from this experiment.

See [VIEWER_PORT.md](VIEWER_PORT.md) for the source-level integration audit
and the checks required before calling a browser build a working viewer.
# Grid login scaffold

After Tasia account sign-in, the browser shows a local-only grid selector and
HTTP/HTTPS URI field. Grid login is unavailable: the form has no grid password
field, transport, or submission path. HTTP displays a per-URI risk acknowledgement
which is cleared on any edit or selection and is never persisted. It does not
authorize or perform a connection; a future secure bridge must enforce fresh,
explicit per-grid HTTP consent before sending anything.

# Experimental bridge control

The account page leaves `tasia-bridge-wss` empty by default. A deployment may
set it to one fixed trusted WSS endpoint; URL query overrides are not used.
The account service also leaves ticket issuance disabled by default. This is
an experimental assertion fixture, not a grid login or trusted consent system.
It collects no grid password. Account revalidation is periodic, so server-side
session loss can take up to the next check to be detected. Each check suspends
control until it succeeds and fails closed after five seconds. All page modules
are served from the documented `web` root.
