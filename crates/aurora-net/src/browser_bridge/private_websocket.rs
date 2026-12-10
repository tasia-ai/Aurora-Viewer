//! Shared control protocol, never a production consent or egress authority.
//! Origin limits browsers; it does not authenticate a local process. The one-use
//! ticket authenticates the account session, not the human's UI confirmation.
//! Loss cancels pending work, but cannot retract bytes already being sent.
use std::{future::Future, path::PathBuf, time::Duration};
#[cfg(test)]
use std::{io, net::SocketAddr};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{interval, timeout},
};
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request, Response},
    http::StatusCode,
    protocol::WebSocketConfig,
};
use zeroize::Zeroizing;

#[cfg(test)]
use super::loopback_policy::listener_address;
use super::{
    broker_client::{Client, LossSignal},
    loopback_policy::origin_matches,
};
#[cfg(test)]
use tokio::net::{TcpListener, TcpStream};

const DEADLINE: Duration = Duration::from_secs(2);
const MAX_FRAME: usize = 2048;
const MAX_REQUESTS: usize = 12;
// This is separate from controls; the broker also enforces its own shared,
// finite frame budget and can require reauthentication earlier.
const MAX_IDLE_HEARTBEATS: usize = 14;
const HEARTBEAT: Duration = Duration::from_millis(900);

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Control {
    Admit { ticket: Ticket },
    Attempt { url: String },
    Confirm { displayed: String },
    Cancel,
    Disconnect,
}

// Do not derive Debug or Clone for a ticket. Wrapping during deserialization
// also wipes it if a later field makes the whole control invalid.
struct Ticket(Zeroizing<String>);

impl<'de> Deserialize<'de> for Ticket {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|ticket| Self(Zeroizing::new(ticket)))
    }
}

// tungstenite 0.30 stores text in Bytes; converting a uniquely owned Bytes
// may reuse its allocation, but shared/sliced buffers may require a copy.
// Frame parsing, fragmented-message assembly, serde's internally tagged
// buffering and escape scratch space, the allocator, kernel and peer may
// retain other copies beyond our control.
// This only wipes the returned application-owned buffer, not those copies.
fn control(message: Message) -> Option<Control> {
    let is_text = matches!(&message, Message::Text(_));
    let bytes = Zeroizing::new(Vec::from(message.into_data()));
    if is_text { serde_json::from_slice(&bytes).ok() } else { None }
}

fn discard(message: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>) {
    if let Some(Ok(message)) = message {
        drop(Zeroizing::new(Vec::from(message.into_data())));
    }
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum Reply<'a> {
    Admitted,
    Warning {
        url: &'a str,
    },
    Prepared {
        url: &'a str,
    },
    /// This reports only a browser assertion, never authenticated consent.
    AssertionAccepted,
    Cancelled,
}

#[cfg(test)]
struct Endpoint {
    listener: TcpListener,
    origin: String,
    broker: PathBuf,
    broker_uid: u32,
}

