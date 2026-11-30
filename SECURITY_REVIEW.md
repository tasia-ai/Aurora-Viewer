# Security review — Tasia Viewer 0.9.14.1

Verdict: **acceptable for a draft pre-release; grid/GPU/multiscreen validation still required**. No grid credentials, capability URLs or private service configuration were handled or added.

Target locale: English only. Non-English catalogues are upstream compatibility data, not a validation target.

## Scope

- No grid credentials, tokens, capability URLs or personal data in source, published logs, drafts or artifacts.
- Assets, inventory IDs and chat content follow the Legacy Viewer permission helpers; stricter is allowed, looser is not.
- No Aurora-only data is written into server-stored assets, object fields, inventory names/descriptions, profiles, chat or IM.
- Extensions are untrusted code: capabilities are explicit, account-scoped, bounded and cannot bypass the shared permission helpers.
- All viewer HTTP clients, including Tasia ones, use the shared proxy-aware client factory.

## Reviewed surfaces

| Surface | Rule | Evidence | Verdict |
|---|---|---|---|
| Group-chat texture sharing | `permissions::held(...) & FULL == FULL` and `asset_uuid_shown`; RLVa `@viewtexture` checked for preview | commits `9e843fc2f`, `b731b21dd`; tests in `ui/chat.rs` | Pass |
| WASM extension platform | signature verification, local owner pins, explicit blocklist, bounded store, account-scoped commands, no raw asset/network/secret capability | commits `9ee4eabb6`, `3155e9256`, `22ea8aefe`, `c8d9623ae`; `docs/extension-platform/capability-security-matrix.md` | Pass for hardened POC; re-audit pending |
| Tasia public services / updater | public documents only, HTTPS/443 on `api.tasiaviewer.work`, no redirects, no embedded credentials, bounded bodies, optional and fail-soft; publication opt-in | `tasia_public_config.rs`, `aurora-updater/src/feed.rs`, `docs/TASIA_PUBLIC_CONFIG.md` | Pass |
| Client configuration | `apikeys.php` is fetched over HTTPS with no token, build variable or launch setting; only bounded client-safe values are accepted and cached in memory; service links are revalidated and user GIF keys win | `tasia_public_config.rs`, `gif_search.rs`; schema and bounded parsing tests | Pass for code; live public configuration pending deployment |
| Tasia HTTP clients | all call sites built with `aurora_proxy::http_client`; HTTPS-only and no-redirect settings preserved | commit `9946652d6`; proxy guard in `check.ps1` | Pass |
| Grid catalogue | LLSD defaults merged into selector/resolver; system grids, protected Linden endpoints and credential-bearing addresses rejected; gatekeeper used for Hypergrid returns | `grids.rs`, `ui/grids.rs`; grid tests | Pass for code; grid validation pending |
| Optional QUIC transport | opt-in, default off; strict advertised host/port, WebPKI, ALPN `opensim-ll/1`; no direct connection around a configured proxy; authenticated `quicready` only over QUIC; UDP fallback without reconnect | `aurora-net/src/quic_transport.rs`, `circuit.rs`, `session.rs`; focused tests | Pass for code; grid validation pending |
| TasiaFeed upload | trusted HTTPS endpoint from runtime config or built-in fallback, bounded JPEG and metadata, strict `tasiaviewer.work` post-URL validation, demo mock never calls the live service | `snapshot/tasia_feed.rs`, `app/snapshot.rs`; focused tests | Pass for code; live validation pending |
| Flickr snapshot upload | fixed HTTPS backend proxy routes, public application key from token-free `apikeys.php`, verifier only in memory, user's final pair in the OS credential store, strict `flickr.com` URL validation, application secret never in the viewer | `snapshot/social_upload.rs`, `backend/public/viewer/flickr`; focused tests | Pass for code; browser consent and upload pending human validation |
| Multiscreen / detached windows | no capability URL or window title used to carry Aurora-only data | commit `416ad7b16`; `outside.rs`, `window_display.rs` | Pass; human monitor validation pending |
| World map live mask | viewer-local reconstruction only; no server writes, no hidden bits in names or assets | commit `362a7d163`; `ui/worldmap/live_mask.rs`, `planet.rs` | Pass; visual acceptance pending |
| Protected-folder links and hidden keys | shared permission rule used in both interface styles; hidden suffix cannot be surfaced as a normal key | commit `ba16fe287`; `ui/inventory/replace_links.rs`, `settings/registry.rs` | Pass |
| Shared weather backend | explicit owner exception on 2026-11-30; JSON files only in our private data dir outside the web root, no credential or login code, admin protected at the HTTPS gateway, no grid asset/name/chat/IM write and no hidden carrier; assignments are grid scoped, and the public payload never lists a people list's members | `backend/private/weather/store.php`, `backend/public/viewer/weather`, `docs/WEATHER_BACKEND.md`; PHP tests in `backend/tests/` | Pass for code; 53 PHP checks passed with a portable PHP 8.6 CLI, deployment and viewer integration pending |
| Release artifacts | checksums, draft-only, no signing key or upload credential in the tree | `RELEASE_NOTES.md`, `artifacts/` | Pass for source artifacts; no binary release published |

## Extension audit details

- Six explicit capabilities only; `FullAccess` excludes `ExtensionStorage`.
- Import-free Wasmi modules: no WASI, filesystem, network, secret or viewer-object imports. A guest returns declarative actions that the host validates and authorizes.
- Guest limits: 16 MiB memory and 1,000,000 fuel.
- Package limits: 32 MiB per file, 64 MiB unpacked, 128 entries and 100:1 compression ratio.
- Non-empty `network_domains` is rejected.
- `signature.json` is detached Ed25519 and never trusted from the package payload itself.
- Account scope is hashed; commands cannot be replayed into another account's storage.
- No raw asset id, inventory item, credential or capability is exposed to a guest.
- A local owner pin binds an extension id to a trusted signing key; it never relaxes signature verification or the explicit unverified/publisher-change acknowledgement.
- Key rotation is reported in the review with the previous key and pin status; trust is never transferred silently. Existing acknowledgement rules remain mandatory.
- A bounded local blocklist by id, key, content hash or archive hash rejects install, update, enable, dispatch and restore; malformed blocklist files fail closed.
- Registry and trust registry migrate from v1 to v2 atomically with rollback on save failure; v1 packages remain valid.

Open POC item, recorded in `KNOWN_ISSUES.md`: a fresh adversarial audit is required after any further change to the extension chain.

## Final checks

1. `git diff 068846e..HEAD` was searched for credential, token, API key, capability URL and e-mail patterns. The only matches are guard tests, rejection rules, documentation about what must never be stored, and `.invalid` / `example.invalid` fixtures. No real secret or personal address was found.
2. No Aurora-only data was added to assets, object fields, inventory names/descriptions, profile texts, chat or IM. The world map mask stays viewer-local.
3. Formatting, strict workspace/all-target Clippy and the English-locale workspace tests are tracked in `TEST_REPORT.md`.
4. Human grid, GPU and multiscreen validation remains mandatory before any stable release. The draft pre-release is not published until the human says to proceed.
