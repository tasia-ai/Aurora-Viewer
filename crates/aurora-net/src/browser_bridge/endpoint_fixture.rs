//! Network fixture only. It cannot authenticate accounts or relay grid traffic.
//! Each task exclusively owns its WebSocket. The listener owns and aborts all
//! tasks, including when a synthetic authorization is revoked.
//! Origin is an additional browser restriction, not authentication.
//! Revocation is observed asynchronously: an admission reply already being sent
//! may arrive after revocation, and an idle socket can remain open until the
//! next listener check. No application data is accepted or relayed.

use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::{AbortHandle, JoinSet},
    time::{interval, timeout},
};
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request, Response},
    http::StatusCode,
    protocol::WebSocketConfig,
};

use super::loopback_policy::{listener_address, origin_matches};

const CAPACITY: usize = 4;
const MAX_FRAME: usize = 128;
const DEADLINE: Duration = Duration::from_secs(2);
const LIFETIME: Duration = Duration::from_secs(5);
const CHECK: Duration = Duration::from_millis(20);
// This fixture intentionally supports only this exact secure test Origin.
// There is no HTTP or localhost-origin exception.
const FIXTURE_ORIGIN: &str = "https://viewer.example";

/// One synthetic ticket, shared by every connection. It is not a broker.
struct Authority {
    unused: AtomicBool,
    live: Arc<AtomicBool>,
}

impl Authority {
    fn redeem(&self, ticket: &[u8]) -> Option<Arc<AtomicBool>> {
        if ticket != b"fixture-ticket" || !self.live.load(Ordering::Acquire) {
            return None;
        }
        self.unused
            .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Arc::clone(&self.live))
    }
}

struct Registration {
    id: u64,
    live: Arc<AtomicBool>,
    reply: oneshot::Sender<bool>,
}

struct Endpoint {
    listener: TcpListener,
    origin: Arc<str>,
    authority: Arc<Authority>,
    peak_tasks: Arc<AtomicUsize>,
}

