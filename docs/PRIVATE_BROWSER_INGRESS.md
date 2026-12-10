# Private browser control ingress

**Executable deployment is disabled.** There is no ingress executable in this
branch. The opt-in library has a
Unix socket listener; the old plaintext TCP listener is test-only. A local process could impersonate a
TCP listener and steal a one-use ticket; exact Origin checks do not prove
proxy identity, authenticate local processes, or protect traffic from them.
TLS on an upstream reverse proxy does not repair the unprotected local hop.

The Unix endpoint uses one ticket-admitted broker client per connection,
supports `Attempt`, `Confirm`, `Cancel` and `Disconnect`, and sends no
passwords or grid traffic. Browser confirmation is an untrusted assertion, not
consent or egress authority. Its four concurrent tasks and handshake/admission
deadlines bound resource use and eventually release stalled slots, but an
attacker can repeatedly occupy every slot: these limits are not denial-of-service
protection or authentication.

The endpoint requires a canonical absolute pre-existing 0700 directory owned
by its non-root UID, creates `ingress.sock` without replacing existing paths,
sets mode 0600, checks each connection's UID, and removes only its own socket
inode on shutdown. The proxy must run as that same dedicated UID. Every other
process under this UID and every ancestor directory must be trusted: peer UID
does not identify an executable or prevent descriptor passing, and checks
cannot protect against a hostile process with the same UID. The proxy must
independently authenticate the server endpoint and protect ticket delivery;
directory and UID checks are not a substitute for deployment isolation.
The WebSocket and JSON control path makes transient ticket copies that are not
guaranteed to be wiped. It is not suitable for real tickets without a separate
secret-lifetime review and remediation.
The broker UID must differ from the proxy/ingress UID. A synthetic same-UID
broker is used only through a private test override; it does not validate
deployment identity separation.

The feature enables `log/max_level_info` for the whole linked Cargo dependency
graph, not just this module. Use a dedicated process and review its logging
policy; do not enable it in the viewer or another shared executable without
accepting that global compile-time effect. Startup also checks the effective
static ceiling. Call `Handle::shutdown` and await it to stop and join children.
Dropping the handle or cancelling shutdown aborts tasks as a fallback but cannot
asynchronously join them. Filesystem cleanup is inode-checked and best effort;
an inaccessible or replaced path may need trusted operator cleanup. Never
blindly delete an existing socket during startup.
In particular, if the first pathname metadata lookup after bind fails, there
is no verified filesystem inode to guard: the listener closes, but a stale
socket may remain. The next bind refuses it. An operator must inspect and
remove it under the trusted directory; unconditional unlink could delete a
replacement. A future design should use a separately reviewed supervisor-owned
socket and directory-descriptor-based lifecycle rather than assume this gap
cannot occur.

Before adding an executable, independently review proxy support, socket and
parent-directory provisioning, lifecycle and the same-UID threat model, and
establish deployment and network isolation,
secure ticket delivery, admission rate limits and overload handling, trusted
TLS termination, authenticated user consent, no-sensitive-data monitoring,
and end-to-end security validation. No current component grants production
grid egress authority. Revocation cannot retract work already sent elsewhere.
