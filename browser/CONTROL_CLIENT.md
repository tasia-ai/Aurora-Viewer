# Synthetic browser control client

`control-client.mjs` uses the browser WebSocket runtime and the typed messages
of `broker_websocket_fixture.rs`. It is not wired to the viewer, a production
authentication service, or a grid. The existing Rust endpoint is a test-only
fixture; it is not a deployable service. Its `AssertionAccepted` reply is an
untrusted browser assertion, **not** authenticated consent or login.

An embedding application supplies an endpoint and an already issued one-use
ticket in memory. The trusted server must enforce ticket expiration and
one-use redemption; this client cannot do so. The endpoint host must come from
trusted integration configuration: WSS validates transport, not whether a
destination is authorized to receive a ticket. It must not log, persist, display, or place the ticket in a
URL. JavaScript strings cannot be securely erased. Endpoint URLs must be WSS;
only an explicit `allowLoopback: true` permits WS on localhost, 127.0.0.1 or
::1 for a local fixture. No endpoint or account service is configured here.
The caller must render the exact returned warning safely as text and obtain
an explicit action before calling `confirm`; this client does not make that
action trustworthy. Cancel, logout and an AbortSignal close the connection.
Closing cannot retract data already sent.
Warnings must exactly match the canonical intended HTTP destination on the wire,
so no alternate visual representation is displayed or confirmed. Credentials,
fragments, control characters and invalid URLs rejected. The finite control
budget closes the connection and raises `ReauthenticationRequiredError`;
the caller must obtain a fresh ticket through its own trusted mechanism.

Run the entirely synthetic in-memory transport tests with:

```
node --test browser/control-client.test.mjs
```

These are not a real-browser or Rust-fixture integration test. For the manual
offline integration harness, see `OFFLINE_INTEGRATION.md`. The browser
WebSocket API buffers complete inbound messages before dispatch, so the size
check limits parsing, not the browser's underlying network allocation. A real
deployment would additionally need server-side size limits, endpoint trust,
origin and account protections, and an independently trusted consent design.