impl Endpoint {
    async fn bind(origin: &str, authority: Arc<Authority>) -> io::Result<Self> {
        if origin != FIXTURE_ORIGIN {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsupported fixture origin"));
        }
        Ok(Self {
            listener: TcpListener::bind(listener_address(0)).await?,
            origin: Arc::from(origin),
            authority,
            peak_tasks: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn address(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    async fn serve(self, mut stop: oneshot::Receiver<io::Result<()>>) -> io::Result<()> {
        let mut tasks = JoinSet::new();
        let mut sessions: HashMap<u64, (AbortHandle, Option<Arc<AtomicBool>>)> = HashMap::new();
        let (register, mut registrations) = mpsc::channel::<Registration>(CAPACITY);
        let mut next_id = 0u64;
        let mut tick = interval(CHECK);
        let outcome = loop {
            tokio::select! {
                result = &mut stop => break result.unwrap_or(Ok(())),
                accepted = self.listener.accept() => {
                    let (stream, remote) = match accepted {
                        Ok(accepted) => accepted,
                        Err(error) => break Err(error),
                    };
                    // JoinSet includes finished but unreaped tasks; never admit
                    // another task until a slot has actually been reaped.
                    if !remote.ip().is_loopback() || tasks.len() >= CAPACITY {
                        continue;
                    }
                    let Some(id) = next_id.checked_add(1) else {
                        break Err(io::Error::other("session identifier exhausted"));
                    };
                    next_id = id;
                    let origin = Arc::clone(&self.origin);
                    let authority = Arc::clone(&self.authority);
                    let register = register.clone();
                    let abort = tasks.spawn(async move {
                        let _ = timeout(LIFETIME, connection(id, stream, &origin, &authority, register)).await;
                        id
                    });
                    self.peak_tasks.fetch_max(tasks.len(), Ordering::Relaxed);
                    sessions.insert(id, (abort, None));
                }
                Some(registration) = registrations.recv() => {
                    let allowed = registration.live.load(Ordering::Acquire)
                        && sessions.contains_key(&registration.id);
                    if allowed {
                        if let Some((_, live)) = sessions.get_mut(&registration.id) {
                            *live = Some(registration.live);
                        }
                    } else if let Some((task, _)) = sessions.get(&registration.id) {
                        task.abort();
                    }
                    let _ = registration.reply.send(allowed);
                }
                result = tasks.join_next(), if !tasks.is_empty() => {
                    if let Some(Ok(id)) = result {
                        sessions.remove(&id);
                    } else {
                        // Aborted task IDs are pruned on the next tick.
                    }
                }
                _ = tick.tick() => {
                    sessions.retain(|_, (task, live)| {
                        if live.as_ref().is_some_and(|value| !value.load(Ordering::Acquire)) {
                            task.abort();
                        }
                        !task.is_finished()
                    });
                }
            }
        };
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        outcome
    }
}

async fn connection(id: u64, stream: TcpStream, origin: &str, authority: &Authority, register: mpsc::Sender<Registration>) -> Option<()> {
    #[allow(clippy::result_large_err)]
    let callback = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let headers = request.headers().get_all("origin");
        if origin_matches(origin, headers.iter().map(|value| value.as_bytes())) {
            Ok(response)
        } else {
            let mut denied = ErrorResponse::new(None);
            *denied.status_mut() = StatusCode::FORBIDDEN;
            Err(denied)
        }
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
        .write_buffer_size(0)
        .max_write_buffer_size(1024);
    let mut socket = timeout(
        DEADLINE,
        tokio_tungstenite::accept_hdr_async_with_config(stream, callback, Some(config)),
    )
    .await
    .ok()?
    .ok()?;
    let ticket = match timeout(DEADLINE, socket.next()).await.ok()??.ok()? {
        Message::Binary(bytes) => bytes,
        _ => return None,
    };
    let live = authority.redeem(&ticket)?;
    let (reply, result) = oneshot::channel();
    register
        .send(Registration {
            id,
            live: Arc::clone(&live),
            reply,
        })
        .await
        .ok()?;
    if !timeout(DEADLINE, result).await.ok()?.ok()? || !live.load(Ordering::Acquire) {
        return None;
    }
    // This check and the write are not atomic with revocation. The fixture
    // permits an in-flight reply to arrive after the synthetic flag changes.
    timeout(DEADLINE, socket.send(Message::Binary(vec![1].into()))).await.ok()?.ok()?;
    // No application messages, forwarding, or keepalive replies are supported.
    // An idle client remains open until revocation, close, or lifetime expiry.
    loop {
        match socket.next().await {
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::{WebSocketStream, tungstenite::client::IntoClientRequest};

    type Client = WebSocketStream<TcpStream>;

    async fn start() -> (
        SocketAddr,
        Arc<AtomicBool>,
        oneshot::Sender<io::Result<()>>,
        tokio::task::JoinHandle<io::Result<()>>,
    ) {
        let live = Arc::new(AtomicBool::new(true));
        let authority = Arc::new(Authority {
            unused: AtomicBool::new(true),
            live: Arc::clone(&live),
        });
        let endpoint = Endpoint::bind("https://viewer.example", authority).await.expect("bind");
        let address = endpoint.address().expect("address");
        assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
        let (stop, stopped) = oneshot::channel();
        (address, live, stop, tokio::spawn(endpoint.serve(stopped)))
    }

    async fn connect(address: SocketAddr, origins: &[&str]) -> Option<Client> {
        let mut request = format!("ws://{address}/").into_client_request().expect("request");
        for origin in origins {
            request.headers_mut().append("origin", origin.parse().expect("origin"));
        }
        let stream = TcpStream::connect(address).await.expect("connect");
        timeout(DEADLINE, tokio_tungstenite::client_async(request, stream))
            .await
            .ok()?
            .ok()
            .map(|pair| pair.0)
    }

    async fn authenticate(client: &mut Client, ticket: &[u8]) -> bool {
        if client.send(Message::Binary(ticket.to_vec().into())).await.is_err() {
            return false;
        }
        matches!(timeout(DEADLINE, client.next()).await, Ok(Some(Ok(Message::Binary(bytes)))) if bytes.as_ref() == [1])
    }

    async fn closed(client: &mut Client) {
        assert!(matches!(
            timeout(Duration::from_secs(4), client.next()).await,
            Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_))))
        ));
    }

    #[tokio::test]
    async fn exact_origin_one_use_and_revocation_on_real_sockets() {
        let (address, live, stop, task) = start().await;
        for origins in [
            &[][..],
            &["https://viewer.example/"][..],
            &["https://viewer.example", "https://viewer.example"][..],
        ] {
            assert!(connect(address, origins).await.is_none());
        }
        let mut bad = connect(address, &["https://viewer.example"]).await.expect("upgrade");
        assert!(!authenticate(&mut bad, b"wrong").await);
        let mut first = connect(address, &["https://viewer.example"]).await.expect("upgrade");
        assert!(authenticate(&mut first, b"fixture-ticket").await);
        let mut replay = connect(address, &["https://viewer.example"]).await.expect("upgrade");
        assert!(!authenticate(&mut replay, b"fixture-ticket").await);
        live.store(false, Ordering::Release);
        closed(&mut first).await;
        stop.send(Ok(())).expect("stop");
        task.await.expect("join").expect("serve");
    }

    #[tokio::test]
    async fn oversized_first_frame_and_shutdown_close_sockets() {
        let (address, _, stop, task) = start().await;
        let mut oversized = connect(address, &["https://viewer.example"]).await.expect("upgrade");
        let _ = oversized.send(Message::Binary(vec![0; MAX_FRAME + 1].into())).await;
        closed(&mut oversized).await;
        let mut client = connect(address, &["https://viewer.example"]).await.expect("upgrade");
        assert!(authenticate(&mut client, b"fixture-ticket").await);
        stop.send(Ok(())).expect("stop");
        task.await.expect("join").expect("serve");
        closed(&mut client).await;
    }

    #[tokio::test]
    async fn idle_connections_expire_and_capacity_is_bounded() {
        let (address, _, stop, task) = start().await;
        let mut clients = Vec::new();
        for _ in 0..CAPACITY {
            clients.push(connect(address, &["https://viewer.example"]).await.expect("upgrade"));
        }
        assert!(connect(address, &["https://viewer.example"]).await.is_none());
        for mut client in clients {
            closed(&mut client).await;
        }
        let mut recovered = connect(address, &["https://viewer.example"]).await.expect("slot recovered");
        assert!(authenticate(&mut recovered, b"fixture-ticket").await);
        stop.send(Ok(())).expect("stop");
        task.await.expect("join").expect("serve");
        closed(&mut recovered).await;
    }

    #[tokio::test]
    async fn authenticated_idle_connection_expires_at_lifetime() {
        let (address, _, stop, task) = start().await;
        let mut client = connect(address, &["https://viewer.example"]).await.expect("upgrade");
        assert!(authenticate(&mut client, b"fixture-ticket").await);
        assert!(matches!(
            timeout(LIFETIME + DEADLINE, client.next()).await,
            Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_))))
        ));
        stop.send(Ok(())).expect("stop");
        task.await.expect("join").expect("serve");
    }

    #[tokio::test]
    async fn insecure_or_unrecognized_origins_cannot_configure_fixture() {
        let authority = Arc::new(Authority {
            unused: AtomicBool::new(true),
            live: Arc::new(AtomicBool::new(true)),
        });
        for origin in ["", "null", "http://viewer.example", "http://localhost", "https://other.example"] {
            assert!(Endpoint::bind(origin, Arc::clone(&authority)).await.is_err());
        }
    }

    #[tokio::test]
    async fn simulated_accept_failure_aborts_and_joins_live_sessions() {
        let (address, _, stop, task) = start().await;
        let mut client = connect(address, &[FIXTURE_ORIGIN]).await.expect("upgrade");
        assert!(authenticate(&mut client, b"fixture-ticket").await);
        // The injected error enters the same structured exit and cleanup path
        // as a real accept() failure; it is not an OS-level accept failure.
        stop.send(Err(io::Error::other("synthetic accept failure"))).expect("inject");
        assert!(task.await.expect("join").is_err());
        closed(&mut client).await;
    }

    #[tokio::test]
    async fn task_set_remains_bounded_under_connection_churn() {
        let live = Arc::new(AtomicBool::new(true));
        let authority = Arc::new(Authority {
            unused: AtomicBool::new(true),
            live,
        });
        let endpoint = Endpoint::bind(FIXTURE_ORIGIN, authority).await.expect("bind");
        let peak = Arc::clone(&endpoint.peak_tasks);
        let address = endpoint.address().expect("address");
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(endpoint.serve(stopped));
        let mut held = Vec::new();
        for _ in 0..CAPACITY {
            held.push(connect(address, &[FIXTURE_ORIGIN]).await.expect("upgrade"));
        }
        for _ in 0..64 {
            assert!(connect(address, &[FIXTURE_ORIGIN]).await.is_none());
        }
        assert_eq!(peak.load(Ordering::Relaxed), CAPACITY);
        drop(held);
        // Repeated failed authentication creates rapidly finishing tasks and
        // exercises accounting while completed entries wait to be joined.
        for _ in 0..64 {
            if let Some(mut client) = connect(address, &[FIXTURE_ORIGIN]).await {
                assert!(!authenticate(&mut client, b"wrong").await);
            }
        }
        assert!(peak.load(Ordering::Relaxed) <= CAPACITY);
        stop.send(Ok(())).expect("stop");
        task.await.expect("join").expect("serve");
    }
}
