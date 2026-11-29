# Tasia public configuration

Tasia Viewer restores the old viewer's public autoconfiguration without its compiled token or a polling client-config service. One bounded startup snapshot is read before the interface is built; every document is optional, so an offline start keeps working.

## Sources

| Source | Default URL | Content |
|---|---|---|
| `config.json` | `https://api.tasiaviewer.work/viewer/config/config.json` | Profile marks, update manifest and feedback form service |
| `grid.xml` | `https://api.tasiaviewer.work/viewer/config/grid.xml` | LLSD grid catalogue merged into the grid selector and resolver |
| `welcome.php` | `https://api.tasiaviewer.work/viewer/welcome.php` | Bounded login welcome text |
| `news.txt` | `https://api.tasiaviewer.work/viewer/config/news.txt` | Bounded login news beside the welcome text |
| `apikeys.php` | `https://api.tasiaviewer.work/viewer/config/apikeys.php` | Rotatable public client identifiers, only with a runtime Bearer token |

`TASIA_PUBLIC_CONFIG_PATH=<file>` reads one local JSON document and skips every network request. `TASIA_PUBLIC_CONFIG_DISABLE=1` skips the whole snapshot. `TASIA_PUBLIC_CONFIG_URL=<url>` replaces only `config.json`; the URL must still be HTTPS on `api.tasiaviewer.work`, port 443, without a query, fragment or embedded credentials. `TASIA_UPDATE_MANIFEST_URL` can provide the update manifest independently. Demo mode and the updater's test environment never fetch: `AURORA_DEMO_TASIA_WELCOME` and `AURORA_DEMO_TASIA_NEWS` inject bounded text for captures.

## Bounds and trust

Remote requests use the shared proxy-aware client, HTTPS only, no redirects, a four-second connect timeout, an eight-second total timeout and per-document limits: 4 MiB for `config.json`, 256 KiB for `grid.xml`, 1,000 bytes for welcome, 16 KiB for news and 64 KiB for client configuration. Welcome and news are then bounded to 1,000 and 600 characters and stripped of control characters. A failed document is logged and ignored; it never blocks login.

All public URLs found in the documents are checked again: HTTPS, host `api.tasiaviewer.work`, port 443, no credentials, query or fragment. System grids, protected Linden endpoints and grid addresses carrying credentials are rejected. A grid catalogue entry is used through its gatekeeper when a Hypergrid link targets it, including an unsaved public default.

## Client configuration and secrets

`apikeys.php` is fetched only when `TASIA_VIEWER_API_TOKEN` is present in the process environment. The token is validated, passed as a runtime Bearer header and never written to settings, cache, logs, source or the executable. No hardcoded old token was copied. The live document was not available during local validation without that runtime token; the viewer therefore falls back to its built-in trusted endpoints and the user's own keys.

`TASIA_FEEDBACK_URL` and `TASIA_FEEDBACK_TOKEN` are runtime overrides for the feedback form; the token may also come from the authenticated client document, never from public JSON. The client keys feed the GIF picker fallback (`giphy`, `giphy_sdk`, `klipy`, gated by `features.gif_picker`), the TasiaFeed snapshot upload endpoint and the trusted Flickr proxy base. The user's own GIF keys always win. No Flickr credential is stored or sent by this module; Flickr stays a proxy-only path.

Profile marks remain cosmetic: the existing nameplate, staff-tag and profile-tag rendering receives an explicitly configured UUID with its title, account type, badge, tooltip and border color. Simulator authority, inventory rights and server-stored profile fields are never changed.

## Validation

Run `cargo test --workspace public_config`, `cargo test --workspace grids::tests`, `cargo test --workspace profile_mark` and the complete repository checks. Demo mode covers the login news with `AURORA_DEMO_TASIA_NEWS`, snapshots with `AURORA_DEMO_SNAPSHOT=tasia-feed|tasia-feed-fail` and Flickr with `AURORA_DEMO_SNAPSHOT=flickr|flickr-fail`. Live provider keys, the authenticated client document and the Flickr proxy-token exchange still require a human with the approved runtime token.
