//! Test-only disconnected transport prototype. Not suitable for production proxy policy.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const MAX_REQUEST: usize = 256 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(15);
const DNS_DEADLINE: Duration = Duration::from_secs(3);
const MAX_RESOLVERS: usize = 8;
static RESOLVERS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
const MAX_OPERATIONS: usize = 16;
static OPERATIONS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();

// Deliberately carries no URL, response body, or underlying error.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Denied,
    Resolution,
    Transport,
    Redirect,
    TooLarge,
    Cancelled,
}

// No public caller or broker command invokes this component. The descriptor
// retains the connection's single attempt slot for the whole operation.
async fn bound_login<F>(
    descriptor: super::login_attempt::TransportDescriptor<'_>,
    body: Vec<u8>,
    cancel: F,
    #[cfg(test)] loopback: Option<SocketAddr>,
) -> Result<Vec<u8>, Failure>
where
    F: Future<Output = ()>,
{
    bound_login_inner(
        descriptor,
        body,
        cancel,
        #[cfg(test)]
        loopback,
        #[cfg(test)]
        None,
    )
    .await
}

#[cfg(test)]
type FinalCheckHook = tokio::sync::oneshot::Sender<tokio::sync::oneshot::Sender<()>>;

async fn bound_login_inner<F>(
    descriptor: super::login_attempt::TransportDescriptor<'_>,
    body: Vec<u8>,
    cancel: F,
    #[cfg(test)] loopback: Option<SocketAddr>,
    #[cfg(test)] final_check_hook: Option<FinalCheckHook>,
) -> Result<Vec<u8>, Failure>
where
    F: Future<Output = ()>,
{
    let _admission = OPERATIONS
        .get_or_init(|| tokio::sync::Semaphore::new(MAX_OPERATIONS))
        .try_acquire()
        .map_err(|_| Failure::Denied)?;
    let (url, guard) = descriptor.split();
    let port = url.port().unwrap_or(if url.scheme() == "https" { 443 } else { 80 });
    let attempt = LoginAttempt {
        candidate: Candidate { url, port },
        #[cfg(test)]
        loopback,
    };
    let deadline = guard.expires.min(std::time::Instant::now() + DEADLINE);
    let work = async {
        // A live check is awaited immediately before dispatch; it is not an
        // atomic guarantee against revocation immediately afterwards.
        if !guard.session.live().await || std::time::Instant::now() >= deadline || guard.session.is_closed() {
            return Err(Failure::Denied);
        }
        let mut revalidate = tokio::time::interval(Duration::from_secs(1));
        revalidate.tick().await;
        let request = post_inner(attempt, body);
        tokio::pin!(request);
        loop {
            tokio::select! {
                biased;
                _ = revalidate.tick() => {
                    if !guard.session.live().await { return Err(Failure::Cancelled); }
                }
                result = &mut request => {
                    let result = result?;
                    #[cfg(test)]
                    if let Some(hook) = final_check_hook {
                        let (resume, wait) = tokio::sync::oneshot::channel();
                        hook.send(resume).map_err(|_| Failure::Cancelled)?;
                        wait.await.map_err(|_| Failure::Cancelled)?;
                    }
                    if !guard.session.live().await {
                        return Err(Failure::Cancelled);
                    }
                    return Ok(result);
                },
            }
        }
    };
    tokio::select! {
        biased;
        _ = cancel => Err(Failure::Cancelled),
        _ = guard.session.cancelled() => Err(Failure::Cancelled),
        result = tokio::time::timeout_at(deadline.into(), work) => {
            if guard.session.is_closed() || std::time::Instant::now() >= deadline {
                Err(Failure::Cancelled)
            } else {
                result.map_err(|_| Failure::Cancelled)?
            }
        }
    }
}

// Intentionally neither Clone nor serializable. The bound operation constructs
// this only from a consumed session descriptor; it has no runtime caller.
struct LoginAttempt {
    candidate: Candidate,
    #[cfg(test)]
    loopback: Option<SocketAddr>,
}

