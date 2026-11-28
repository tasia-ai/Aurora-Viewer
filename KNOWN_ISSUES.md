# Known issues — Tasia Viewer 0.9.14.1

This is a draft pre-release. It is not stable until the human completes grid, GPU and multiscreen smoke tests.

## Validation gates still open

- Human validation is pending after the earlier `its not good yet but i need go sleep we will test again tomorrow` verdict. No grid login or logout was performed by the agent.
- English-forced `check.ps1` has two reproducible gesture-layout test failures; see the English-locale analysis in `TEST_REPORT.md`. Demo screenshots and checksums are generated; human visual acceptance of the screenshots is still pending.
- Grid-only checks remain for the human: login/logout, Hypergrid travel, OpenSim bakes and inventory operations.
- Rendering checks remain for the human on NVIDIA and AMD hardware after the world map and accepted render patches.
- Multiscreen detach/reattach and monitor-disconnect recovery must be checked on the human's monitor layout.

## Non-English locale baseline

The machine-locale run has 28 `pl-PL` text assertion failures; the Polish catalogue is unchanged by this integration. English is the only target locale, so this is recorded as an upstream/environment baseline and is not a release gate. Full test names and examples are in `TEST_REPORT.md`.

## English gesture harness failures

Two synthetic gesture-layout tests fail only when English is forced:

- `ui::layout::gesture::tests::a_block_stays_whole_at_the_edge_of_the_screen`
- `ui::layout::gesture::tests::a_group_follows_the_edges_as_a_block`

They pass under the normal machine locale. The cause is in the test harness: the English hint text changes egui frame timing, `Window::show` briefly returns no response for a group member even though its area rect remains, and the tracker then treats that frame as a closed window. A test-helper fix made the two layout assertions pass but broke the close/minimize assertion, so it was rejected and reverted. The temporary English override and debug instrumentation were also reverted. No viewer-facing group-drag regression has been observed or reported; the automated release gate is still not green and this is an open issue for a later focused harness fix.

## Deferred upstream work

- `#5133` (GPU journal/staging change) and `#2297` (inventory rewrite) are classified Accepted upstream but are not ported here because of GPU-vendor/device-loss risk and inventory regression risk.
- `#4583` is Rejected upstream. This fork intentionally keeps its own gated extension POC as a fork-level product decision.
- Other experimental or large UI/render patches are deferred to avoid visual and performance regressions; the complete six-category classification is in `UPSTREAM_PR_REVIEW.md`.

## Deferred Tasia work

- Tasia's own deltas for optional QUIC transport, startup splash override and host-side OpenSim bakes are not ported. Aurora's OpenSim parity and Admin Mode are already in the base and are preserved; only those Tasia-specific patches are deferred. Tip thank-you replies, clipboard image import and MP3-to-Vorbis import are implemented locally and pending human validation. Sources and status are recorded in `TASIA_FEATURE_MATRIX.md`.
- Snapshot social upload remains an unmerged local WIP snapshot and was not used as a source.
- The isolated browser process for Tasia Chat handoff remains outside this release.

## Extension platform POC

The WASM extension runtime is bounded, account-scoped and signature-checked, but it is still a POC. Open items: owner-pinned trust roots, rotation/revocation/blocklist, rollback tests, migration path and a re-audit after any extension-chain change. See `SECURITY_REVIEW.md`.

## Packaging and distribution

- No tag, GitHub release, upload or stable publication has been created.
- Publication from source is gated by `TASIA_PUBLISH_FROM_SOURCE == 'true'`, which remains unset.
- The public runner at `tasia-ai/tasia-playground` still expects the old executable and package names; it must be adapted before any public distribution.
