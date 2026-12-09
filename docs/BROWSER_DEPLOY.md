# Browser viewer deployment (one server)

> **Bridge admission is not ready for deployment.** Ticket issuance is
> disabled by default; do not enable `bridge_ticket_issuance`. The future
> broker must run inside the account service's database security boundary and
> expose only a narrowly scoped, permission-restricted private Unix socket to
> the bridge identity. The bridge must have no access to the database, its
> directory, WAL or backups. The broker must authenticate the local peer,
> redeem once in an immediate transaction, and revalidate the backing session
> throughout any admission lifetime. Never log ticket values, request or
> response bodies containing them, or session hashes. The components are not
> a deployed service; deployment validation and independent security review
> remain outstanding.
> A disconnected Linux stream helper checks the connection-time kernel peer UID
> and bounded frames. This does not authenticate an executable or the current
> writer after descriptor passing; the bridge needs a dedicated non-root UID
> that no unrelated workload can use. The helper creates no listener and does
> not provide any of the missing broker duties.
> A separate connection-bound loop has a deny-all default and a bounded SQLite
> worker adapter and preopened-listener helper, but no bridge integration.
> `broker_config` only checks explicit non-root, distinct numeric UIDs and an
> absolute database path. It does not open a database or start a listener, and
> a valid configuration is not evidence that the database or socket is private.
> Unix peer credentials identify the original connecting process, not a later
> recipient of a passed descriptor. Filesystem mode checks alone cannot prove
> isolation in the presence of ACLs, mounts, privileged processes, or a
> replaceable path. Do not treat this validator as a deployment gate.
> It does not establish that an active bridge disconnects on revocation.
> The human reports that the checksum-verified standalone bundle for listener
> commit `ae1c6f15e` passed 23 tests without failure on Debian 13 as a non-root
> user. Socket provisioning, directory and database permissions, service
> integration and independent security review remain unvalidated.
> The human also reports that the checksum-verified standalone source bundle
> for `a74afd566` passed 33 Rust tests on Debian 13 as non-root, and its
> synthetic process harness passed startup, UID rejection, shutdown, retained
> queue and descriptor rejection. Actual systemd tests and successful
> cross-UID login remain pending.
> The direct-child worker supervisor prototype is disabled in normal builds:
> descendants can escape and cleanup can hang. A replacement needs containment,
> bounded failure reporting, trusted executable/script permissions and a
> cancellation-safe transaction contract. Dropping a timed-out authority
> future does not roll back external work: a late commit may consume a ticket,
> but must never grant authorization or leave an active connection.
>
> Schema 3 stores `bridge_tickets` with a SHA-256 ticket hash, the backing
> session hash and creation/expiry timestamps. Tickets last at most 30 seconds,
> with at most four outstanding per session and at most one issuance per
> second per account across sessions. This is not a cross-account rate limit,
> a connection limit or ongoing session validation. A public POST issuance route uses
> the account's existing Origin, CSRF and live-session checks; internal PHP
> redemption consumes the ticket and checks session expiry and idle timeout
> in the same write transaction. There is no public redemption endpoint.
> A private PHP helper can recheck a redeemed binding, but it is not wired to
> the Rust loop or bridge. Its answer is point-in-time, not a revocation-proof
> lease; do not send the binding to the bridge, browser, logs or diagnostics.

## Experimental account broker entrypoint

The Linux `account-broker` binary is disabled by default: it requires the
`account-broker-service` build feature and is not installed, enabled or started
by this repository. It accepts exactly two arguments: the dedicated bridge's
decimal numeric UID and an absolute path to the existing account SQLite database.
The account service must itself run under a different, non-root effective UID.
No database is created. Errors are deliberately generic.

For an offline Linux test as a non-root user, build the binary with
`cargo build -p aurora-net --features account-broker-service --bin account-broker`
and run `python3 scripts/test-account-broker-linux.py target/debug/account-broker`.
The harness uses a synthetic temporary database and Unix sockets only; it tests
startup, rejection of a different peer UID, shutdown, descriptor rejection and
the retained-listener queue behavior of a synthetic supervisor. The latter is
not a systemd integration test. The human reports that the checksum-verified
`a74afd566` standalone bundle passed 33 Rust tests and the synthetic process
harness on Debian 13 as non-root, including the retained-queue case. A
successful cross-UID login and actual systemd integration remain untested.

