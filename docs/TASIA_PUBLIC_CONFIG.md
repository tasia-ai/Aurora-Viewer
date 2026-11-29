# Tasia public configuration

Tasia Viewer restores the original viewer's public autoconfiguration as a
background service. The login screen starts it once with the network runtime
and polls its results; every document is optional, an unavailable refresh keeps
the last good data, and an offline start keeps working. The public application
token used for `apikeys.php` is a build-time input: release builds inject it,
ordinary users configure nothing, and the source tree contains only an invalid
placeholder.

## Sources

| Source | Default URL | Content |
|---|---|---|
| `config.json` | `https://api.tasiaviewer.work/viewer/config/config.json` | Profile marks |
| `grid.xml` | `https://api.tasiaviewer.work/viewer/config/grid.xml` | LLSD grid catalogue merged into the grid selector and resolver |
| `welcome.php` | `https://api.tasiaviewer.work/viewer/welcome.php` | Login welcome text |
| `news.txt` | `https://api.tasiaviewer.work/viewer/config/news.txt` | Login news beside the welcome text |
| `apikeys.php` | `https://api.tasiaviewer.work/viewer/config/apikeys.php` | Service endpoints, keys and rotation interval, authenticated with the compiled application token or a developer override |

One successful `apikeys.php` response can replace the endpoints of the
profile, grid, news, feedback, update, login-background, TasiaFeed and Flickr
services for the next and later refreshes. Service URLs found in that document
must be bounded HTTPS URLs with no credentials; explicitly overridden startup
URLs and feedback tokens remain host-locked to `api.tasiaviewer.work`. A
disabled service clears its document; a failed fetch leaves the previous one.
Requests retry up to three times with a 250 ms then 500 ms delay. The service
publishes `refresh_after_seconds` from `apikeys.php`, clamped to 300–86,400
seconds; the last good client document is cached and reused at startup.

A valid client document also supplies the rotatable `viewer_update` manifest
URL. The updater adopts it while idle and rechecks immediately when it changes;
`TASIA_UPDATE_MANIFEST_URL` remains an independent runtime or build-time source
for deployments that do not use the service. See
[Tasia update source restoration](TASIA_UPDATE_RESTORATION.md).

`TASIA_PUBLIC_CONFIG_PATH=<file>` reads one local JSON document and skips every
network request. `TASIA_PUBLIC_CONFIG_DISABLE=1` stops the background service.
Demo mode and the updater's test environment never fetch:
`AURORA_DEMO_TASIA_WELCOME` and `AURORA_DEMO_TASIA_NEWS` inject bounded text for
captures.

## Bounds and trust

Remote requests use the shared proxy-aware client, HTTPS only, no redirects, a
four-second connect timeout, an eight-second total timeout and per-document
limits: 4 MiB for `config.json` and the profile marks, 256 KiB for `grid.xml`,
1,000 bytes for welcome, 16 KiB for news and 64 KiB for client configuration.
Welcome and news are then bounded to 1,000 and 600 characters and stripped of
control characters. A failed document is logged and ignored; it never blocks
login.

The welcome and news files keep their own text and location. Their
`<username>` marker, in any letter case, is replaced only when the text is
shown: with the account name typed or stored on the login screen, and with the
logged-in avatar name in the in-world welcome message. An empty name leaves the
marker unchanged. No marker is written back to the public document.

An operator's login background may be fetched from the configured service.
Images are bounded to 8 MiB and 4,096 × 2,160 decoded pixels, checked again
after redirects, cached under `cache/tasia/login-background/`, and drawn with a
cover crop and a soft palette veil. The built-in animated background remains
when no usable image is available.

All public grid addresses are checked again: HTTPS, valid host, no credentials,
query or fragment. System grids and protected Linden endpoints are rejected. A
grid catalogue entry is used through its gatekeeper when a Hypergrid link
targets it, including an unsaved public default.

## Client configuration and public token scope

`apikeys.php` is fetched automatically with the public application token
compiled by `build.rs` from `TASIA_PUBLIC_APP_TOKEN`. The release workflow reads
the repository variable of the same name at build time; ordinary users need no
launch setting. The value is written only into a generated file under `target/`
and then into the compiled binary, never into a tracked source file, and the
build script never prints it. When the variable is absent or malformed, the
generated value is the deliberately invalid placeholder
`<replace-at-build-time>`, so a clean source build skips authenticated
configuration instead of sending a bogus credential. `TASIA_VIEWER_API_TOKEN`
is an optional developer override and wins when valid. Both values use the same
length and character validation and are passed only as a Bearer header to the
trusted HTTPS endpoint; neither is written to settings, logs or tracked source.
No hardcoded old token was copied. Live authenticated configuration needs a
release build with the repository variable set; builds from a clean checkout
fall back to the built-in trusted endpoints and the user's own keys.

`TASIA_FEEDBACK_URL` and `TASIA_FEEDBACK_TOKEN` are runtime overrides for the
feedback form; the token may also come from the authenticated client document,
never from public JSON. The client keys feed the GIF picker fallback (`giphy`,
`giphy_sdk`, `klipy`, gated by `features.gif_picker`), the TasiaFeed snapshot
upload endpoint, and the trusted Flickr proxy base and public identifier. The
user's own GIF keys always win. `TASIA_FLICKR_PUBLIC_TOKEN` is only a developer
override; ordinary users need no Flickr setting. No Flickr credential is stored
or sent by this module; Flickr stays a proxy-only path.

Profile marks remain cosmetic and grid-aware: the UUID is keyed together with
`grid_url` and `grid_name`, with unset and Second Life aliases naming Second
Life, so the record for the connected grid is used. `page_name` is ignored. The
existing nameplate, staff-tag and profile rendering receives an explicitly
configured record with its title, account type, badge, tooltip, tag colour and
banner. Simulator authority, inventory rights and server-stored profile fields
are never changed.

## Validation

Run `cargo test --workspace public_config`, `cargo test --workspace grids::tests`,
`cargo test --workspace profile_mark` and the complete repository checks. The
public-config tests cover the mock application token, developer override
precedence, rejection of the placeholder, the exact username substitution and
refresh bounds. Demo mode covers the login news with
`AURORA_DEMO_TASIA_NEWS`, snapshots with
`AURORA_DEMO_SNAPSHOT=tasia-feed|tasia-feed-fail` and Flickr with
`AURORA_DEMO_SNAPSHOT=flickr|flickr-fail`. Live provider keys, the authenticated
client document, the rotated login background and the Flickr proxy-token
exchange still require a release build with the public token and a human at the
keyboard.
