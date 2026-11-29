# Tasia Viewer 0.9.14.1 — draft pre-release notes

Base: upstream Aurora Viewer `v0.9.14-beta.20261128.1` (`068846e2285c64f1cbc909095015a299f85ba583`).
Integration branch: `integration/tasia-viewer-20261128` (not pushed).

This is a **draft pre-release**, not a stable release. It integrates the current Tasia feature set onto the newer upstream base. Grid, GPU and multiscreen validation by the human is still required. English is the only target locale.

## Highlights

- Cinematic live planet world map with a viewer-local grid-derived land/elevation mask, classic 2D fallback and a private local Visit View. Terrain3d remains internal reconstruction only.
- Tasia identity: branding, logo, login/news feedback routing, bounded public grid/profile configuration, welcome/news, profile marks, update feed and executable/package naming.
- Extensions: sandboxed WASM SDK, runtime, manager and bounded storage with account-scoped commands, owner pins, rotation review, local blocklist and migration/rollback tests. Still a POC with the limits in `SECURITY_REVIEW.md`.
- Communication: Tasia Chat handoff, Feed gallery, feedback form and group-chat texture sharing with inline thumbnails under the Legacy Viewer permission helpers.
- Multiscreen: native detachable floaters, drag-to-detach and detached-window recovery across monitor changes.
- Inventory/BOM/OpenSim: upstream bake-on-mesh parity, OpenSim support and Admin Mode preserved; Tasia protected-folder link rule and local appearance arrival refresh added.
- Optional tip thank-you replies in nearby chat, disabled by default with a ten-second throttle.
- Clipboard image staging and MP3 batch upload with mono 44.1 kHz decode, bounded segments and a results notecard.
- Optional QUIC transport, default off, with UDP fallback, proxy refusal and authenticated readiness; public client keys from a compiled application token with a runtime developer override; public welcome/news in login; TasiaFeed snapshot upload and proxy-only Flickr upload with a public runtime token that is never persisted.
- Upstream accepted PRs `#5172` (Build window parity) and `#5165` (ray-traced GI foliage sparkle) ported.

## Upstream review

All priority upstream PRs were fetched and classified in `UPSTREAM_PR_REVIEW.md`. Accepted and adapted items were applied as local patches where safe; deferred and rejected items are documented with reasons. `#5133` and `#2297` remain Accepted upstream but were not ported in this release.

## Verification

Automated validation, English-only test results, demo captures and checksums are recorded in `TEST_REPORT.md` and under `artifacts/`. The final full English-forced suite is green (`10970 passed; 0 failed; 22 ignored`), with strict Clippy, focused feature suites, the new login-news/grid/TasiaFeed demo scenarios and verified checksums. Human validation is tracked in `KNOWN_ISSUES.md` and `INTEGRATION_STATUS.md`.

## Important

- No grid credentials, capability URLs or unpublished private service configuration are included.
- Publication from source remains gated by `TASIA_PUBLISH_FROM_SOURCE == 'true'`; no tag, release or upload was created.
- Do not publish this draft as a stable release until the human signs off on grid, GPU and monitor behaviour.
