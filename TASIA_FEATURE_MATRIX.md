# Tasia feature matrix — 0.9.14.1

Target locale: **English only**. The other bundled catalogues are kept only because upstream expects a complete catalogue set; they are not a release target and do not gate validation.

Source of truth: `tasia-ai/tasia-rust@origin/main` `0dd56f3bb53979e3a80662898b4fead99c2e742a` (2026-11-15), plus the unmerged candidate branches listed below. The last published Tasia release is `v0.8.4-beta.20261102.1` (`58694c059521cf5451df0d5bbce20e6518d05531`); `tasia-ai/Aurora-Viewer@origin/main` contains no Tasia product code.

Status legend:

- **Integrated** — committed on `integration/tasia-viewer-20261128` with tests where applicable.
- **Partial** — the safe core is integrated; named follow-up work stays open.
- **Deferred** — deliberately not ported in this release; reason recorded below.
- **Not ported** — source was reviewed and rejected for this integration.
- **Preserved upstream** — upstream work was kept; no Tasia patch was needed.

| Feature | Authoritative source commit(s) | Integration decision | Status and evidence |
|---|---|---|---|
| Tasia identity, public grids, profile marks, news | `bbd3f3156`, `425ebabe7`, `65934dd22`, `6f2ee9c10`, `2cb0c783b`, `386d94055` | Adapt to upstream 0.9.14 settings/news/updater | **Partial** — branding, logo, name-tag/profile marks, login feedback routing and configured profile art integrated (`6f2ee9c10`, `2cb0c783b`, `386d94055`, `65934dd22`); the `83d507a33` welcome override is deferred because its config chain is absent on this base |
| Public configuration and update manifests | `7765b0dc7`, `5e865ef1f`, `e1c0771a7`, `373bc645e`, `6f2ee9c10`, `086cc78f2`, `9946652d6` | Adapt; public data only, no credentials, proxy-aware HTTP | **Integrated** — `tasia_public_config.rs`, HTTPS/443 validation and `configured()` in `aurora-updater/src/feed.rs`; publication remains opt-in |
| Optional QUIC transport with UDP fallback, default off | `124c6c59d` | Adapt to current `aurora-net` session/circuit | **Deferred** — the Tasia transport module is absent from this branch and upstream `main`; the `quinn` crate in `Cargo.lock` is only `reqwest`'s HTTP/3 dependency, not a Second Life protocol QUIC transport. No human network validation is available |
| Multi-screen native floaters and monitor disconnect recovery | `7e83a0231`, `a33e9e67a`, `3ecd956f5`, `d5324187e`, `416ad7b16` | Use the newest patch set; supersedes the old prototype | **Integrated** — `outside.rs`, `window_display.rs`, settings backup and outside tests; monitor changes still require human validation |
| Tasia Chat handoff and live avatar identity | `261ae20b2`, `c7e289ec6`, `298dcf8cb`, `da66bf51f`, `2cb0c783b` | Adapt; keep private profile cleanup | **Partial** — toolbar handoff, UI and configured profile art integrated; isolated browser process work remains outside this release |
| TasiaFeed toolbar gallery and native full-size gallery | `57f9671c1`, `533baa492`, `b6d5830da`, `fd2880c68`, `2cb0c783b` | Adapt to current toolbar/snapshot APIs | **Integrated** — `ui/tasia_gallery.rs`, `app/tasia_gallery.rs`, bounded HTTPS image fetches; English-only validation |
| Feedback form and snapshot social upload | `9289f029e`, `c0327a6f2`, `5b27fd2a6`, `65934dd22`, `9946652d6` | Adapt; publication remains opt-in | **Partial** — native feedback form and routing integrated; snapshot social upload stays deferred because its source is an unmerged local WIP snapshot |
| Tip thank-you replies | `f235dd28c` | Adapt | **Deferred** — no safe 0.9.14 chat dispatch equivalent validated |
| Delete-only Replace Links inventory mode | `5606b7a1b`, `376df4c8c`, `ba16fe287` | Adapt with the shared permission helpers | **Integrated** — protected-folder link filtering in `ui/inventory/replace_links.rs` |
| OpenSim inventory/appearance parity, Admin Mode, host bakes | `9afb7f44f`, `3686d06c7`, upstream PR `#3484`, `ba16fe287` | Adapt; no grid credentials | **Partial (Tasia delta); upstream features preserved** — Aurora's OpenSim reach and Admin Mode are already in the base (`app/admin_status.rs`, `build/admin.rs`, `session/god.rs`, `local_bakes.rs`); only the Tasia-specific delta and `#3484` host bakes are not ported, apart from the local appearance arrival refresh (`ba16fe287`) |
| Map continuity and Tasia update handling | `cc14ea7b0`, `282ee2608`, `362a7d163`, `086cc78f2` | Adapt | **Integrated** — cinematic map commits and Tasia-only manifest updates without upstream fallback |
| `storage.to` release packaging and URL indexes | `4a6301cd1`, `7004568c6`, `ad39a2877`, `386d94055` | Adapt scripts only; draft handoff only | **Integrated (tooling)** — uploader and tests restored; no endpoint or credential configured and no publication performed |
| Startup splash, default off | `2119bf617`, `2aba69b12`, `77e1a193a` | Adapt | **Deferred** — no visible benefit over the current splash and no human acceptance yet |
| Executable/platform identity (`tasia-viewer`) | `dc6ab831c`, `3d0c0aede`, `d7a401199`, `386d94055` | Adapt; verify updater and package names | **Integrated** — Linux/macOS/Windows packaging and release names restored; `3d0c0aede` rename-only hunks were duplicate/deferred |
| Clipboard image import and MP3-to-Vorbis import | `63b73101b`, `aae14aed7`, `0b4443b26` | Adapt | **Deferred** — import paths are permissions-sensitive and need a dedicated validation pass |
| Cinematic live planet world map | local `f4cbc9ca7`, branch commits `d75829046`, `1d1033921`, `362a7d163` | Port full local implementation; no selectable Terrain3d | **Integrated** — planet shader, stereographic grid, viewer-local live mask, classic 2D fallback and Visit View; Terrain3d stays an internal local reconstruction only |
| WASM extension platform / SDK / manager POC | `8d283f4dd`, `392373558`, `ce45f8f93`, `a3164fc9e`, `9ee4eabb6`, `3155e9256`, `22ea8aefe`, `c8d9623ae` | Adapt newest chain after security review | **Integrated as POC** — bounded storage, account-scoped commands and tamper tests; remaining trust-root/rotation/rollback work is recorded in `SECURITY_REVIEW.md` and `KNOWN_ISSUES.md` |
| Group-chat full-permission texture sharing with inline thumbnails | `8d8eb390e`, `3b8594b35`, `9e843fc2f`, `b731b21dd` | Adapt newest thumbnail branch with shared rights helpers | **Integrated** — `held(...) & FULL`, `asset_uuid_shown` and RLVa `@viewtexture` checks preserved |
| Optional dual-panel / Total Commander inventory | `bd8c42f54`, `4a5029b38`, `c1db0a48b` | Adapt only if not superseded by upstream `#4341` | **Not ported (Tasia patch); upstream feature preserved** — native Aurora dual-panel inventory is already in the base (`ui/inventory/view.rs`, `ui/inventory/aurora/toolbar.rs`, `settings.inventory.dual_panel`); the Tasia implementation is not used because it overlaps the upstream inventory explorer |

Unmerged branches deliberately not used as sources: `origin/feature/tasia-extension-framework` (same commit as old `origin/main`, no code), `tasia-rust/integration/tasia-viewer-aurora-beta`, `tasia-rust/integration/tasia-viewer-feed-imports` (superseded by `tasia-rust@main`). Broad stale Tasia commit ranges were inventoried and only the low-risk branding, permission and security hunks listed here were selected.