The only supported activation is a trusted service manager passing one listening
Unix stream socket as descriptor 3, with `LISTEN_PID` equal to this process and
`LISTEN_FDS=1`. Missing, extra or wrong-family descriptors fail closed. No IP
listener is created. SIGTERM or SIGINT closes the broker's listener descriptor
and cancels its sessions, not the manager's copy or its endpoint. A stuck SQLite
worker cannot be forcibly stopped, so the supervisor must not start a replacement
while the old process remains alive.

Before any deployment, independently review the code and verify the service
manager, socket ownership, modes, ACLs and every parent directory; verify the
database, its directory, journal, WAL, shared memory and backups are inaccessible
to the bridge UID. Use a dedicated bridge UID with no unrelated workloads.
Socket peer checks only identify the connection-time UID: a connected descriptor
can be passed to another process, which is an accepted residual risk inside this
trust boundary. This entrypoint neither enforces those deployment controls nor
provides bridge integration or a revocation-proof lease. Do not enable ticket
issuance or deploy it before independent security review and integration tests.

### Disabled systemd review examples

`packaging/examples/account-broker.{service,socket}.example` are review
materials, not installed units. They have no install target, contain placeholder
paths and identities, and the service deliberately supplies bridge UID 0, which
the binary rejects. No script installs or enables them. Their directives are
not yet tested against a system manager or the Debian 13 sandbox.

For a future isolated test, a reviewer must provision a static non-root account
service identity and a distinct dedicated non-root bridge UID and group. The
bridge group must not grant access to the database. The sample service drops
capabilities, uses `NoNewPrivileges`, a private network namespace, AF_UNIX-only
socket creation and a mostly read-only filesystem; these are defense in depth,
not proof that other workloads cannot reach private data. Check actual effective,
permitted, inheritable, ambient and bounding capability sets, supplementary
groups, sandbox support, namespaces, mounts and policy on the target system.

Before any activation, pre-create the socket's parent directory under a trusted
root-owned location with traversal for only the dedicated bridge identity;
ensure neither the bridge nor unrelated users can replace any parent or socket.
The sample's `DirectoryMode` does **not** set the required group on an existing
directory, and `SocketMode` alone does not establish access control. Independently
check ownership, every ancestor, access and default ACLs, mount and MAC policies,
and test both permitted and denied access using the actual identities.

The SQLite database and its directory must be writable by the account identity
and inaccessible to the bridge, including its journal, WAL, shared memory,
backups and any alternative paths or mounts. Verify creation permissions as well
as existing files, inherited/default ACLs and PHP-FPM's account-side access.
The example's `ReadWritePaths` is a sandbox allowlist, not a permission grant or
an isolation guarantee. Do not copy real data into tests.

Systemd retains its listening descriptor for `Accept=no`. Stopping or restarting
only the service leaves the socket unit able to queue and trigger activation;
`Restart=no` does not stop socket-triggered activation. `FlushPending=yes` asks
systemd to discard pending connections after service exit, but does not stop new
connections from arriving or activating it afterwards. To disable admission,
stop the socket unit first, then stop the service and verify both are inactive,
the process and all copies of the descriptor have exited, and the endpoint is
not accessible. `RemoveOnStop=yes` removes the pathname on socket stop; it does
not close independently held descriptors. Do not start a replacement until the
old process has actually exited. Treat a timeout or unknown process state as a
failure requiring operator investigation.