#[cfg(test)]
impl Endpoint {
    async fn bind(origin: &str, broker: PathBuf, broker_uid: u32, port: u16) -> io::Result<Self> {
        let canonical_origin = super::login_attempt::canonical(&format!("{origin}/"));
        if !origin.starts_with("https://")
            || canonical_origin.as_ref().map(|url| url.as_str()) != Some(format!("{origin}/").as_str())
            || canonical_origin
                .as_ref()
                .is_none_or(|url| url.path() != "/" || url.query().is_some() || url.fragment().is_some())
            || broker_uid == 0
            || log::STATIC_MAX_LEVEL > log::LevelFilter::Info
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid fixture configuration"));
        }
        Ok(Self {
            listener: TcpListener::bind(listener_address(port)).await?,
            origin: origin.to_owned(),
            broker,
            broker_uid,
        })
    }

    fn address(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    // Cancellation is requested by sending or dropping `stop`, not by aborting
    // this future: abrupt future cancellation can abort children on JoinSet
    // drop but cannot asynchronously join them.
    async fn serve(self, mut stop: tokio::sync::oneshot::Receiver<io::Result<()>>) -> io::Result<()> {
        let mut tasks = tokio::task::JoinSet::new();
        let result = loop {
            tokio::select! {
                result = &mut stop => break result.unwrap_or(Ok(())),
                accepted = self.listener.accept() => {
                    let (stream, remote) = match accepted {
                        Ok(value) => value,
                        Err(error) => break Err(error),
                    };
                    if !remote.ip().is_loopback() || tasks.len() >= 4 { continue; }
                    let origin = self.origin.clone();
                    let broker = self.broker.clone();
                    let uid = self.broker_uid;
                    tasks.spawn(async move { connection(stream, &origin, broker, uid).await });
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        };
        tasks.abort_all();
        // Aborted async tasks are expected to terminate immediately, but do
        // not let cleanup block the fixture indefinitely.
        let _ = timeout(DEADLINE, async { while tasks.join_next().await.is_some() {} }).await;
        result
    }
}

// Loss has priority when both branches are ready. Cancellation drops a consuming
// broker operation, and therefore its sole Client; it is never reused.
async fn while_live<T>(loss: LossSignal, operation: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        _ = loss.wait() => None,
        value = operation => Some(value),
    }
}

pub(super) async fn connection<S: AsyncRead + AsyncWrite + Unpin>(stream: S, origin: &str, broker: PathBuf, uid: u32) -> Option<()> {
    #[allow(clippy::result_large_err)]
    let callback = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        if origin_matches(origin, request.headers().get_all("origin").iter().map(|v| v.as_bytes())) {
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
        .max_write_buffer_size(4096);
    let mut socket = timeout(
        DEADLINE,
        tokio_tungstenite::accept_hdr_async_with_config(stream, callback, Some(config)),
    )
    .await
    .ok()?
    .ok()?;
    let first = timeout(DEADLINE, socket.next()).await.ok()??.ok()?;
    let Control::Admit { ticket } = control(first)? else {
        return None;
    };
    let mut client = tokio::select! {
        biased;
        message = socket.next() => { discard(message); return None; },
        result = timeout(DEADLINE, Client::connect(&broker, uid, ticket.0.as_bytes())) => result.ok()?.ok()?,
    };
    drop(ticket);
    while_live(client.loss_signal(), send(&mut socket, &Reply::Admitted)).await??;
    let mut heartbeat = interval(HEARTBEAT);
    heartbeat.tick().await;
    let mut controls = 0;
    let mut heartbeats = 0;
    loop {
        let loss = client.loss_signal();
        let request = tokio::select! {
            biased;
            _ = loss.wait() => return None,
            _ = heartbeat.tick() => {
                if heartbeats >= MAX_IDLE_HEARTBEATS { return None; }
                heartbeats += 1;
                let loss = client.loss_signal();
                client = tokio::select! {
                    biased;
                    message = socket.next() => { discard(message); return None; },
                    result = while_live(loss, client.heartbeat()) => result?.ok()?,
                };
                continue;
            }
            message = socket.next() => message?.ok()?,
        };
        if controls >= MAX_REQUESTS {
            discard(Some(Ok(request)));
            return None;
        }
        controls += 1;
        match control(request)? {
            Control::Attempt { url } => {
                let loss = client.loss_signal();
                client = tokio::select! {
                    biased;
                    message = socket.next() => { discard(message); return None; },
                    result = while_live(loss, client.create(&url)) => result?.ok()?,
                };
                let reply = match client.warning() {
                    Some(warning) => Reply::Warning { url: warning },
                    None => Reply::Prepared {
                        url: client.prepared_https()?,
                    },
                };
                while_live(client.loss_signal(), send(&mut socket, &reply)).await??;
            }
            Control::Confirm { displayed } => {
                let loss = client.loss_signal();
                client = tokio::select! {
                    biased;
                    message = socket.next() => { discard(message); return None; },
                    result = while_live(loss, client.confirm_untrusted(&displayed)) => result?.ok()?,
                };
                while_live(client.loss_signal(), send(&mut socket, &Reply::AssertionAccepted)).await??;
            }
            Control::Cancel => {
                let loss = client.loss_signal();
                client = tokio::select! {
                    biased;
                    message = socket.next() => { discard(message); return None; },
                    result = while_live(loss, client.cancel()) => result?.ok()?,
                };
                while_live(client.loss_signal(), send(&mut socket, &Reply::Cancelled)).await??;
            }
            Control::Disconnect => return Some(()),
            Control::Admit { .. } => return None,
        }
    }
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(socket: &mut tokio_tungstenite::WebSocketStream<S>, reply: &Reply<'_>) -> Option<()> {
    let text = serde_json::to_string(reply).ok()?;
    timeout(DEADLINE, socket.send(Message::Text(text.into()))).await.ok()?.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_bridge::{broker_database, broker_session, broker_transport::Peer};
    use sha2::{Digest, Sha256};
    use tokio::net::{UnixListener, UnixStream};
    use tokio_tungstenite::{WebSocketStream, tungstenite::client::IntoClientRequest};

    type Socket = WebSocketStream<TcpStream>;

    #[test]
    fn admission_parser_rejects_bad_controls_and_accepts_escaped_tickets() {
        let accepted = control(Message::Text(r#"{"type":"Admit","ticket":"\u0061"}"#.into()));
        assert!(matches!(accepted, Some(Control::Admit { ticket }) if ticket.0.as_str() == "a"));
        for invalid in [
            r#"{"type":"Admit","ticket":"a","ticket":"b"}"#,
            r#"{"type":"Admit","ticket":"a","extra":0}"#,
            r#"{"type":"Admit","ticket":"a""#,
        ] {
            assert!(control(Message::Text(invalid.into())).is_none());
        }
        assert!(control(Message::Binary(vec![1, 2, 3].into())).is_none());
    }

    #[tokio::test]
    async fn rejects_unsafe_configuration() {
        for origin in [
            "",
            "http://viewer.example",
            "https://viewer.example/path",
            "https://viewer.example?x=1",
        ] {
            assert!(Endpoint::bind(origin, PathBuf::from("/unused"), 1, 0).await.is_err());
        }
        assert!(
            Endpoint::bind("https://viewer.example", PathBuf::from("/unused"), 0, 0)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn stalled_handshakes_are_bounded_and_slots_recover() {
        let (_, db, dir) = broker_database::tests::fixture();
        let endpoint = Endpoint::bind("https://viewer.example", dir.join("unused.sock"), 1, 0)
            .await
            .unwrap();
        let address = endpoint.address().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(endpoint.serve(stopped));
        let mut stalled = Vec::new();
        for _ in 0..4 {
            stalled.push(TcpStream::connect(address).await.unwrap());
        }
        // All four handshakes remain incomplete until the absolute deadline.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(connect(address, "https://viewer.example").await.is_none());
        tokio::time::sleep(DEADLINE + Duration::from_millis(100)).await;
        let mut recovered = connect(address, "https://viewer.example").await.unwrap();
        stop.send(Ok(())).unwrap();
        timeout(DEADLINE, server).await.unwrap().unwrap().unwrap();
        closed(&mut recovered).await;
        drop((stalled, db));
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn connect(addr: SocketAddr, origin: &str) -> Option<Socket> {
        let mut request = format!("ws://{addr}/").into_client_request().ok()?;
        request.headers_mut().append("origin", origin.parse().ok()?);
        let stream = TcpStream::connect(addr).await.ok()?;
        timeout(DEADLINE, tokio_tungstenite::client_async(request, stream))
            .await
            .ok()?
            .ok()
            .map(|p| p.0)
    }

    async fn request(socket: &mut Socket, text: &str) -> Option<serde_json::Value> {
        socket.send(Message::Text(text.to_owned().into())).await.ok()?;
        let Message::Text(text) = timeout(DEADLINE, socket.next()).await.ok()??.ok()? else {
            return None;
        };
        serde_json::from_str(&text).ok()
    }

    async fn closed(socket: &mut Socket) {
        assert!(matches!(
            timeout(Duration::from_secs(3), socket.next()).await,
            Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_))))
        ));
    }

    // Explicit, bounded offline harness: the same broker, database authority and
    // endpoint as the socket tests, with synthetic records only.
    #[tokio::test]
    #[ignore]
    async fn manual_browser_offline_harness() {
        let (worker, db, dir) = broker_database::tests::fixture();
        db.execute("UPDATE sessions SET expires_at=unixepoch()+300", []).unwrap();
        db.execute("UPDATE bridge_tickets SET expires_at=unixepoch()+300", []).unwrap();
        for byte in *b"bc" {
            let hash: String = Sha256::digest([byte; 43]).iter().map(|b| format!("{b:02x}")).collect();
            db.execute(
                "INSERT INTO bridge_tickets VALUES (?1,?2,unixepoch(),unixepoch()+300)",
                rusqlite::params![hash, "a".repeat(64)],
            )
            .unwrap();
        }
        let path = dir.join("browser.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0, "run as non-root");
        let broker = tokio::spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                if let Some(authority) = worker.session() {
                    tasks.spawn(async move {
                        if let Ok(peer) = Peer::authenticate(stream, uid) {
                            let _ = broker_session::run(peer, authority).await;
                        }
                    });
                }
            }
        });
        let endpoint = Endpoint::bind("https://127.0.0.1:8765", path, uid, 0).await.unwrap();
        println!("OFFLINE_WS_PORT={}", endpoint.address().unwrap().port());
        println!("OFFLINE_TEMP_DIR={}", dir.display());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(endpoint.serve(stopped));
        tokio::time::sleep(Duration::from_secs(300)).await;
        let _ = stop.send(Ok(()));
        timeout(DEADLINE, server).await.unwrap().unwrap().unwrap();
        broker.abort();
        let _ = broker.await;
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn real_socket_control_one_use_cross_session_and_revocation() {
        let (worker, db, dir) = broker_database::tests::fixture();
        for byte in *b"bcd" {
            let hash: String = Sha256::digest([byte; 43]).iter().map(|b| format!("{b:02x}")).collect();
            db.execute(
                "INSERT INTO bridge_tickets VALUES (?1,?2,unixepoch(),unixepoch()+30)",
                rusqlite::params![hash, "a".repeat(64)],
            )
            .unwrap();
        }
        let path = dir.join("ws-broker.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0, "run as non-root");
        let broker = tokio::spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                if let Some(authority) = worker.session() {
                    tasks.spawn(async move { broker_session::run(Peer::authenticate(stream, uid).unwrap(), authority).await });
                }
            }
        });
        let endpoint = Endpoint::bind("https://viewer.example", path, uid, 0).await.unwrap();
        let addr = endpoint.address().unwrap();
        assert!(addr.ip().is_loopback());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(endpoint.serve(stopped));
        assert!(connect(addr, "https://evil.example").await.is_none());
        let mut one = connect(addr, "https://viewer.example").await.unwrap();
        let mut two = connect(addr, "https://viewer.example").await.unwrap();
        let admit = |c: char| format!(r#"{{"type":"Admit","ticket":"{}"}}"#, c.to_string().repeat(43));
        assert_eq!(request(&mut one, &admit('a')).await.unwrap()["type"], "Admitted");
        assert_eq!(request(&mut two, &admit('b')).await.unwrap()["type"], "Admitted");
        let mut replay = connect(addr, "https://viewer.example").await.unwrap();
        assert!(request(&mut replay, &admit('a')).await.is_none());
        let warning = request(&mut one, r#"{"type":"Attempt","url":"http://example.invalid/login"}"#)
            .await
            .unwrap();
        assert_eq!(warning["type"], "Warning");
        // A different session cannot confirm another session's attempt.
        let confirm = serde_json::json!({"type":"Confirm","displayed":warning["url"]}).to_string();
        assert!(request(&mut two, &confirm).await.is_none());
        assert_eq!(request(&mut one, &confirm).await.unwrap()["type"], "AssertionAccepted");
        assert_eq!(request(&mut one, r#"{"type":"Cancel"}"#).await.unwrap()["type"], "Cancelled");
        let prepared = request(&mut one, r#"{"type":"Attempt","url":"https://EXAMPLE.invalid:443/login?q=1"}"#)
            .await
            .unwrap();
        assert_eq!(
            prepared,
            serde_json::json!({"type":"Prepared","url":"https://example.invalid/login?q=1"})
        );
        let mut disconnected = connect(addr, "https://viewer.example").await.unwrap();
        assert_eq!(request(&mut disconnected, &admit('c')).await.unwrap()["type"], "Admitted");
        assert!(request(&mut disconnected, r#"{"type":"Disconnect"}"#).await.is_none());
        let mut loss = connect(addr, "https://viewer.example").await.unwrap();
        assert_eq!(request(&mut loss, &admit('d')).await.unwrap()["type"], "Admitted");
        db.execute("DELETE FROM sessions", []).unwrap();
        closed(&mut one).await;
        closed(&mut loss).await;
        stop.send(Ok(())).unwrap();
        timeout(DEADLINE, server).await.unwrap().unwrap().unwrap();
        broker.abort();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn idle_socket_closes_when_private_broker_disappears() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let path = dir.join("loss.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0, "run as non-root");
        let broker = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), worker.session().unwrap()).await
        });
        let endpoint = Endpoint::bind("https://viewer.example", path, uid, 0).await.unwrap();
        let address = endpoint.address().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(endpoint.serve(stopped));
        let mut socket = connect(address, "https://viewer.example").await.unwrap();
        let admit = format!(r#"{{"type":"Admit","ticket":"{}"}}"#, "a".repeat(43));
        assert_eq!(request(&mut socket, &admit).await.unwrap()["type"], "Admitted");
        broker.abort();
        closed(&mut socket).await;
        stop.send(Ok(())).unwrap();
        timeout(DEADLINE, server).await.unwrap().unwrap().unwrap();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn idle_heartbeats_do_not_consume_control_budget() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let path = dir.join("idle-long.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let broker = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), worker.session().unwrap()).await
        });
        let endpoint = Endpoint::bind("https://viewer.example", path, uid, 0).await.unwrap();
        let address = endpoint.address().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(endpoint.serve(stopped));
        let mut socket = connect(address, "https://viewer.example").await.unwrap();
        let admit = format!(r#"{{"type":"Admit","ticket":"{}"}}"#, "a".repeat(43));
        assert_eq!(request(&mut socket, &admit).await.unwrap()["type"], "Admitted");
        tokio::time::sleep(Duration::from_millis(6500)).await;
        assert_eq!(
            request(&mut socket, r#"{"type":"Attempt","url":"http://example.invalid/login"}"#)
                .await
                .unwrap()["type"],
            "Warning"
        );
        // The stop error exercises the same bounded cleanup as an accept error.
        stop.send(Err(io::Error::other("synthetic stop"))).unwrap();
        assert!(timeout(DEADLINE, server).await.unwrap().unwrap().is_err());
        closed(&mut socket).await;
        broker.abort();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn broker_loss_cancels_pending_control_operations() {
        for action in ["attempt", "confirm", "cancel"] {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (worker, db, dir) = broker_database::tests::fixture();
            let path = dir.join("pending.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
            assert_ne!(uid, 0);
            let authority = worker.session().unwrap();
            let (proxy_broker, broker_stream) = UnixStream::pair().unwrap();
            let broker = tokio::spawn(async move { broker_session::run(Peer::authenticate(broker_stream, uid).unwrap(), authority).await });
            let opcode = match action {
                "attempt" => 3,
                "confirm" => 5,
                _ => 4,
            };
            let (observed, held) = tokio::sync::oneshot::channel();
            // A private, test-only frame gate confirms the consuming client
            // operation has sent its request, then holds it. Unlike a database
            // stall, it also holds cancel, which does not check the database.
            let proxy = tokio::spawn(async move {
                let (client, _) = listener.accept().await.unwrap();
                let (mut client_read, mut client_write) = client.into_split();
                let (mut broker_read, mut broker_write) = proxy_broker.into_split();
                let requests = async {
                    let mut observed = Some(observed);
                    loop {
                        let mut prefix = [0; 2];
                        client_read.read_exact(&mut prefix).await?;
                        let length = usize::from(u16::from_be_bytes(prefix));
                        if !super::super::broker_frame::allowed(length) {
                            return Err(io::Error::other("invalid test frame"));
                        }
                        let mut frame = vec![0; length];
                        client_read.read_exact(&mut frame).await?;
                        if frame[0] == opcode {
                            if let Some(observed) = observed.take() {
                                let _ = observed.send(());
                            }
                            std::future::pending::<()>().await;
                        }
                        broker_write.write_all(&prefix).await?;
                        broker_write.write_all(&frame).await?;
                    }
                    #[allow(unreachable_code)]
                    Ok::<(), io::Error>(())
                };
                let replies = tokio::io::copy(&mut broker_read, &mut client_write);
                tokio::select! {
                    result = requests => { let _ = result; }
                    result = replies => { let _ = result; }
                }
            });
            let endpoint = Endpoint::bind("https://viewer.example", path, uid, 0).await.unwrap();
            let address = endpoint.address().unwrap();
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let server = tokio::spawn(endpoint.serve(stopped));
            let mut socket = connect(address, "https://viewer.example").await.unwrap();
            let admit = format!(r#"{{"type":"Admit","ticket":"{}"}}"#, "a".repeat(43));
            assert_eq!(request(&mut socket, &admit).await.unwrap()["type"], "Admitted");
            let attempt = r#"{"type":"Attempt","url":"http://example.invalid/login"}"#;
            let warning = if action == "attempt" {
                None
            } else {
                Some(request(&mut socket, attempt).await.unwrap())
            };
            let text = match action {
                "attempt" => attempt.to_owned(),
                "confirm" => serde_json::json!({"type":"Confirm","displayed":warning.unwrap()["url"]}).to_string(),
                _ => r#"{"type":"Cancel"}"#.to_owned(),
            };
            socket.send(Message::Text(text.into())).await.unwrap();
            timeout(DEADLINE, held).await.expect("request reached gate").expect("gate alive");
            broker.abort();
            let _ = broker.await;
            timeout(DEADLINE, proxy).await.unwrap().unwrap();
            closed(&mut socket).await;
            stop.send(Ok(())).unwrap();
            timeout(DEADLINE, server).await.unwrap().unwrap().unwrap();
            drop((worker, db));
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn malformed_control_and_cancelled_listener_close_sockets() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let path = dir.join("malformed.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let broker = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), worker.session().unwrap()).await
        });
        let endpoint = Endpoint::bind("https://viewer.example", path, uid, 0).await.unwrap();
        let address = endpoint.address().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(endpoint.serve(stopped));
        let mut malformed = connect(address, "https://viewer.example").await.unwrap();
        let admit = format!(r#"{{"type":"Admit","ticket":"{}"}}"#, "a".repeat(43));
        assert_eq!(request(&mut malformed, &admit).await.unwrap()["type"], "Admitted");
        assert!(request(&mut malformed, r#"{"type":"Cancel","password":[1]}"#).await.is_none());
        // An unauthenticated upgrade still belongs to the listener and must be
        // joined on stop, rather than waiting for its admission deadline.
        let mut pending = connect(address, "https://viewer.example").await.unwrap();
        drop(stop);
        timeout(DEADLINE, server).await.unwrap().unwrap().unwrap();
        closed(&mut pending).await;
        broker.abort();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
