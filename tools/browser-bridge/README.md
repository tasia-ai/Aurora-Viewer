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

For the intended Linux ingress graph, add `--target x86_64-unknown-linux-gnu`
to the tree commands and inspect `-i tokio-tungstenite` as well. This is a
dependency-resolution check, not a Linux runtime test.

Without that feature there is no executable target. With it, startup checks
the compiled facade ceilings and an offline packet validator, then exits 78
without opening a listener or sending anything. The private outbound transport
retains its own unconditional denial. A ceiling alone cannot authorize a
service, guarantee that every dependency uses these facades, or prevent
information from appearing at info or higher levels. In particular, this is
**not a guarantee that tracing cannot disclose data**: other facade versions,
direct subscribers, other logging mechanisms, and info-or-higher events require
independent auditing. Do not remove the denial
without a separate dependency audit, a routing policy and an authorization
boundary. Startup installs no logger or tracing subscriber and writes only
fixed diagnostic strings to stderr; it must never print arguments, environment,
request details, errors from dependencies, or payloads. The test captures all
levels from both facades and exercises a synthetic, truncated HTTP response on
IPv4 loopback plus a WebSocket handshake, message and close on an in-memory
duplex stream. The latter uses the same async handshake API as private ingress,
but does not exercise the Linux-only private ingress endpoint itself.

The additional `private-unix-integration` feature compiles a direct link from
this isolated binary to the real Linux private ingress. It does **not** make
that link reachable at startup: the binary still always exits 78. Its
non-root socket test covers binding and cleanup; the ingress module's own
admission and broker-loss fixture uses a documented same-UID override and
therefore does not prove production isolation. Dedicated proxy and broker
UIDs, protected ancestor paths, and exclusive descriptor ownership remain
deployment blockers, not properties established by these tests. No credentials
or outbound access are enabled by this feature.
