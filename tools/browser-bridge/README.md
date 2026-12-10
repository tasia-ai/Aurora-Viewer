# Disabled browser bridge process

This independent Cargo workspace must not be added to the desktop workspace or
built together with it. Its optional `bridge-process` feature selects static
info ceilings for both `log` and `tracing` in normal and release configurations.
The lockfile is part of the build contract. Build only this workspace:

```text
cargo test --manifest-path tools/browser-bridge/Cargo.toml --workspace --features bridge-process --locked
cargo build --manifest-path tools/browser-bridge/Cargo.toml --features bridge-process --locked
cargo tree --manifest-path tools/browser-bridge/Cargo.toml --features bridge-process --locked -e features -i log
cargo tree --manifest-path tools/browser-bridge/Cargo.toml --features bridge-process --locked -e features -i tracing
```

Without that feature there is no executable target. With it, startup checks
the compiled facade ceilings and an offline packet validator, then exits 78
without opening a listener or sending anything. The private outbound transport
retains its own unconditional denial. A ceiling alone cannot authorize a
service, guarantee that every dependency uses these facades, or prevent
information from appearing at info or higher levels. Do not remove the denial
without a separate dependency audit, a routing policy and an authorization
boundary. The offline test exercises a real in-memory WebSocket frame and
synthetic log and tracing events; it does not exercise a live HTTP request.
