//! Locally reachable synthetic control endpoint, never a production consent authority.
//! Origin limits browsers; it does not authenticate a local process. The one-use
//! ticket authenticates the account session, not the human's UI confirmation.
use std::{io, net::SocketAddr, path::PathBuf, time::Duration};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::{
    net::{TcpListener, TcpStream},
    time::{interval, timeout},
};
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request, Response},
    http::StatusCode,
    protocol::WebSocketConfig,
};

use super::{
    broker_client::Client,
    loopback_policy::{listener_address, origin_matches},
};

const DEADLINE: Duration = Duration::from_secs(2);
const MAX_FRAME: usize = 2048;
const MAX_REQUESTS: usize = 12;

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Control {
    Admit { ticket: String },
    Attempt { url: String },
    Confirm { displayed: String },
    Cancel,
    Disconnect,
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum Reply<'a> {
    Admitted,
    Warning {
        url: &'a str,
    },
    /// This reports only a browser assertion, never authenticated consent.
    AssertionAccepted,
    Cancelled,
}

struct Endpoint {
    listener: TcpListener,
    origin: String,
    broker: PathBuf,
    broker_uid: u32,
}

impl Endpoint {
    async fn bind(origin: &str, broker: PathBuf, broker_uid: u32) -> io::Result<Self> {
        if origin.is_empty() || broker_uid == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid fixture configuration"));
        }
        Ok(Self {
            listener: TcpListener::bind(listener_address(0)).await?,
            origin: origin.to_owned(),
            broker,
            broker_uid,
        })
    }

    fn address(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    async fn serve(self) -> io::Result<()> {
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (stream, remote) = accepted?;
                    if !remote.ip().is_loopback() || tasks.len() >= 4 { continue; }
                    let origin = self.origin.clone();
                    let broker = self.broker.clone();
                    let uid = self.broker_uid;
                    tasks.spawn(async move { connection(stream, &origin, broker, uid).await });
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
    }
}

async fn connection(stream: TcpStream, origin: &str, broker: PathBuf, uid: u32) -> Option<()> {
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
    let Message::Text(first) = first else { return None };
    let Control::Admit { ticket } = serde_json::from_str(&first).ok()? else {
        return None;
    };
    drop(first);
    let mut client = Client::connect(&broker, uid, ticket.as_bytes()).await.ok()?;
    drop(ticket);
    send(&mut socket, &Reply::Admitted).await?;
    let mut heartbeat = interval(Duration::from_millis(500));
    heartbeat.tick().await;
    for _ in 0..MAX_REQUESTS {
        let loss = client.loss_signal();
        let request = tokio::select! {
            biased;
            _ = loss.wait() => return None,
            _ = heartbeat.tick() => {
                client = client.heartbeat().await.ok()?;
                continue;
            }
            message = socket.next() => message?.ok()?,
        };
        let Message::Text(text) = request else { return None };
        match serde_json::from_str(&text).ok()? {
            Control::Attempt { url } => {
                client = client.create(&url).await.ok()?;
                let warning = client.warning()?;
                send(&mut socket, &Reply::Warning { url: warning }).await?;
            }
            Control::Confirm { displayed } => {
                client = client.confirm_untrusted(&displayed).await.ok()?;
                send(&mut socket, &Reply::AssertionAccepted).await?;
            }
            Control::Cancel => {
                client = client.cancel().await.ok()?;
                send(&mut socket, &Reply::Cancelled).await?;
            }
            Control::Disconnect => return Some(()),
            Control::Admit { .. } => return None,
        }
    }
    None
}

async fn send(socket: &mut tokio_tungstenite::WebSocketStream<TcpStream>, reply: &Reply<'_>) -> Option<()> {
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

    #[tokio::test]
    async fn real_socket_control_one_use_cross_session_and_revocation() {
        let (worker, db, dir) = broker_database::tests::fixture();
        for byte in [b'b', b'c', b'd'] {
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
        let endpoint = Endpoint::bind("https://viewer.example", path, uid).await.unwrap();
        let addr = endpoint.address().unwrap();
        assert!(addr.ip().is_loopback());
        let server = tokio::spawn(endpoint.serve());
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
        let mut disconnected = connect(addr, "https://viewer.example").await.unwrap();
        assert_eq!(request(&mut disconnected, &admit('c')).await.unwrap()["type"], "Admitted");
        assert!(request(&mut disconnected, r#"{"type":"Disconnect"}"#).await.is_none());
        let mut loss = connect(addr, "https://viewer.example").await.unwrap();
        assert_eq!(request(&mut loss, &admit('d')).await.unwrap()["type"], "Admitted");
        db.execute("DELETE FROM sessions", []).unwrap();
        closed(&mut one).await;
        closed(&mut loss).await;
        server.abort();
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
        let endpoint = Endpoint::bind("https://viewer.example", path, uid).await.unwrap();
        let address = endpoint.address().unwrap();
        let server = tokio::spawn(endpoint.serve());
        let mut socket = connect(address, "https://viewer.example").await.unwrap();
        let admit = format!(r#"{{"type":"Admit","ticket":"{}"}}"#, "a".repeat(43));
        assert_eq!(request(&mut socket, &admit).await.unwrap()["type"], "Admitted");
        broker.abort();
        closed(&mut socket).await;
        server.abort();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
