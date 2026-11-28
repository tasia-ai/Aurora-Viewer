# Test report — Tasia Viewer 0.9.14.1

Target locale: **English only**. French, Japanese and Polish catalogues are kept for upstream catalogue completeness; they are not release gates.

## Environment

- Branch: `integration/tasia-viewer-20261128`.
- Baseline: upstream `v0.9.14-beta.20261128.1` / `068846e2285c64f1cbc909095015a299f85ba583`.
- Code validation commit: `9946652d6` (`Use the shared proxy rule for Tasia HTTP clients`).
- Build profile: default `dev`, no custom `CARGO_TARGET_DIR`.
- Build gate and shared compiler cache from the repository `.cargo/config.toml`; `.cargo/` is untracked and is not part of the deliverable.

## Automated runs

| Run | Command | Result | Evidence |
|---|---|---|---|
| Final integrated suite, machine locale | `./scripts/check.ps1` | **Red in tests only**: scripts parse, shell hook, task cleanup, `cargo fmt --check` and strict workspace/all-target Clippy passed; `10903 passed; 28 failed; 22 ignored`; `CHECK_EXIT=1`; `FAILED: Tests` | `.scratch/integration/check-final.log` |
| Final integrated suite, English forced | `./scripts/check.ps1` with `system_language()` temporarily forced to `en`, then reverted | **Red in tests only**: scripts, formatting and strict Clippy passed; `10929 passed; 2 failed; 22 ignored`; `CHECK_EN_EXIT=1` | `.scratch/integration/check-en.log` |
| Focused gesture suite, machine locale | `cargo test --workspace --locked ui::layout::gesture` | Passed: 17 tests | `.scratch/integration/gesture-en-*.log` runs |
| Focused gesture suite, English forced | same command with `system_language()` temporarily forced to `en` | Two synthetic layout tests fail; under machine locale they pass | `.scratch/integration/gesture-en-*.log` |
| Focused gesture harness attempt, English forced | test-helper change registering shown windows from egui area rects | Rejected: `14 passed; 3 failed`; `GESTURE_EN_HARNESS_EXIT=101`; no code retained | `.scratch/integration/gesture-en-harness.log` |
| Cinematic world map, earlier feature validation | `cargo test --workspace worldmap`, `catalogue`, `theme_guard`, `planet_shader_is_valid` | Passed: 92 + 34 + 5 + 1 tests | previous world-map scratch logs |
| Proxy-rule regression | strict workspace/all-target Clippy after commit `9946652d6` | Passed | shell output after the proxy fix |

## Machine-locale failure analysis

The 28 failures are the known `pl-PL` baseline caused by the test machine's system locale. They are text assertions only, for example:

- `"So 18 cze 2022 11:19:10"` vs `"Sat 18 Jun 2022 11:19:10"`.
- `"88\u{a0}000"` vs `"88,000"`.
- `Połysk`, `Edytuj`, `Dotknij`, `This being`, `An individual`.

The affected tests are in compact build UI, appearance, blacklist, land, gesture layout, people, place details, sound explorer, groups and RLVa privacy. `git diff 068846e2285c64f1cbc909095015a299f85ba583..HEAD -- crates/aurora-i18n/locales/pl.ftl` is empty; only `en.ftl`, `fr.ftl` and `ja.ftl` changed in this integration. No Polish locale was modified or added as a release target.

## English-locale failure analysis

The English-forced full suite leaves two failures:

- `ui::layout::gesture::tests::a_block_stays_whole_at_the_edge_of_the_screen`
- `ui::layout::gesture::tests::a_group_follows_the_edges_as_a_block`

Both pass in the normal machine-locale run and fail in a focused filtered run when English is forced, so this is reproducible and not full-suite parallel flakiness. The failures are in the synthetic gesture test harness: changing the English window title/hint text changes egui's frame timing, and `Window::show` stops returning a response for a group member while its area rect still exists. The tracker then treats that frame as a closed window and loses the group anchor. A test-helper attempt to register shows from egui area rects fixed the two layout assertions but broke `closing_or_minimizing_a_window_frees_it`, so it was rejected and reverted. No product layout code or diagnostic instrumentation is retained. This remains an open automated release gate, tracked in `KNOWN_ISSUES.md`.

## Demo scenarios and captures

Nine final captures were generated in demo mode under `.scratch/captures/integration/`: `classic-2d`, `planet`, `live-islands`, `visit`, `planet-legacy`, `outside`, `extensions`, `group-chat` and `login`. All are valid 958 × 1000 PNGs; every run logged its capture frame and no run logged an error or panic. The agent running this integration could not view image pixels, so visual acceptance remains with the human. Group-chat texture permission behavior is covered by unit tests in `ui/chat.rs`; the capture shows the group conversation shell rather than a synthetic texture message.

## Artifacts

`artifacts/` contains the source archive `tasia-viewer-0.9.14.1-source-<short-commit>.zip`, copies of the nine captures under `captures/`, and `SHA256SUMS.txt`. The archive was made from the committed branch HEAD; `.cargo/` is untracked and excluded. Every checksum in `SHA256SUMS.txt` was re-verified after generation.

## Human validation

Pending. The human must perform login/logout, Hypergrid travel, OpenSim bakes, NVIDIA/AMD rendering checks, final cinematic world-map acceptance and multiscreen monitor-change recovery. The agent never logs in or handles grid credentials.
