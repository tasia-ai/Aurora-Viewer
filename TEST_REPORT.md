# Test report — Tasia Viewer 0.9.14.1

Target locale: **English only**. French, Japanese and Polish catalogues are kept for upstream catalogue completeness; they are not release gates.

## Environment

- Branch: `integration/tasia-viewer-20261128`.
- Baseline: upstream `v0.9.14-beta.20261128.1` / `068846e2285c64f1cbc909095015a299f85ba583`.
- Code validation: the final local integration code on this branch, after the clipboard/MP3 import, QUIC, extension-trust, welcome-text and proxy-only Flickr work.
- Build profile: default `dev`, no custom `CARGO_TARGET_DIR`.
- Build gate and shared compiler cache from the repository `.cargo/config.toml`; `.cargo/` is untracked and is not part of the deliverable.

## Automated runs

| Run | Command | Result | Evidence |
|---|---|---|---|
| Final integrated suite, machine locale | `./scripts/check.ps1` | **Red in tests only**: scripts parse, shell hook, task cleanup, `cargo fmt --check` and strict workspace/all-target Clippy passed; `10903 passed; 28 failed; 22 ignored`; `CHECK_EXIT=1`; `FAILED: Tests` | `.scratch/integration/check-final.log` |
| Final integrated suite, English forced | `./scripts/check.ps1` with `system_language()` temporarily forced to `en`, then reverted | **Green**: scripts, shell hook, task cleanup, formatting and strict workspace/all-target Clippy passed; `10953 passed; 0 failed; 22 ignored`; `CHECK_EN_EXIT=0` | `.scratch/integration/check-final-en6.log` |
| Focused gesture suite after harness fix | `cargo test --workspace --locked ui::layout::gesture -- --nocapture` | Passed: `17 passed; 0 failed; 0 ignored; 10936 filtered out` | shell output after commit `ec4b10940` |
| Earlier English-forced gesture failure | old harness without `.stays_inside()` | Two synthetic layout tests failed; fixed by keeping the dragged floater inside the viewport | `.scratch/integration/gesture-en-*.log` |
| Tip thank-you replies | focused workspace test after commit `c922b6c39` | Passed | shell output after the tip commit |
| Clipboard image and MP3 imports | `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo test --workspace --locked import -- --nocapture`; `cargo test --workspace --locked catalog` | Passed: `CLIPPY_EXIT=0`, `TEST_EXIT=0`, 84 passed in one crate and 345 passed / 5 ignored in the viewer | `.scratch/integration/imports-clippy.log`, `.scratch/integration/imports-test.log`, `.scratch/integration/imports-catalog-test.log` |
| Optional QUIC transport | `cargo test -p aurora-net --offline quic --lib`, `circuit::tests`, `login::tests`, `quic_transport::tests`; `cargo clippy -p aurora-net --all-targets --locked --offline -- -D warnings` | Passed: 10, 21, 19 and 6 tests respectively; strict Clippy clean | shell output during QUIC integration |
| Extension trust core | `cargo test -p aurora-extension-runtime --lib --locked` | Passed: `54 passed; 0 failed` | shell output after trust wiring |
| Workspace compile after extension fixes | `cargo check --workspace --all-targets --offline` | Passed | `.scratch/integration/integration-check.log` |
| Welcome and proxy-only Flickr wiring | focused `snapshot::flickr_proxy`, `flickr_demo_modes_are_bounded_and_off_by_default` and workspace `flickr` filters | Passed after the strict bounded-input fix: `12 passed; 0 failed`; demo success and failure captures added | `.scratch/integration/flickr-test-rerun.log` |
| Strict workspace compile/lint after all wiring | `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | Passed; `CLIPPY_EXIT=0` | `.scratch/integration/final-clippy.log` |
| Cinematic world map, earlier feature validation | `cargo test --workspace worldmap`, `catalogue`, `theme_guard`, `planet_shader_is_valid` | Passed: 92 + 34 + 5 + 1 tests | previous world-map scratch logs |
| Proxy-rule regression | strict workspace/all-target Clippy after commit `9946652d6` | Passed | shell output after the proxy fix |

## Machine-locale failure analysis

The 28 failures are the known `pl-PL` baseline caused by the test machine's system locale. They are text assertions only, for example:

- `"So 18 cze 2022 11:19:10"` vs `"Sat 18 Jun 2022 11:19:10"`.
- `"88\u{a0}000"` vs `"88,000"`.
- `Połysk`, `Edytuj`, `Dotknij`, `This being`, `An individual`.

The affected tests are in compact build UI, appearance, blacklist, land, gesture layout, people, place details, sound explorer, groups and RLVa privacy. `git diff 068846e2285c64f1cbc909095015a299f85ba583..HEAD -- crates/aurora-i18n/locales/pl.ftl` is empty; only `en.ftl`, `fr.ftl` and `ja.ftl` changed in this integration. No Polish locale was modified or added as a release target.

## English-locale failure analysis

The two earlier English-forced gesture failures were harness defects, not layout behavior: a drag test let the synthetic floater tear off at the viewport edge, so the group lost its anchor. Commit `ec4b10940` adds `.stays_inside()` to those drags. The focused suite and the final full English-forced suite are green after that fix and after the tip, import, QUIC, extension-trust and welcome/Flickr wiring. No product layout change or diagnostic instrumentation was retained.

## Demo scenarios and captures

Twelve final captures were regenerated in demo mode under `.scratch/captures/integration/`: `classic-2d`, `planet`, `live-islands`, `visit`, `planet-legacy`, `outside`, `extensions`, `group-chat`, `login`, `login-welcome`, `snapshot-flickr` and `snapshot-flickr-fail`. All are valid 958 × 1000 PNGs; every run logged its capture frame and no run logged an error or panic. The agent running this integration could not view image pixels, so visual acceptance remains with the human. Group-chat texture permission behavior is covered by unit tests in `ui/chat.rs`; the capture shows the group conversation shell rather than a synthetic texture message.

## Artifacts

`artifacts/` is regenerated from the final committed HEAD: one source archive `tasia-viewer-0.9.14.1-source-<short-commit>.zip`, twelve captures under `captures/`, and `SHA256SUMS.txt`. The archive is built with `git archive`, and every checksum is verified after generation. `.cargo/` is untracked and excluded.

## Human validation

Pending. The human must perform login/logout, Hypergrid travel, OpenSim bakes, NVIDIA/AMD rendering checks, final cinematic world-map acceptance and multiscreen monitor-change recovery. The agent never logs in or handles grid credentials.
