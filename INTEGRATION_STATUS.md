# Integration status — Tasia Viewer 0.9.14.1

## Baseline

- Upstream baseline: `v0.9.14-beta.20261128.1` / `068846e2285c64f1cbc909095015a299f85ba583`.
- Integration branch: `integration/tasia-viewer-20261128`, not pushed.
- Code validation commit: `9946652d6` (`Use the shared proxy rule for Tasia HTTP clients`); documentation artifacts are added on the same branch afterwards.
- Backup refs: `refs/backup/pre-integration-20261128/...` in both clones; WIP snapshots under `.../wip/`.
- Patch backups: a separate pre-integration backup folder outside the repository, not committed.
- Target locale: **English only**. Other catalogues remain for upstream catalogue completeness, but no non-English locale is a release gate.

## Phases

| Phase | Status | Evidence |
|---|---|---|
| 1 Repository audit and preservation | Complete | audit log, backup refs and patch backups; no unpublished work overwritten |
| 2 Upstream PR review | Complete | `UPSTREAM_PR_REVIEW.md`; 157 open PRs catalogued, 63 priority PRs rechecked and classified once each |
| 3 Integrate existing branches | Complete | 16 integration commits from baseline through `9946652d6`; accepted upstream `#5172` and `#5165` ported |
| 4 Modular architecture / extension safety | Complete as POC | `SECURITY_REVIEW.md`; extension platform is gated, bounded and account-scoped, with named open items |
| 5 Tasia-specific features | Complete / partial as listed | `TASIA_FEATURE_MATRIX.md`; every deferred item has a reason |
| 6 Regression testing | Documented, not green | `TEST_REPORT.md`; English-forced suite has two gesture harness failures; nine demo captures generated and structurally verified, visual acceptance pending |
| 7 Packaging and draft pre-release | Pending human decision | `RELEASE_NOTES.md`; no tag, release or publication has been created |
| 8 Future sync workflow | Ready | described below |

## What is integrated

- Cinematic live planet world map with viewer-local island/elevation mask, classic 2D fallback and private Visit View; no Aurora-only data is written to shared grid fields.
- Native multiscreen floaters, drag-to-detach and monitor-change recovery.
- Sandboxed WASM extension SDK/runtime/manager POC with bounded storage and account-scoped commands.
- Group-chat full-permission texture sharing and inline thumbnails, using the shared permission helpers and RLVa checks.
- Tasia identity, branding, public configuration/update manifests, profile marks, feedback routing, Chat handoff, Feed gallery and package naming.
- Accepted upstream `#5172` build-window parity and `#5165` ray-traced GI foliage fix.
- Proxy-safe HTTP clients for all Tasia network paths; no credentials or capability URLs in the tree.

## Decisions

- No upstream PR/issue mutation, no force-reset and no unpublished-work overwrite.
- Aurora upstream remains a read-only source; Tasia identity lives in this fork.
- A minimal compatibility layer is kept; Tasia-specific code is isolated in modules/crates where practical.
- Planet map replaces selectable Terrain3d. Classic 2D stays; Terrain3d remains internal local reconstruction only.
- `#5133` and `#2297` remain Accepted upstream but are not ported here because of GPU-vendor/device-loss validation and inventory rewrite risk.
- `#4583` is Rejected upstream. The fork keeps its own gated POC as a fork-level product decision, documented in `SECURITY_REVIEW.md`.
- English only is the validation target; a machine-locale Polish failure set is recorded but not treated as a release gate.

## Blockers and pending human actions

1. The two English-forced gesture harness failures remain open; screenshots and checksums are generated in `TEST_REPORT.md` and `artifacts/`, with human visual acceptance still pending.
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
