# Synthetic account browser wiring test

Run `node web/synthetic-account-server.mjs` and open the printed loopback URL
in a browser. The page reports each assertion and ends with
`ALL SYNTHETIC BROWSER TESTS PASSED` or a failure. Stop the server with Ctrl+C.
The server chooses an ephemeral port and serves only files in this web root.

The explicit test page loads the actual `index.html` DOM and `account.mjs` module
graph. Before the module loads, it replaces fetch and WebSocket with in-memory
synthetic doubles and selects a fixed `.invalid` WSS address. It uses invented
values only. Visibility transitions are synthetic DOM events, not native tab
occlusion. It covers socket closure during a warning, overlapping stalled
revalidations and a pending logout. It does **not** test actual TLS, WebSocket
network transport, native browser visibility, the renderer, an account service,
or a grid. The production entrypoint and its disabled-by-default bridge are not
modified. Run only on a trusted local machine.