#[cfg(test)]
async fn login<F>(attempt: LoginAttempt, body: Vec<u8>, cancel: F) -> Result<Vec<u8>, Failure>
where
    F: Future<Output = ()>,
{
    tokio::select! {
        biased;
        _ = cancel => Err(Failure::Cancelled),
        result = tokio::time::timeout(DEADLINE, post_inner(attempt, body)) =>
            result.map_err(|_| Failure::Transport)?,
    }
}

async fn guarded_lookup<F>(slots: Arc<tokio::sync::Semaphore>, timeout: Duration, lookup: F) -> Result<Vec<IpAddr>, Failure>
where
    F: Future<Output = Result<Vec<IpAddr>, Failure>> + Send + 'static,
{
    let permit = slots.try_acquire_owned().map_err(|_| Failure::Resolution)?;
    let task = tokio::spawn(async move {
        let _permit = permit;
        lookup.await
    });
    tokio::time::timeout(timeout, task)
        .await
        .map_err(|_| Failure::Resolution)?
        .map_err(|_| Failure::Resolution)?
}

#[cfg(test)]
async fn post(input: &str, http_consent: Option<&str>, body: Vec<u8>) -> Result<Vec<u8>, Failure> {
    let candidate = Candidate::parse(input, http_consent).ok_or(Failure::Denied)?;
    login(LoginAttempt { candidate, loopback: None }, body, std::future::pending()).await
}

async fn post_inner(attempt: LoginAttempt, body: Vec<u8>) -> Result<Vec<u8>, Failure> {
    if body.len() > MAX_REQUEST {
        return Err(Failure::TooLarge);
    }
    let candidate = attempt.candidate;
    #[cfg(test)]
    if let Some(peer) = attempt.loopback {
        if !peer.ip().is_loopback() || peer.port() != candidate.port {
            return Err(Failure::Denied);
        }
        return send(
            Pin {
                destination: candidate.url,
                peer,
            },
            body,
        )
        .await;
    }
    let addresses = resolve_if_direct(aurora_proxy::pinned_direct_route_available(), || async {
        let host = candidate.url.host_str().ok_or(Failure::Denied)?.trim_matches(['[', ']']);
        let addresses: Vec<IpAddr> = if let Ok(ip) = host.parse() {
            vec![ip]
        } else {
            // Absolute DNS names avoid resolver search-list expansion. A detached
            // lookup keeps its permit until getaddrinfo really returns.
            let host = host.trim_end_matches('.');
            if !host.contains('.') {
                return Err(Failure::Denied);
            }
            let name = format!("{host}.");
            let port = candidate.port;
            guarded_lookup(
                RESOLVERS
                    .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_RESOLVERS)))
                    .clone(),
                DNS_DEADLINE,
                async move {
                    tokio::net::lookup_host((name.as_str(), port))
                        .await
                        .map(|iter| iter.take(257).map(|addr| addr.ip()).collect::<Vec<_>>())
                        .map_err(|_| Failure::Resolution)
                },
            )
            .await?
        };
        Ok(addresses)
    })
    .await?;
    if addresses.len() > 256 {
        return Err(Failure::Denied);
    }
    let pin = candidate.pin(&addresses).ok_or(Failure::Denied)?;
    send(pin, body).await
}

// Do not even construct a lookup future until the shared policy has allowed
// the route. This prototype remains test-only and has no production caller.
async fn resolve_if_direct<F, Fut>(direct: bool, lookup: F) -> Result<Vec<IpAddr>, Failure>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<IpAddr>, Failure>>,
{
    if !direct {
        return Err(Failure::Denied);
    }
    lookup().await
}

async fn send(pin: Pin, body: Vec<u8>) -> Result<Vec<u8>, Failure> {
    send_inner(
        pin,
        body,
        #[cfg(test)]
        None,
    )
    .await
}

#[cfg(test)]
async fn send_with_root(pin: Pin, body: Vec<u8>, root: Option<reqwest::Certificate>) -> Result<Vec<u8>, Failure> {
    send_inner(pin, body, root).await
}

