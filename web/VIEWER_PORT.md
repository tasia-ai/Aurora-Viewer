# Offline browser viewer: integration audit

The platform probe is not the viewer. There is currently no Rust/Wasm viewer
entry point, browser build, or verified browser rendering in this branch.
This audit is based on source inspection, not a build; no local build or grid
connection was attempted.

## Integration boundary

The real application is `app::App` in `crates/aurora-viewer`, started by
`run_viewer` in `src/viewer.rs`. The Android library includes this same crate
root through `src/lib.rs`; that library is currently gated to Android. A browser
entry needs to use the real app and renderer, not the JavaScript probe, while
ensuring the offline demo is selected before any service is started.

`run_viewer` is not currently an offline browser entry: it starts machine ID
collection, a global Rayon pool, native cache/profile housekeeping and
`tasia_public_config::load()` before constructing the app. It also assumes the
event loop returns before doing synchronous shutdown work. An offline entry
must not call this unchanged or rely on environment variables as a network
boundary. Audit the constructors and demo path for background requests too;
disable network at their creation boundary, not just at the login screen.

## Source-level blockers to investigate

* `crates/aurora-viewer/Cargo.toml` selects desktop clipboard, trash, dialogs,
  joystick and HID dependencies for every non-Android target, including Wasm.
  The viewer also has unconditional native-oriented dependencies such as
  keyring, memory mapping and the extension runtime. Target gating dependencies
  alone is insufficient: their call sites require browser implementations or
  explicit offline-disabled paths.
* `crates/aurora-render/Cargo.toml` selects `ash` on every non-macOS target and
  `intel_tex_2` except x86-64 Android. Inspect their call sites and replace or
  gate native paths for Wasm. `src/lib.rs` chooses Vulkan on non-macOS targets;
  that selection is not a browser backend.
* The renderer and app initialization, resource loading, event loop and
  shutdown need an asynchronous browser lifecycle. Browser GPU capabilities
  and required renderer features must be checked against the actual adapter;
  choosing a browser backend alone does not establish that the pipelines work.
* Demo assets, fonts, shaders, input and persistent storage need explicit
  browser delivery and lifecycle handling. Preserve creator permission checks;
  offline demo assets must not relax permissions for real assets.

## Verification gate

Use a remote or otherwise explicitly approved build environment to build the
actual Rust viewer for Wasm and record compiler and dependency errors. Then
serve the resulting bundle locally, with network requests monitored or blocked,
and verify that the viewer's own demo scene renders and accepts input. Until
both are done, do not describe the probe, a successful Wasm compile, or a
blank canvas as a working browser viewer.
