# Browser offline calculator

The entry page loads the viewer's actual Rust `cmdline::calc` module, compiled
as WebAssembly by the isolated `aurora-browser` crate. It does not yet run the
viewer UI or render a world. Run `cargo build -p aurora-browser --target
wasm32-unknown-unknown`, copy
`target/wasm32-unknown-unknown/debug/aurora_browser.wasm` to this directory,
and serve the directory over HTTP. The page makes no grid connections. This
entry and its tests have not yet been built or run.

The separate `probe.mjs` is an offline platform experiment, not a browser build of Tasia Viewer.
It draws a marker with Canvas 2D and forwards normalized viewport, pointer and
keyboard events through a small adapter. It does not load desktop scenes, assets,
settings or credentials, connect to any grid, or claim feature parity.

The earlier adapter remains in the repository for future integration.
`platform.test.mjs` exercises geometry,
input delivery and disposal with fake event targets; run it with Node in an
approved test environment. Neither the tests nor the browser probe have yet
been run.

The desktop application has a Rust event loop and a renderer with native backend
choices; this probe does not integrate with either. A real port still requires
Wasm-compatible dependencies, an asynchronous browser lifecycle, a compatible
GPU renderer and assets, storage, permissions, browser networking and an explicit
protocol/transport design. Preserve the existing permission checks and desktop
features while implementing and validating those pieces. No browser grid
connectivity should be inferred from this experiment.

See [VIEWER_PORT.md](VIEWER_PORT.md) for the source-level integration audit
and the checks required before calling a browser build a working viewer.