async fn send_inner(pin: Pin, body: Vec<u8>, #[cfg(test)] root: Option<reqwest::Certificate>) -> Result<Vec<u8>, Failure> {
    if body.len() > MAX_REQUEST {
        return Err(Failure::TooLarge);
    }
    let host = pin.destination.host_str().ok_or(Failure::Denied)?.trim_matches(['[', ']']);
    // The test fixture alone may inject loopback and a synthetic TLS root.
    // Every non-fixture pin must use the shared fail-closed constructor.
    #[cfg(test)]
    let client = if pin.peer.ip().is_loopback() {
        let builder = reqwest::Client::builder()
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .http1_only()
            .pool_max_idle_per_host(0)
            .connect_timeout(DNS_DEADLINE)
            .timeout(DEADLINE)
            .resolve(host, pin.peer);
        #[cfg(test)]
        let builder = if let Some(root) = root {
            builder.add_root_certificate(root)
        } else {
            builder
        };
        builder.build().map_err(|_| Failure::Transport)?
    } else {
        aurora_proxy::pinned_direct_http_client(host, pin.peer).map_err(|_| Failure::Denied)?
    };
    #[cfg(not(test))]
    let client = aurora_proxy::pinned_direct_http_client(host, pin.peer).map_err(|_| Failure::Denied)?;
    let mut response = client
        .post(pin.destination)
        .header(reqwest::header::CONTENT_TYPE, "text/xml")
        .body(body)
        .send()
        .await
        .map_err(|_| Failure::Transport)?;
    if response.status().is_redirection() {
        return Err(Failure::Redirect);
    }
    if response.content_length().is_some_and(|n| n > MAX_RESPONSE as u64) {
        return Err(Failure::TooLarge);
    }
    let mut result = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Transport)? {
        if chunk.len() > MAX_RESPONSE - result.len() {
            return Err(Failure::TooLarge);
        }
        result.extend_from_slice(&chunk);
    }
    Ok(result)
}

struct Candidate {
    url: reqwest::Url,
    port: u16,
}

impl Candidate {
    fn parse(input: &str, http_consent: Option<&str>) -> Option<Self> {
        let url = reqwest::Url::parse(input).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        // Consent is for the complete normalized URL, including path and query.
        if url.scheme() == "http" && http_consent != Some(url.as_str()) {
            return None;
        }
        let port = url.port().unwrap_or(if url.scheme() == "https" { 443 } else { 80 });
        (port != 0).then_some(Self { url, port })
    }

    fn pin(self, answers: &[IpAddr]) -> Option<Pin> {
        if answers.is_empty() || answers.iter().any(|ip| !public(*ip)) {
            return None;
        }
        let host = self.url.host_str()?.trim_start_matches('[').trim_end_matches(']');
        if let Ok(literal) = host.parse::<IpAddr>()
            && (answers.len() != 1 || answers[0] != literal)
        {
            return None;
        }
        Some(Pin {
            destination: self.url,
            peer: SocketAddr::new(answers[0], self.port),
        })
    }
}

