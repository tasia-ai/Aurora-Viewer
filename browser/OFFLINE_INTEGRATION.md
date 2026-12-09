# Offline browser integration fixture

This is a manual integration test of the actual `control-client.mjs`, the
test-only Rust WebSocket endpoint, private broker and synthetic database. It
does not authenticate a person, contact a grid or connect to the displayed
`example.invalid` destination. It is not a production server or consent flow.
The fixture runs on Linux as a non-root user; the broker uses Unix sockets and
peer credentials. The normal Windows build does not provide this fixture.

In a Linux checkout of this worktree, with the project's Rust dependencies
already installed, run in terminal 1:

```
cargo test --workspace manual_browser_offline_harness -- --ignored --nocapture
```

Wait for `OFFLINE_WS_PORT` and `OFFLINE_TEMP_DIR`. The fixture expires after
five minutes and cleans its temporary database and Unix socket on normal exit.
In terminal 2, from the same checkout:

```
python3 -m http.server 8765 --bind 127.0.0.1 --directory browser
```

Open `http://127.0.0.1:8765/offline-integration.html` in the browser app,
enter the printed port and press Run. Expect PASS for admission, warning,
assertion, cancellation, rejected replay and logout, followed by DONE. This
uses only fixed synthetic one-use values; the warning is a string passed to
the broker, not a navigation. A replay rejection by itself does not prove why
the server closed, so inspect the preceding passes too.

Stop the HTTP server with Ctrl+C. Either wait for the fixture's normal
five-minute exit or Ctrl+C it and remove **only the printed**
`OFFLINE_TEMP_DIR` after verifying that it is the `broker-db-*` directory
created for this run. Close the page. Restart the fixture for another run:
its synthetic tickets are one-use. No process or data needs deployment.