Before deployment, run an independent integration test in a disposable Debian
13 VM with **synthetic data only**: verify unit parsing and all sandbox
directives, the intended and denied UIDs, database/WAL/ACL isolation and socket
parent permissions; queue connections across service exit and confirm
`FlushPending=yes` rejects those pending at exit; separately verify connections
arriving afterwards may reactivate the service, and verify socket-first shutdown
prevents that. Exercise crash, SIGTERM, startup failure, stalled-worker and
restart paths, checking that no two broker processes run at once. These tests
must establish actual manager behavior; the synthetic Python harness does not.
Systemd's [socket](https://www.freedesktop.org/software/systemd/man/latest/systemd.socket.html)
and [execution](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
manuals describe the directives; check the target system's installed version.

The browser viewer and the Tasia account service can share one machine and one
IP address: nginx routes the two host names by `server_name`, and one TLS
certificate covers both. No second server and no render farm are involved; the
browser renders on the user's own GPU, the server only serves the page and the
account API.

| Host | Contents | Served by |
|---|---|---|
| `web.tasiaviewer.work` | the static page of `web/` (the viewer bundle) | nginx, static files |
| `webapi.tasiaviewer.work` | `backend/public`, including `/viewerauth/` | nginx + PHP-FPM |

Both host names point at the same A record. The old name `api.tasiaviewer.work`
works too: use one name everywhere (DNS, nginx, the page's `<meta>`,
`allowed_origins`), never two.

## DNS and TLS

```
web.tasiaviewer.work     A     <server IP>
webapi.tasiaviewer.work  A     <server IP>
```

One certificate with both names (SNI lets nginx choose the right server block):

```bash
certbot --nginx -d web.tasiaviewer.work -d webapi.tasiaviewer.work
```

## Directory layout

```
/srv/tasia/
├── web/                      # contents of the repository's web/ (static)
│   ├── index.html
│   ├── account.mjs
│   ├── account-lib.mjs
│   ├── viewer.mjs
│   ├── probe.css
│   ├── aurora_browser.js     # generated by wasm-bindgen
│   └── aurora_browser_bg.wasm
├── backend/
│   ├── public/               # nginx root of webapi (only this is public)
│   │   └── viewerauth/
│   └── private/              # config.php and account-data/ (never public)
│       ├── config.php
│       └── account-data/     # accounts.sqlite3, its WAL and shm files
└── account-data/             # alternative data_dir, also outside the roots
```

`backend/private` stays outside the `webapi` document root. The SQLite
database and its WAL files must be writable by the PHP-FPM user and readable by
nothing else.

```bash
install -d -o www-data -g www-data -m 700 /srv/tasia/account-data
install -o root -g www-data -m 640 /path/to/config.php /srv/tasia/backend/private/config.php
```

Build the browser bundle from the repository (`web/README.md`): compile
`aurora-browser` for `wasm32-unknown-unknown`, then run
`wasm-bindgen --target web --out-dir web`. Copy the whole `web/` directory to
`/srv/tasia/web/`. Without that build the page still loads the account gate,
and the renderer reports that its bindings are unavailable.

## nginx: `web.tasiaviewer.work`

```nginx
server {
    listen 443 ssl http2;
    server_name web.tasiaviewer.work;

    root /srv/tasia/web;
    index index.html;

    # Modules need a JavaScript MIME type; wasm-bindgen needs application/wasm.
    types {
        include mime.types;
        text/javascript mjs;
        application/wasm wasm;
    }

    location / {
        try_files $uri $uri/ =404;
        add_header Cache-Control "no-cache";
    }
}
```

`Cache-Control: no-cache` keeps a stale page or module from outliving a deploy.
Replace it with long immutable caching only for content-hashed files.

## nginx: `webapi.tasiaviewer.work`

**Security warning:** the historical example below is not an admission control
configuration and must not be used to expose the account service publicly.
Login remains disabled by default. See the inert, loopback-only admission
example and deployment gates in [Account admission](#account-admission).

```nginx
server {
    listen 443 ssl http2;
    server_name webapi.tasiaviewer.work;

    root /srv/tasia/backend/public;   # never backend/private
    index index.php;

    client_max_body_size 64k;         # the service limits bodies to 16k

    location /viewerauth/ {
        try_files $uri $uri/ /viewerauth/index.php?$query_string;
    }

    location ~ \.php$ {
        include fastcgi_params;
        fastcgi_pass unix:/run/php/php8.3-fpm.sock;   # your PHP version
        fastcgi_param SCRIPT_FILENAME $document_root$fastcgi_script_name;

        # Required: without it PHP sees http:// and its own origin check
        # rejects same-origin POSTs as origin_not_allowed.
        fastcgi_param HTTPS on;
        fastcgi_param HTTP_X_FORWARDED_PROTO $scheme;
    }

    location ~ /\. { deny all; }
}
```

The `/viewerauth/` location has no PHP handler of its own: `try_files` falls
through to `index.php`, and the `\.php$` block runs it. The other entry points
(`login.php`, `session.php`, …) are served by the same block.

### Account admission

`backend/deployment/account-admission.nginx.example` is an **inactive
illustration**, not an installer or a public deployment. In the example's own
locations, `satisfy all` prevents an inherited `satisfy any` from overriding
`deny all` for account PHP requests; its fallback returns 404. This is not
independent of the enclosing configuration: other locations, rewrite rules,
error handlers, listeners, or changed access directives can bypass it. It binds
loopback and neither enables account login,
registration nor the bridge. Its separate per-address and aggregate rate and
concurrency zones are shared by workers in one nginx instance. The example
values are conservative starting points, not measured capacity or a guarantee
of availability. Exhausted admission zones reject requests; shared IPs share a
quota, and distributed traffic can exhaust the global quota. These controls do
not prevent network saturation or slow connections before request headers are
complete. PHP-FPM must also have a bounded dedicated pool and queue; verify its
actual resource limits and isolation.

The illustration assumes nginx directly receives the client TCP connection,
with no upstream proxy and no inherited real-IP rewriting. It does not trust
forwarded headers. The application's `REMOTE_ADDR` must be that verified peer.
If any CDN, load balancer or other proxy is used, stop: its trusted CIDRs,
header handling and network bypass prevention need a separately reviewed
configuration. Never trust arbitrary client-provided forwarding headers.

Before adapting anything for the approved single-server architecture, keep a
network access restriction in place and obtain independent security review.
Inspect the *complete* nginx configuration for competing virtual hosts,
locations, rewrites, `satisfy`, access rules, error handlers, inherited real-IP
settings and alternate PHP handlers.
Every route to the account code must pass the same limits; the old generic PHP
location above otherwise provides a bypass. Protect both IPv4 and IPv6, direct
access to PHP-FPM and all other listeners. Set up valid TLS, a dedicated bounded
PHP-FPM pool and safe error handling before any controlled testing. Account
access and error logs are disabled in the illustration because nginx error
messages can contain request lines, including sensitive query strings. Audit
logs at every other layer (including PHP-FPM, proxies and monitoring); never
record request bodies, authorization headers, cookies, query strings or
credentials. Disabling nginx error logs reduces observability.

Run `nginx -t` against the complete target configuration before any reload,
and test in a disposable isolated environment with synthetic data: direct and
forwarded client addresses, all account routes and bypass attempts, rate and
concurrency rejection, slow requests, exhausted zones and logging. Recheck
after changes or reloads. No test here establishes production readiness, and
the public-deployment block below still applies.

## Private configuration

Create `backend/private/config.php` outside the web root:

```php
'account' => [
    'data_dir' => '/srv/tasia/account-data',
    'allow_registration' => false, // explicitly set true to enable public registration
    'allowed_origins' => [
        'https://web.tasiaviewer.work',
        'https://webapi.tasiaviewer.work',   // guards the origin check
    ],
    'viewer_url' => 'https://web.tasiaviewer.work/',
    'cookie_secure' => true,
    'cookie_samesite' => 'Lax',
    'cookie_path' => '/',
    // No cookie_domain: the cookie stays host-only on webapi, which is
    // stricter. Both names are the same site (tasiaviewer.work), so Lax
    // still sends it on the page's credentialed fetch.
],
```

Requirements: PHP 8.0+ with `pdo_sqlite`. The service answers `503` when the
extension is missing or the data directory is unusable; it never falls back to
an unlocked file.

Public registration is disabled when `allow_registration` is missing, false,
or not the boolean `true`. Setting it to `false` hides the registration tab and
the registration endpoint refuses requests; existing accounts can still sign in
when login is enabled.
Set it to `true` only when public sign-up is intended. This is a change from
the previous missing-setting default of enabled.

### Account service: public deployment blocked

Login is disabled by default; `account.allow_login` must be the boolean `true`
to enable it. Existing deployments must opt in explicitly. This switch does
not revoke existing sessions. Registration remains separately disabled by
default and also requires login to be enabled, because registration creates a
session. Unauthenticated session responses report the public login policy, not
account existence. Neither opt-in means the service is ready for public deployment.

The login throttle reserves every attempt, including successes, in one SQLite
transaction: 10 per normalized name, 10 per client address and 200 globally,
each over a 15-minute fixed window. Registration shares the global budget
before password hashing. Unknown names follow the same rules.
The global limit bounds password verification and new login buckets even when
addresses and names are rotated. All service instances must share the same
SQLite database for these limits to apply together. Storage errors fail closed.

These limits trade availability for protection: an attacker can temporarily
lock a targeted name or exhaust the global quota, and shared addresses share
their quota. Fixed windows permit bursts around their boundary. `REMOTE_ADDR`
must be established by a correctly configured trusted proxy, never a forwarded
header supplied directly by a client; otherwise clients may share a quota or
spoof addresses. Name and global limits do not depend on address authenticity.
Disabling registration does **not** protect existing accounts from login attacks.
In particular, only 200 distributed requests can deny all new logins for the
remainder of the window. Blocked requests also still consume web workers and
database reads; the read-only fast rejection reduces, but does not eliminate,
SQLite writer contention. **Do not expose this service publicly** until an
independently reviewed, abuse-resistant admission system and capacity controls
are deployed. A gateway or network restriction is required in the meantime.

Before public exposure, operators should use a trusted access gateway or
network restriction for the account service where feasible, monitor abuse
without logging passwords or session tokens, and require unique, strong
passwords. Gateway controls must remain accessible to legitimate users; they
are additional deployment controls. The account service has not completed a
security review and must not be presented as fully protected against distributed
attacks.

Point the page at the API host in `web/index.html`:

```html
<meta name="tasia-viewerauth" content="https://webapi.tasiaviewer.work/viewerauth/">
```

`allowed_origins` must contain the exact page origin, and the page's `return`
URL is only honoured for the service origin or an allowed origin, with
backslashes, userinfo and control characters rejected.

## Verify

```bash
# The page and the API answer, without any account or grid credential.
curl -sI https://web.tasiaviewer.work/ | head -1              # 200
curl -s  https://webapi.tasiaviewer.work/viewerauth/ | head -1 # HTML
curl -si https://webapi.tasiaviewer.work/viewerauth/session.php | head -1  # 401
curl -si -X OPTIONS https://webapi.tasiaviewer.work/viewerauth/login.php \
  -H 'Origin: https://web.tasiaviewer.work' | grep -i access-control-allow-origin
```

`session.php` without a cookie returns `401 {"error":"session_invalid"}`, which
is a healthy service, not an error. Creating an account and signing in is done
by a person in their browser; never put a password in a shell command.

Run the PHP tests on the server (or any host with PHP 8 + `pdo_sqlite`):

```bash
php backend/tests/account_test.php
```

## What is not deployed yet

The Tasia login and the user's data are complete. The next browser step, the
**grid login**, needs the transport bridge: the browser cannot open the grid's
UDP/LLUDP connection, so a bridge speaks WebSocket/WebTransport to the page and
UDP to the grid. Until that bridge exists and is reachable from the page, the
viewer stays the labelled offline preview and the account summary only lists
the saved grids.

Grid login URIs may be `http://` or `https://`. The bridge must accept both and
ask the user explicitly before sending anything over plain `http`, the same rule
the Android client follows.
# Experimental control protocol compatibility

The local fixture's unversioned create response uses discriminator 1 for an
exact canonical HTTP warning and 2 for an exact canonical HTTPS destination.
Its WebSocket adapter sends `Warning` and `Prepared`, respectively. A
`Prepared` response is a disabled test-only state: no grid request, password,
login, or trusted consent is involved. HTTP requires a separate exact warning
assertion, which itself is not authenticated consent. An older peer may reject
HTTPS or close on the new discriminator; mixed versions must fail closed, not
reinterpret either response. The protocol has no version negotiation and is
not production-ready. Session expiry, disconnect, cancellation and edits
invalidate the attempt; production egress and authenticated consent require
separate design and validation.
The browser clears the test status and closes its control connection after a
15-second timer started before the attempt request, without extending it on
reply. Browser scheduling may delay a timer in a suspended page; the broker's
own 20-second attempt expiry remains authoritative and does not rely on UI.
After a completed HTTP assertion the browser instead closes the control
connection immediately, cancels the preparation timer and retains only the
non-login result message until the next edit, restart or session cleanup.