// Private data, not proof that any connector actually pins its connection.
struct Pin {
    destination: reqwest::Url,
    peer: SocketAddr,
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return public_v4(mapped);
            }
            let s = ip.segments();
            // Conservatively allow only ordinary global unicast; exclude the
            // IETF protocol assignments, documentation and 6to4 tunnels.
            (s[0] & 0xe000) == 0x2000
                && !(s[0] == 0x2001 && s[1] < 0x0200)
                && !(s[0] == 0x2001 && s[1] == 0x0db8)
                && !(s[0] == 0x3fff && s[1] < 0x1000)
                && s[0] != 0x2002
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(a, 0 | 10 | 127 | 224..=255)
        && ip != Ipv4Addr::new(168, 63, 129, 16)
        && !(a == 100 && (64..=127).contains(&b))
        && !(a == 169 && b == 254)
        && !(a == 172 && (16..=31).contains(&b))
        && !(a == 192 && (b == 0 || b == 168 || (b == 88 && c == 99)))
        && !(a == 192 && ((b == 31 && c == 196) || (b == 52 && c == 193) || (b == 175 && c == 48)))
        && !(a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
        && !(a == 203 && b == 0 && c == 113)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn unsupported_proxy_never_invokes_dns() {
        let called = std::cell::Cell::new(false);
        let result = resolve_if_direct(false, || {
            called.set(true);
            async { Ok(Vec::new()) }
        })
        .await;
        assert_eq!(result, Err(Failure::Denied));
        assert!(!called.get());
    }

    #[tokio::test]
    async fn bound_operation_moves_confirmed_attempt_and_preserves_exact_target() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let (pin, server) = fixture(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
        let uri = format!("{}?opaque=synthetic", pin.destination);
        let mut attempt = session.attempt(&uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert_eq!(attempt.warning().await, Some(uri.as_str()));
        assert!(attempt.confirm(id, &uri).await);
        let descriptor = attempt.into_transport().unwrap();
        assert!(session.attempt(&uri, Duration::from_secs(1)).await.is_none());
        assert_eq!(
            bound_login(descriptor, b"synthetic".to_vec(), std::future::pending(), Some(pin.peer)).await,
            Ok(b"ok".to_vec())
        );
        assert!(server.await.unwrap().starts_with(b"POST /login?opaque=synthetic HTTP/1.1\r\n"));
        assert!(!session.attempt_is_active());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn bound_operation_rejects_revocation_and_discards_cancelled_response() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = listener.local_addr().unwrap();
        let uri = format!("http://fixture.invalid:{}/login", peer.port());
        let mut attempt = session.attempt(&uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert!(attempt.warning().await.is_some());
        assert!(attempt.confirm(id, &uri).await);
        let descriptor = attempt.into_transport().unwrap();
        let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
        let request = bound_login(
            descriptor,
            Vec::new(),
            async {
                let _ = cancelled.await;
            },
            Some(peer),
        );
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 1024];
            assert!(stream.read(&mut bytes).await.unwrap() > 0);
            cancel.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(request, server);
        assert_eq!(result, Err(Failure::Cancelled));
        let mut attempt = session.attempt(&uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert!(attempt.warning().await.is_some());
        assert!(attempt.confirm(id, &uri).await);
        let descriptor = attempt.into_transport().unwrap();
        db.execute("DELETE FROM sessions", []).unwrap();
        // A failed live check closes the session. Either the close signal wins
        // the select, or the completed check is converted to Cancelled by the
        // post-check; neither path can dispatch the request.
        assert_eq!(
            bound_login(descriptor, Vec::new(), std::future::pending(), Some(peer)).await,
            Err(Failure::Cancelled)
        );
        assert!(session.is_closed());
        assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn bound_operation_requires_assertion_and_connection_close_cancels() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = listener.local_addr().unwrap();
        let uri = format!("http://fixture.invalid:{}/login", peer.port());
        let attempt = session.attempt(&uri, Duration::from_secs(5)).await.unwrap();
        assert!(attempt.into_transport().is_none());
        let mut attempt = session.attempt(&uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert!(attempt.warning().await.is_some());
        assert!(attempt.confirm(id, &uri).await);
        let request = bound_login(attempt.into_transport().unwrap(), Vec::new(), std::future::pending(), Some(peer));
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 1024];
            assert!(stream.read(&mut bytes).await.unwrap() > 0);
            session.close();
        };
        let (result, ()) = tokio::join!(request, server);
        assert_eq!(result, Err(Failure::Cancelled));
        assert!(!session.attempt_is_active());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn bound_operation_discards_response_after_database_revocation() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = listener.local_addr().unwrap();
        let uri = format!("http://fixture.invalid:{}/login", peer.port());
        let mut attempt = session.attempt(&uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert!(attempt.warning().await.is_some());
        assert!(attempt.confirm(id, &uri).await);
        let request = bound_login(attempt.into_transport().unwrap(), Vec::new(), std::future::pending(), Some(peer));
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 1024];
            assert!(stream.read(&mut bytes).await.unwrap() > 0);
            db.execute("DELETE FROM sessions", []).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(request, server);
        assert_eq!(result, Err(Failure::Cancelled));
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn final_check_is_observed_and_cancellable_after_complete_response() {
        for mode in 0..3 {
            let (worker, db, dir) = super::super::broker_database::tests::fixture();
            let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
            let (pin, server) = fixture(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
            let uri = pin.destination.as_str();
            let mut attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
            let id = attempt.id();
            assert!(attempt.warning().await.is_some());
            assert!(attempt.confirm(id, uri).await);
            if mode == 2 {
                attempt.set_test_expiry(std::time::Instant::now() + Duration::from_millis(800));
            }
            let (hook, reached) = tokio::sync::oneshot::channel();
            let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
            let (finished, observed) = tokio::sync::oneshot::channel();
            let operation = async {
                let result = bound_login_inner(
                    attempt.into_transport().unwrap(),
                    Vec::new(),
                    async {
                        let _ = cancelled.await;
                    },
                    Some(pin.peer),
                    Some(hook),
                )
                .await;
                let _ = finished.send(());
                result
            };
            let control = async {
                // This hook runs only after the complete successful HTTP body
                // is read, and before the final database liveness check.
                let resume = reached.await.expect("response reached final check");
                server.await.expect("fixture response sent");
                if mode == 0 {
                    db.execute("DELETE FROM sessions", []).unwrap();
                    resume.send(()).unwrap();
                    observed.await.unwrap();
                } else {
                    let release = super::super::broker_database::tests::stall(&worker);
                    resume.send(()).unwrap();
                    tokio::time::timeout(Duration::from_millis(500), async {
                        while session.live_requests_in_flight() == 0 {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .expect("final check is waiting for database");
                    if mode == 1 {
                        cancel.send(()).unwrap();
                    }
                    tokio::time::timeout(Duration::from_secs(2), observed)
                        .await
                        .expect("operation finishes while database stalled")
                        .unwrap();
                    release.send(()).unwrap();
                }
            };
            let (result, ()) = tokio::join!(operation, control);
            assert_eq!(result, Err(Failure::Cancelled));
            assert!(!session.attempt_is_active());
            drop(session);
            drop(worker);
            drop(db);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("test IP")
    }

    #[test]
    fn non_public_and_embedded_ranges_are_rejected() {
        for value in [
            "0.0.0.1",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "168.63.129.16",
            "172.16.0.1",
            "192.0.0.9",
            "192.168.1.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fc00::1",
            "fe80::1",
            "ff00::1",
            "::ffff:169.254.169.254",
            "64:ff9b::a00:1",
            "2001:db8::1",
            "2002:0a00:0001::1",
            "3fff::1",
            "192.175.48.1",
        ] {
            assert!(!public(ip(value)), "{value}");
        }
        assert!(public(ip("8.8.8.8")));
        assert!(public(ip("2606:4700:4700::1111")));
        assert!(public(ip("::ffff:8.8.8.8")));
    }

    #[test]
    fn answers_are_all_checked_and_pin_is_bound_to_url_and_port() {
        let candidate = || Candidate::parse("https://example.com:444/login", None).expect("url");
        assert!(candidate().pin(&[]).is_none());
        assert!(candidate().pin(&[ip("8.8.8.8"), ip("127.0.0.1")]).is_none());
        let pin = candidate().pin(&[ip("8.8.8.8")]).expect("pin");
        assert_eq!(pin.peer, "8.8.8.8:444".parse().expect("peer"));
        assert_eq!(pin.destination.as_str(), "https://example.com:444/login");
        assert!(
            Candidate::parse("https://127.0.0.1/", None)
                .expect("url")
                .pin(&[ip("8.8.8.8")])
                .is_none()
        );
    }

    #[test]
    fn exact_http_consent_and_url_hygiene() {
        let url = "http://example.com/login?x=1";
        assert!(Candidate::parse(url, None).is_none());
        assert!(Candidate::parse(url, Some("http://example.com/login")).is_none());
        assert!(Candidate::parse(url, Some(url)).is_some());
        assert!(Candidate::parse("https://user@example.com/", None).is_none());
        assert!(Candidate::parse("https://example.com/#fragment", None).is_none());
        assert!(Candidate::parse("https://example.com:0/", None).is_none());
    }

    // Test-only injection is the sole bypass of the public-address policy.
    // The URL hostname is deliberately unresolvable: the connection must use
    // the injected socket while retaining the original HTTP authority.
    async fn fixture(response: &'static [u8]) -> (Pin, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("fixture");
        let peer = listener.local_addr().expect("address");
        let destination = reqwest::Url::parse(&format!("http://fixture.invalid:{}/login", peer.port())).expect("url");
        let task = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(8), async move {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut request = vec![0; 4096];
                let n = stream.read(&mut request).await.expect("request");
                request.truncate(n);
                stream.write_all(response).await.expect("response");
                request
            })
            .await
            .expect("fixture deadline")
        });
        (Pin { destination, peer }, task)
    }

    #[tokio::test]
    async fn pinned_transport_uses_socket_and_keeps_host() {
        let (pin, task) = fixture(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
        let port = pin.peer.port();
        assert_eq!(send(pin, b"synthetic".to_vec()).await, Ok(b"ok".to_vec()));
        let request = String::from_utf8(task.await.expect("task")).expect("utf8").to_ascii_lowercase();
        assert!(request.contains(&format!("host: fixture.invalid:{port}\r\n")));
    }

    #[tokio::test]
    async fn owned_attempt_runs_through_loopback_injection_and_keeps_query() {
        let (pin, task) = fixture(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
        let uri = format!("{}?opaque=synthetic", pin.destination);
        let attempt = LoginAttempt {
            candidate: Candidate::parse(&uri, Some(&uri)).expect("fixture URI"),
            loopback: Some(pin.peer),
        };
        assert_eq!(login(attempt, Vec::new(), std::future::pending()).await, Ok(b"ok".to_vec()));
        let request = task.await.expect("fixture");
        assert!(request.starts_with(b"POST /login?opaque=synthetic HTTP/1.1\r\n"));
    }

    #[tokio::test]
    async fn cancellation_before_and_after_transmission_discards_result() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("fixture");
        let peer = listener.local_addr().expect("address");
        let uri = format!("http://fixture.invalid:{}/login", peer.port());
        let make = || LoginAttempt {
            candidate: Candidate::parse(&uri, Some(&uri)).expect("fixture URI"),
            loopback: Some(peer),
        };
        assert_eq!(login(make(), Vec::new(), async {}).await, Err(Failure::Cancelled));
        assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err());

        let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
        let request = login(make(), b"synthetic".to_vec(), async {
            let _ = cancelled.await;
        });
        let server = async {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut bytes = [0; 4096];
            assert!(stream.read(&mut bytes).await.expect("read") > 0);
            cancel.send(()).expect("cancel");
        };
        let (result, ()) = tokio::join!(request, server);
        assert_eq!(result, Err(Failure::Cancelled));
    }

    #[tokio::test]
    async fn redirects_and_oversized_responses_are_rejected() {
        let (pin, task) = fixture(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/\r\nContent-Length: 0\r\n\r\n").await;
        assert_eq!(send(pin, Vec::new()).await, Err(Failure::Redirect));
        task.await.expect("task");
        let (pin, task) = fixture(b"HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\n\r\n").await;
        assert_eq!(send(pin, Vec::new()).await, Err(Failure::TooLarge));
        task.await.expect("task");
    }

    #[tokio::test]
    async fn public_entry_refuses_local_and_oversized_requests() {
        assert_eq!(
            post("http://127.0.0.1/", Some("http://127.0.0.1/"), Vec::new()).await,
            Err(Failure::Denied)
        );
        assert_eq!(
            post("https://example.invalid/", None, vec![0; MAX_REQUEST + 1]).await,
            Err(Failure::TooLarge)
        );
        assert_eq!(post("https://intranet/", None, Vec::new()).await, Err(Failure::Denied));
    }

    #[tokio::test]
    async fn resolver_slot_survives_timeout_cancellation_and_saturation() {
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let first = tokio::spawn(guarded_lookup(slots.clone(), Duration::from_secs(5), async move {
            let _ = started_tx.send(());
            let _ = finish_rx.await;
            Ok(vec![ip("8.8.8.8")])
        }));
        started_rx.await.expect("lookup started");
        assert_eq!(
            guarded_lookup(slots.clone(), Duration::from_secs(1), async { Ok(Vec::new()) }).await,
            Err(Failure::Resolution)
        );
        first.abort();
        let _ = first.await;
        assert_eq!(slots.available_permits(), 0);
        finish_tx.send(()).expect("late completion");
        let permit = tokio::time::timeout(Duration::from_secs(2), slots.clone().acquire_owned())
            .await
            .expect("slot released")
            .expect("semaphore open");
        drop(permit);

        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let timed = tokio::spawn(guarded_lookup(slots.clone(), Duration::from_millis(50), async move {
            let _ = started_tx.send(());
            let _ = finish_rx.await;
            Ok(Vec::new())
        }));
        started_rx.await.expect("lookup started");
        assert_eq!(timed.await.expect("caller"), Err(Failure::Resolution));
        assert_eq!(slots.available_permits(), 0);
        finish_tx.send(()).expect("late completion");
        let permit = tokio::time::timeout(Duration::from_secs(2), slots.acquire_owned())
            .await
            .expect("slot released")
            .expect("semaphore open");
        drop(permit);
    }

    fn tls_fixture(
        certificate_name: &str,
        url_name: &str,
    ) -> (Pin, reqwest::Certificate, std::sync::mpsc::Receiver<(Option<String>, Vec<u8>)>) {
        use std::io::{Read, Write};
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec![certificate_name.to_owned()]).expect("synthetic certificate");
        let der = cert.der().clone();
        let root = reqwest::Certificate::from_der(der.as_ref()).expect("root");
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![der], key.into())
            .expect("server config");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("fixture");
        listener.set_nonblocking(true).expect("nonblocking");
        let peer = listener.local_addr().expect("address");
        let destination = reqwest::Url::parse(&format!("https://{url_name}:{}/login", peer.port())).expect("url");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            };
            // Windows can inherit the listener's nonblocking mode; TLS reads must wait.
            socket.set_nonblocking(false).expect("blocking accepted socket");
            socket.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
            socket.set_write_timeout(Some(Duration::from_secs(5))).expect("timeout");
            let conn = rustls::ServerConnection::new(Arc::new(config)).expect("TLS");
            let mut stream = rustls::StreamOwned::new(conn, socket);
            let mut bytes = vec![0; 4096];
            let n = stream.read(&mut bytes).unwrap_or(0);
            bytes.truncate(n);
            let name = stream.conn.server_name().map(str::to_owned);
            if n > 0 {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                let _ = stream.flush();
            }
            let _ = tx.send((name, bytes));
        });
        (Pin { destination, peer }, root, rx)
    }

    #[tokio::test]
    async fn tls_pin_preserves_sni_and_verifies_certificates() {
        let (pin, root, server) = tls_fixture("fixture.invalid", "fixture.invalid");
        let port = pin.peer.port();
        assert_eq!(send_with_root(pin, Vec::new(), Some(root)).await, Ok(b"ok".to_vec()));
        let (sni, bytes) = server.recv_timeout(Duration::from_secs(12)).expect("fixture");
        assert_eq!(sni.as_deref(), Some("fixture.invalid"));
        let request = String::from_utf8(bytes).expect("HTTP").to_ascii_lowercase();
        assert!(request.contains(&format!("host: fixture.invalid:{port}\r\n")));

        let (pin, root, server) = tls_fixture("other.invalid", "fixture.invalid");
        assert_eq!(send_with_root(pin, Vec::new(), Some(root)).await, Err(Failure::Transport));
        let (_, bytes) = server.recv_timeout(Duration::from_secs(12)).expect("fixture");
        assert!(bytes.is_empty());

        let (pin, _untrusted, server) = tls_fixture("fixture.invalid", "fixture.invalid");
        assert_eq!(send(pin, Vec::new()).await, Err(Failure::Transport));
        let (_, bytes) = server.recv_timeout(Duration::from_secs(12)).expect("fixture");
        assert!(bytes.is_empty());
    }

    #[test]
    fn tls_transport_ignores_environment_proxy() {
        const CHILD: &str = "AURORA_OUTBOUND_PROXY_FIXTURE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .arg("tls_pin_preserves_sni_and_verifies_certificates")
            .env(CHILD, "1")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("https_proxy", "http://127.0.0.1:9")
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env("all_proxy", "http://127.0.0.1:9")
            .env("NO_PROXY", "")
            .env("no_proxy", "")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("child test");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if child.try_wait().expect("child status").is_some() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("proxy fixture timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().expect("child output");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "proxy fixture failed: {stdout}");
        assert!(
            stdout.contains("tls_pin_preserves_sni_and_verifies_certificates ... ok"),
            "fixture not run: {stdout}"
        );
        assert!(stdout.contains("1 passed; 0 failed"), "unexpected test count: {stdout}");
    }
}
