//! Disconnected loopback ingress, not authentication, consent or egress.
//! Nothing constructs this listener in production. Never log request data.
use std::{io, net::Ipv4Addr, sync::Arc, time::Duration};

use futures_util::StreamExt;
use serde::Deserialize;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::timeout,
};
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request, Response},
    http::StatusCode,
    protocol::{Message, WebSocketConfig},
};
use zeroize::Zeroize;

use super::login_attempt::canonical;

const MAX_CONNECTIONS: usize = 4;
const MAX_MESSAGE: usize = 8192;
const MAX_USERNAME: usize = 256;
const MAX_PASSWORD: usize = 1024;
const DEADLINE: Duration = Duration::from_secs(5);

// No Debug, Clone or Serialize. Ownership crosses only a bounded channel.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    uri: String,
    username: String,
    password: Vec<u8>,
}

// A queued item may remain in the channel after disconnect or shutdown.
// Consumers must discard it when the sender is closed, and observe closure
// throughout any future operation. This signal is not egress authority and
// cannot retract side effects or guarantee detection before bytes are sent.
struct Queued {
    login: Login,
    connection: watch::Receiver<bool>,
}

impl Queued {
    fn is_live(&self) -> bool {
        self.connection.has_changed().is_ok() && !*self.connection.borrow()
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        self.uri.zeroize();
        self.username.zeroize();
        self.password.zeroize();
    }
}

impl Login {
    fn valid(&self) -> bool {
        canonical(&self.uri).is_some()
            && !self.username.is_empty()
            && self.username.len() <= MAX_USERNAME
            && !self.username.chars().any(char::is_control)
            && !self.password.is_empty()
            && self.password.len() <= MAX_PASSWORD
    }
}

fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(1024)
        .write_buffer_size(0)
        .max_write_buffer_size(1024)
        .max_frame_size(Some(MAX_MESSAGE))
        .max_message_size(Some(MAX_MESSAGE))
        .accept_unmasked_frames(false)
}

// The private caller must provide authenticated admission before using the
// parsed request. Origin and a loopback address are not authentication.
fn safe_logging(static_max: log::LevelFilter) -> bool {
    static_max <= log::LevelFilter::Info
}

async fn connection(
    stream: TcpStream,
    origin: &str,
    sender: &mpsc::Sender<Queued>,
    mut shutdown: watch::Receiver<bool>,
    allow_test_logging: bool,
) {
    // Both debug and trace can expose user-controlled data. Runtime filters
    // can change concurrently; a compile-time ceiling is required.
    if !(cfg!(test) && allow_test_logging) && !safe_logging(log::STATIC_MAX_LEVEL) {
        return;
    }
    #[allow(clippy::result_large_err)]
    let check = |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        let mut origins = request.headers().get_all("origin").iter();
        if matches!((origins.next(), origins.next()), (Some(value), None) if value.as_bytes() == origin.as_bytes()) && !origin.is_empty() {
            Ok(response)
        } else {
            let mut denied = ErrorResponse::new(None);
            *denied.status_mut() = StatusCode::FORBIDDEN;
            Err(denied)
        }
    };
    let operation = async {
        let (connection, lifetime) = watch::channel(false);
        let mut socket = tokio_tungstenite::accept_hdr_async_with_config(stream, check, Some(config()))
            .await
            .ok()?;
        let Message::Text(text) = socket.next().await?.ok()? else {
            return None;
        };
        let login: Login = serde_json::from_str(&text).ok()?;
        if !login.valid() {
            return None;
        }
        // Prioritize socket closure while waiting for the single queue slot.
        // Once sent, the consumer owns it; this cannot cancel its side effects.
        tokio::select! {
            biased;
            _ = socket.next() => return None,
            result = sender.send(Queued { login, connection: lifetime }) => result.ok()?,
        }
        // Keep the signal alive only while the same socket remains open.
        // Any further browser message ends this one-request connection.
        let _ = socket.next().await;
        drop(connection);
        Some(())
    };
    // One absolute deadline covers both handshake and the complete message,
    // including slow or endless fragmented input.
    tokio::select! {
        biased;
        _ = shutdown.changed() => {}
        _ = timeout(DEADLINE, operation) => {}
    }
}

