# Known issues — Tasia Viewer 0.9.14.1

This is a draft pre-release. It is not stable until the human completes grid, GPU and multiscreen smoke tests.

## Validation gates still open

- Human validation is pending after the earlier `its not good yet but i need go sleep we will test again tomorrow` verdict. No grid login or logout was performed by the agent.
- English-forced `check.ps1` is green after the gesture-harness fix and all later wiring (`10970 passed; 0 failed; 22 ignored`). The demo capture set and checksums are current; human visual acceptance is pending.
- Grid-only checks remain for the human: login/logout, Hypergrid travel, OpenSim bakes, inventory operations, tip replies and real QUIC advertisement/fallback with the user's disable switch.
- Proxy-only checks remain for the human: Flickr connect/status/disconnect/upload with the approved public token, strict URL opening, TasiaFeed upload, GIF fallback with a live runtime key, and bounded welcome/news text on the login panel.
- Rendering checks remain for the human on NVIDIA and AMD hardware after the world map and accepted render patches.
- Multiscreen detach/reattach and monitor-disconnect recovery must be checked on the human's monitor layout.

## Non-English locale baseline

The machine-locale run has 28 `pl-PL` text assertion failures; the Polish catalogue is unchanged by this integration. English is the only target locale, so this is recorded as an upstream/environment baseline and is not a release gate. Full test names and examples are in `TEST_REPORT.md`.

## English gesture harness failures

Two synthetic gesture-layout tests previously failed only when English is forced:

- `ui::layout::gesture::tests::a_block_stays_whole_at_the_edge_of_the_screen`
- `ui::layout::gesture::tests::a_group_follows_the_edges_as_a_block`

They passed under the normal machine locale. The cause was in the test harness: the English hint text changes egui frame timing, `Window::show` briefly returned no response for a group member even though its area rect remained, and the tracker then treated that frame as a closed window. Commit `ec4b10940` adds `.stays_inside()` to the dragged floaters; the focused suite now passes with `17 passed; 0 failed`. The temporary English override and debug instrumentation were reverted. No viewer-facing group-drag regression was retained; the final full English-forced gate is green.

## Deferred upstream work

- `#5133` (GPU journal/staging change) and `#2297` (inventory rewrite) are classified Accepted upstream but are not ported here because of GPU-vendor/device-loss risk and inventory regression risk.
- `#4583` is Rejected upstream. This fork intentionally keeps its own gated extension POC as a fork-level product decision.
- Other experimental or large UI/render patches are deferred to avoid visual and performance regressions; the complete six-category classification is in `UPSTREAM_PR_REVIEW.md`.

## Deferred Tasia work

- Tasia's startup splash override and host-side OpenSim bakes are not ported. Aurora's OpenSim parity and Admin Mode are already in the base and are preserved; only those Tasia-specific patches are deferred. Optional QUIC, tip thank-you replies, clipboard image import, MP3-to-Vorbis import, public autoconfiguration and the grid catalogue are implemented locally and pending human validation. Sources and status are recorded in `TASIA_FEATURE_MATRIX.md`.
- Snapshot social upload is implemented as a TasiaFeed destination plus a proxy-only Flickr path with a public runtime token; the unmerged WIP's direct OAuth, Primfeed and custom-endpoint paths were not used. `apikeys.php` uses the public application token compiled from the release repository variable, with `TASIA_VIEWER_API_TOKEN` as a developer override; tracked sources carry only an invalid placeholder.
- The isolated browser process for Tasia Chat handoff remains outside this release.

## Extension platform POC

The WASM extension runtime is bounded, account-scoped and signature-checked, but it is still a POC. Owner pins, rotation review with explicit acknowledgement, an explicit local blocklist, v1-to-v2 migration and rollback tests are implemented. A fresh adversarial audit is still required after any further change to the extension chain. See `SECURITY_REVIEW.md`.

## Packaging and distribution

- No tag, GitHub release, upload or stable publication has been created.
- Publication from source is gated by `TASIA_PUBLISH_FROM_SOURCE == 'true'`, which remains unset.
- The public runner at `tasia-ai/tasia-playground` still expects the old executable and package names; it must be adapted before any public distribution.
