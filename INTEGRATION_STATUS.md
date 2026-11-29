# Integration status — Tasia Viewer 0.9.14.1

## Baseline

- Upstream baseline: `v0.9.14-beta.20261128.1` / `068846e2285c64f1cbc909095015a299f85ba583`.
- Integration branch: `integration/tasia-viewer-20261128`, not pushed.
- Code validation: the final local integration code on this branch, including the clipboard/MP3 import, QUIC, extension-trust, public autoconfiguration, grid catalogue, TasiaFeed, GIF fallback and proxy-only Flickr work; no push was made.
- Backup refs: `refs/backup/pre-integration-20261128/...` in both clones; WIP snapshots under `.../wip/`.
- Patch backups: a separate pre-integration backup folder outside the repository, not committed.
- Target locale: **English only**. Other catalogues remain for upstream catalogue completeness, but no non-English locale is a release gate.

## Phases

| Phase | Status | Evidence |
|---|---|---|
| 1 Repository audit and preservation | Complete | audit log, backup refs and patch backups; no unpublished work overwritten |
| 2 Upstream PR review | Complete | `UPSTREAM_PR_REVIEW.md`; 157 open PRs catalogued, 63 priority PRs rechecked and classified once each |
| 3 Integrate existing branches | Complete | 16 integration commits from baseline through `9946652d6`; accepted upstream `#5172` and `#5165` ported |
| 4 Modular architecture / extension safety | Complete as hardened POC | `SECURITY_REVIEW.md`; gated, bounded, account-scoped, owner pins, rotation review, local blocklist, v1→v2 migration and rollback tests; fresh adversarial audit still open |
| 5 Tasia-specific features | Complete / partial as listed | `TASIA_FEATURE_MATRIX.md`; QUIC, welcome text and proxy-only Flickr upload implemented locally; splash override and host bakes remain deferred with reasons |
| 6 Regression testing | Complete locally; human validation pending | `TEST_REPORT.md`; full English-forced `check.ps1` green (`10970 passed; 0 failed; 22 ignored`), strict Clippy green, final demo captures including TasiaFeed and grid manager |
| 7 Packaging and draft pre-release | Pending human decision | `RELEASE_NOTES.md`; no tag, release or publication has been created |
| 8 Future sync workflow | Ready | described below |

## What is integrated

- Cinematic live planet world map with viewer-local island/elevation mask, classic 2D fallback and private Visit View; no Aurora-only data is written to shared grid fields.
- Native multiscreen floaters, drag-to-detach and monitor-change recovery.
- Sandboxed WASM extension SDK/runtime/manager POC with bounded storage and account-scoped commands.
- Group-chat full-permission texture sharing and inline thumbnails, using the shared permission helpers and RLVa checks.
- Tasia identity, branding, bounded public configuration/update manifests, grid catalogue, welcome/news, profile marks, feedback routing, Chat handoff, Feed gallery and package naming.
- Accepted upstream `#5172` build-window parity and `#5165` ray-traced GI foliage fix.
- Proxy-safe HTTP clients for all Tasia network paths; no credentials or capability URLs in the tree.
- Optional tip thank-you replies with a ten-second throttle, and clipboard image / MP3 batch imports with a results notecard.
- Optional QUIC transport with UDP fallback, proxy refusal and authenticated readiness; default off and no automatic reconnect.
- Public client keys from authenticated `apikeys.php`, public-config welcome/news in the login panel, TasiaFeed snapshot upload and proxy-only Flickr upload; the public application token is compiled from the repository variable and never persisted in settings or source.

## Decisions

- No upstream PR/issue mutation, no force-reset and no unpublished-work overwrite.
- Aurora upstream remains a read-only source; Tasia identity lives in this fork.
- A minimal compatibility layer is kept; Tasia-specific code is isolated in modules/crates where practical.
- Planet map replaces selectable Terrain3d. Classic 2D stays; Terrain3d remains internal local reconstruction only.
- `#5133` and `#2297` remain Accepted upstream but are not ported here because of GPU-vendor/device-loss validation and inventory rewrite risk.
- `#4583` is Rejected upstream. The fork keeps its own gated POC as a fork-level product decision, documented in `SECURITY_REVIEW.md`.
- English only is the validation target; a machine-locale Polish failure set is recorded but not treated as a release gate.

## Blockers and pending human actions

1. Automated gates are green locally: full English-forced suite (`10970 passed; 0 failed; 22 ignored`), strict Clippy, focused feature suites and regenerated demo captures. Human visual, grid, GPU, monitor and release-token validation is still pending.
2. The human must validate the viewer in demo/grid as listed in `KNOWN_ISSUES.md`; the agent never logs in or handles credentials.
3. Draft pre-release creation waits for the human's decision after the agent says "ready".
4. The public runner at `tasia-ai/tasia-playground` must be adapted to the new executable/package names before any public distribution.
5. No push, upstream PR, merge, tag or stable release without explicit approval.

## Future sync workflow

1. Fetch the new upstream tag and re-run the authoritative PR catalogue classification; preserve the six-category verdict per examined PR.
2. Rebase the Tasia patch set only when requested, keeping the compatibility layer and English-only validation.
3. Re-run the shared proxy/theme/permission guards, the full workspace tests in English and the demo scenario list.
4. Compare visible UI and rendering against the Legacy Viewer before accepting any new upstream UI/render patch.
5. Ask for human validation, then create or publish anything release-facing only after explicit approval.