// Binding is explicitly invoked by a future private owner; there is no
// environment switch or public endpoint. Dropping serve aborts all children.
async fn serve(
    listener: TcpListener,
    origin: Arc<str>,
    sender: mpsc::Sender<Queued>,
    mut stop: oneshot::Receiver<()>,
    allow_test_logging: bool,
) -> io::Result<()> {
    if listener.local_addr()?.ip() != Ipv4Addr::LOCALHOST
        || origin.is_empty()
        || sender.max_capacity() != 1
        || (allow_test_logging && !cfg!(test))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid private ingress"));
    }
    let mut tasks = JoinSet::new();
    let (shutdown, _) = watch::channel(false);
    let result = loop {
        tokio::select! {
            biased;
            _ = &mut stop => break Ok(()),
            joined = tasks.join_next(), if !tasks.is_empty() => {
                if matches!(joined, Some(Err(_))) {
                    break Err(io::Error::other("private ingress task failed"));
                }
            }
            accepted = listener.accept() => {
                let (stream, peer) = match accepted { Ok(pair) => pair, Err(error) => break Err(error) };
                if !peer.ip().is_loopback() || tasks.len() >= MAX_CONNECTIONS {
                    continue;
                }
                let origin = Arc::clone(&origin);
                let sender = sender.clone();
                let shutdown = shutdown.subscribe();
                tasks.spawn(async move { connection(stream, &origin, &sender, shutdown, allow_test_logging).await });
            }
        }
    };
    shutdown.send_replace(true);
    let joined = timeout(DEADLINE, async {
        let mut failed = false;
        while let Some(task) = tasks.join_next().await {
            failed |= task.is_err();
        }
        failed
    })
    .await;
    match joined {
        Ok(false) => {}
        Ok(true) => return Err(io::Error::other("private ingress task failed")),
        Err(_) => {
            tasks.abort_all();
            let _ = timeout(DEADLINE, async { while tasks.join_next().await.is_some() {} }).await;
            return Err(io::Error::new(io::ErrorKind::TimedOut, "private ingress shutdown"));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::SinkExt;
    use tokio::io::AsyncWriteExt;
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue};

    async fn client(address: std::net::SocketAddr) -> tokio_tungstenite::WebSocketStream<TcpStream> {
        let mut request = format!("ws://{address}/").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_static("https://example.invalid"));
        let stream = TcpStream::connect(address).await.unwrap();
        tokio_tungstenite::client_async(request, stream).await.unwrap().0
    }

    fn synthetic_login() -> Login {
        Login {
            uri: "https://example.invalid/".into(),
            username: "synthetic".into(),
            password: vec![1],
        }
    }

    const SYNTHETIC: &str = r#"{"uri":"https://example.invalid/","username":"synthetic","password":[1]}"#;

    #[tokio::test]
    async fn disconnect_while_full_completes_without_shutdown_or_late_delivery() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, mut received) = mpsc::channel(1);
        let (_live, lifetime) = watch::channel(false);
        assert!(
            sender
                .try_send(Queued {
                    login: synthetic_login(),
                    connection: lifetime
                })
                .is_ok()
        );
        let (_stop, stopped) = watch::channel(false);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            connection(stream, "https://example.invalid", &sender, stopped, true).await;
        });
        let mut socket = client(address).await;
        socket.send(Message::Text(SYNTHETIC.into())).await.unwrap();
        drop(socket);
        timeout(DEADLINE, server).await.unwrap().unwrap();
        assert!(received.try_recv().is_ok());
        assert!(received.try_recv().is_err());
    }

    #[tokio::test]
    async fn shutdown_joins_child_and_invalidates_already_queued_item() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, mut received) = mpsc::channel(1);
        let monitor = sender.clone();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(serve(listener, Arc::from("https://example.invalid"), sender, stopped, true));
        let mut socket = client(address).await;
        socket.send(Message::Text(SYNTHETIC.into())).await.unwrap();
        timeout(DEADLINE, async {
            while monitor.capacity() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        stop.send(()).unwrap();
        assert!(timeout(DEADLINE, server).await.unwrap().unwrap().is_ok());
        let queued = received.try_recv().ok().unwrap();
        assert!(!queued.is_live());
        assert!(timeout(DEADLINE, socket.next()).await.unwrap().is_none_or(|m| m.is_err()));
        assert_eq!(queued.login.password, [1]);
    }

    #[tokio::test]
    async fn actual_logging_ceiling_refuses_before_handshake() {
        if safe_logging(log::STATIC_MAX_LEVEL) {
            return;
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, mut received) = mpsc::channel(1);
        let (_stop, stopped) = watch::channel(false);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            connection(stream, "https://example.invalid", &sender, stopped, false).await;
        });
        let mut request = format!("ws://{address}/").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_static("https://example.invalid"));
        let stream = TcpStream::connect(address).await.unwrap();
        assert!(tokio_tungstenite::client_async(request, stream).await.is_err());
        server.await.unwrap();
        assert!(received.try_recv().is_err());
    }

    #[tokio::test]
    async fn repeated_connections_are_reaped_without_exhausting_slots() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, _received) = mpsc::channel(1);
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(serve(listener, Arc::from("https://example.invalid"), sender, stopped, true));
        for _ in 0..(MAX_CONNECTIONS * 8) {
            let mut socket = client(address).await;
            socket.send(Message::Binary(vec![1].into())).await.unwrap();
            let _ = timeout(DEADLINE, socket.next()).await.unwrap();
        }
        stop.send(()).unwrap();
        assert!(timeout(DEADLINE, server).await.unwrap().unwrap().is_ok());
    }

    #[tokio::test]
    async fn synthetic_socket_accepts_one_bounded_request_and_rejects_bad_inputs() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, mut received) = mpsc::channel(1);
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve(listener, Arc::from("https://example.invalid"), sender, stopped, true));
        for (body, expected) in [
            (
                r#"{"uri":"https://example.invalid/","username":"synthetic","password":[1,2,255]}"#.to_owned(),
                1,
            ),
            (
                r#"{"uri":"https://example.invalid/","username":"synthetic","password":[1],"extra":0}"#.to_owned(),
                0,
            ),
            ("x".repeat(MAX_MESSAGE + 1), 0),
        ] {
            let mut request = format!("ws://{address}/").into_client_request().unwrap();
            request
                .headers_mut()
                .insert("origin", HeaderValue::from_static("https://example.invalid"));
            let stream = TcpStream::connect(address).await.unwrap();
            let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
            let _ = socket.send(Message::Text(body.into())).await;
            let closed = timeout(DEADLINE + Duration::from_secs(2), socket.next())
                .await
                .expect("server must close within the deadline");
            assert!(closed.is_none_or(|result| result.is_err() || matches!(result, Ok(Message::Close(_)))));
            assert_eq!(usize::from(received.try_recv().is_ok()), expected);
        }
        let _ = stop.send(());
        assert!(task.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn fragmented_overflow_invalid_utf8_and_disconnect_never_reach_consumer() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, mut received) = mpsc::channel(1);
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve(listener, Arc::from("https://example.invalid"), sender, stopped, true));
        for invalid_utf8 in [false, true] {
            let mut request = format!("ws://{address}/").into_client_request().unwrap();
            request
                .headers_mut()
                .insert("origin", HeaderValue::from_static("https://example.invalid"));
            let stream = TcpStream::connect(address).await.unwrap();
            let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
            if invalid_utf8 {
                // Masked final text frame containing invalid UTF-8.
                socket.get_mut().write_all(&[0x81, 0x81, 0, 0, 0, 0, 0xff]).await.unwrap();
            } else {
                // Each frame is below the limit, but their assembled payload exceeds it.
                for (opcode, size) in [(0x01, 4096usize), (0x00, 4096), (0x80, 1)] {
                    let mut frame = if size < 126 {
                        vec![opcode, 0x80 | size as u8, 0, 0, 0, 0]
                    } else {
                        vec![opcode, 0x80 | 126, (size >> 8) as u8, size as u8, 0, 0, 0, 0]
                    };
                    frame.resize(frame.len() + size, b'a');
                    if socket.get_mut().write_all(&frame).await.is_err() {
                        break;
                    }
                }
            }
            let _ = timeout(DEADLINE, socket.next()).await;
        }
        // A dropped connection carrying only a partial message cannot dispatch.
        let mut request = format!("ws://{address}/").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_static("https://example.invalid"));
        let stream = TcpStream::connect(address).await.unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
        socket.get_mut().write_all(&[0x01, 0x81, 0, 0, 0, 0, b'{']).await.unwrap();
        drop(socket);
        let _ = stop.send(());
        assert!(task.await.unwrap().is_ok());
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn rejects_invalid_shape_lengths_and_uri() {
        for raw in [
            r#"{"uri":"https://example.invalid/","username":"","password":[1]}"#,
            r#"{"uri":"https://u@example.invalid/","username":"x","password":[1]}"#,
            r#"{"uri":"https://example.invalid/","username":"x","password":[1],"password":[2]}"#,
        ] {
            assert!(!serde_json::from_str::<Login>(raw).is_ok_and(|login| login.valid()));
        }
        assert!(
            serde_json::from_str::<Login>(r#"{"uri":"https://example.invalid/","username":"名","password":[0,255]}"#)
                .is_ok_and(|login| login.valid())
        );
        let mut login = Login {
            uri: "https://example.invalid/".to_owned(),
            username: "x".repeat(MAX_USERNAME),
            password: vec![0; MAX_PASSWORD],
        };
        assert!(login.valid());
        login.password.push(0);
        assert!(!login.valid());
        login.password.pop();
        login.username.push('x');
        assert!(!login.valid());
    }

    #[test]
    fn logging_gate_requires_debug_and_trace_to_be_compiled_out() {
        assert!(safe_logging(log::LevelFilter::Off));
        assert!(safe_logging(log::LevelFilter::Info));
        assert!(!safe_logging(log::LevelFilter::Debug));
        assert!(!safe_logging(log::LevelFilter::Trace));
        assert_eq!(safe_logging(log::STATIC_MAX_LEVEL), log::STATIC_MAX_LEVEL <= log::LevelFilter::Info);
    }

    #[tokio::test]
    async fn full_queue_cancellation_and_origin_checks() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, mut received) = mpsc::channel(1);
        assert!(
            sender
                .try_send(Queued {
                    login: Login {
                        uri: "https://example.invalid/".into(),
                        username: "synthetic".into(),
                        password: vec![1],
                    },
                    connection: watch::channel(false).1,
                })
                .is_ok()
        );
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve(listener, Arc::from("https://example.invalid"), sender, stopped, true));

        for origins in [
            vec![],
            vec!["not an origin"],
            vec!["https://wrong.invalid"],
            vec!["https://example.invalid", "https://example.invalid"],
        ] {
            let mut request = format!("ws://{address}/").into_client_request().unwrap();
            for origin in origins {
                request.headers_mut().append("origin", HeaderValue::from_str(origin).unwrap());
            }
            let stream = TcpStream::connect(address).await.unwrap();
            assert!(tokio_tungstenite::client_async(request, stream).await.is_err());
        }

        let mut request = format!("ws://{address}/").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_static("https://example.invalid"));
        let stream = TcpStream::connect(address).await.unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
        socket
            .send(Message::Text(
                r#"{"uri":"https://example.invalid/","username":"synthetic","password":[1]}"#.into(),
            ))
            .await
            .unwrap();
        drop(socket);
        let _ = stop.send(());
        assert!(timeout(DEADLINE, task).await.unwrap().unwrap().is_ok());
        assert!(received.try_recv().is_ok());
        assert!(received.try_recv().is_err());
    }
}
