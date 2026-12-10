//! Disabled bridge process: no listener, credentials, DNS, or outbound dispatch.

fn ceilings_safe() -> bool {
    log::STATIC_MAX_LEVEL <= log::LevelFilter::Info && tracing::level_filters::STATIC_MAX_LEVEL <= tracing::level_filters::LevelFilter::INFO
}

// This compile-time integration is intentionally unreachable from main.
// SO_PEERCRED does not establish process identity: deployment must guarantee
// dedicated UIDs, protected ancestors, and exclusive descriptor ownership.
#[cfg(all(target_os = "linux", feature = "private-unix-integration"))]
#[allow(dead_code)]
fn prepare_private_ingress(
    directory: &std::path::Path,
    origin: &str,
    broker: std::path::PathBuf,
    broker_uid: u32,
    proxy_uid: u32,
) -> std::io::Result<aurora_net::browser_bridge::private_unix_ingress::Endpoint> {
    if !ceilings_safe() {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "unsafe logging ceiling"));
    }
    aurora_net::browser_bridge::private_unix_ingress::Endpoint::bind(directory, origin, broker, broker_uid, proxy_uid)
}

fn websocket_self_check() -> bool {
    let frame = [0x81, 2, b'o', b'k'];
    let stream = std::io::Cursor::new(frame);
    let mut socket = tungstenite::protocol::WebSocket::from_raw_socket(stream, tungstenite::protocol::Role::Client, None);
    socket.read().and_then(|message| message.into_text()).is_ok_and(|text| text == "ok")
}

fn main() {
    // Neither this check nor a separate process authorizes routing or ingress.
    // The pinned outbound transport retains its independent unconditional deny.
    if !ceilings_safe() {
        eprintln!("Browser bridge disabled: unsafe dependency logging ceiling");
    } else if aurora_net::browser_bridge::packet(&[]).is_ok() {
        eprintln!("Browser bridge disabled: packet validator self-check failed");
    } else if !websocket_self_check() {
        eprintln!("Browser bridge disabled: WebSocket self-check failed");
    } else {
        eprintln!("Browser bridge disabled: service authorization is not implemented");
    }
    std::process::exit(78);
}

#[cfg(test)]
mod tests {
    use futures_util::{SinkExt, StreamExt};
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        client::IntoClientRequest,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    struct Capture(Mutex<Vec<String>>);
    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }
    static CAPTURE: Capture = Capture(Mutex::new(Vec::new()));

    struct TraceCapture;
    static EVENTS: AtomicUsize = AtomicUsize::new(0);
    static TRACE_VALUES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    #[cfg(all(target_os = "linux", feature = "private-unix-integration"))]
    #[tokio::test]
    async fn private_integration_binds_and_cleans_up_real_socket() {
        use std::os::unix::fs::PermissionsExt;
        let uid = tokio::net::UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0, "run this test as non-root");
        let directory = std::env::temp_dir().join(format!("bridge-integration-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let directory = directory.canonicalize().unwrap();
        let endpoint =
            super::prepare_private_ingress(&directory, "https://viewer.example", directory.join("broker.sock"), uid + 1, uid).unwrap();
        let handle = endpoint.start();
        let stream = tokio::net::UnixStream::connect(directory.join("ingress.sock")).await.unwrap();
        drop(stream);
        handle.shutdown().await.unwrap();
        assert!(!directory.join("ingress.sock").exists());
        std::fs::remove_dir(directory).unwrap();
    }
    struct Fields;
    impl tracing::field::Visit for Fields {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            TRACE_VALUES.lock().unwrap().push(format!("{}={value:?}", field.name()));
        }
    }
    impl tracing::Subscriber for TraceCapture {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            span.record(&mut Fields);
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, fields: &tracing::span::Record<'_>) {
            fields.record(&mut Fields);
        }
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            EVENTS.fetch_add(1, Ordering::SeqCst);
            event.record(&mut Fields);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[tokio::test(flavor = "current_thread")]
    // The handshake callback's error type is fixed by tungstenite.
    #[allow(clippy::result_large_err)]
    async fn synthetic_http_and_websocket_values_do_not_reach_either_sink() {
        assert!(super::ceilings_safe());
        log::set_logger(&CAPTURE).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
        tracing::subscriber::set_global_default(TraceCapture).unwrap();
        const MARKER: &str = "synthetic-private-payload-63855";
        log::debug!("{MARKER}");
        log::trace!("{MARKER}");
        log::info!("capture-positive-control");

        tracing::info!("positive control");
        tracing::debug!("{MARKER}");
        tracing::trace!("{MARKER}");
        assert_eq!(EVENTS.load(Ordering::SeqCst), 1);

        // A server-side text frame, handled entirely in memory. Tungstenite
        // logs frames on its ordinary read path at trace/debug levels.
        let mut frame = vec![0x81, MARKER.len() as u8];
        frame.extend_from_slice(MARKER.as_bytes());
        let stream = std::io::Cursor::new(frame);
        let mut socket = tungstenite::protocol::WebSocket::from_raw_socket(stream, tungstenite::protocol::Role::Client, None);
        assert_eq!(socket.read().unwrap().into_text().unwrap(), MARKER);

        // The only TCP peer is a test-owned IPv4 loopback listener. A truncated
        // response exercises reqwest's request and body-error paths, without DNS.
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, peer) = listener.accept().await.unwrap();
            assert!(peer.ip().is_loopback());
            let mut request = [0; 4096];
            let mut used = 0;
            while request[..used]
                .windows(MARKER.len())
                .filter(|part| *part == MARKER.as_bytes())
                .count()
                < 2
            {
                let count = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut request[used..]))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(count > 0);
                used += count;
                assert!(used < request.len());
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            stream.write_all(MARKER.as_bytes()).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client.post(format!("http://{address}/{MARKER}")).body(MARKER).send().await.unwrap();
        let error = response.bytes().await.unwrap_err();
        log::debug!(target: "reqwest", "{MARKER}: {error:?}");
        tracing::trace!(error = ?error, "{MARKER}");
        server.await.unwrap();

        // Use the same async tungstenite version and handshake API as private
        // ingress, but an in-memory duplex stream instead of an endpoint.
        let (client_stream, server_stream) = tokio::io::duplex(8192);
        let mut request = format!("ws://fixture.invalid/{MARKER}").into_client_request().unwrap();
        request.headers_mut().insert("x-synthetic", MARKER.parse().unwrap());
        let server = async {
            let mut ws = tokio_tungstenite::accept_hdr_async_with_config(
                server_stream,
                |_: &tokio_tungstenite::tungstenite::handshake::server::Request, response| Ok(response),
                None,
            )
            .await
            .unwrap();
            assert_eq!(ws.next().await.unwrap().unwrap().into_text().unwrap(), MARKER);
            assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
            ws.flush().await.unwrap();
        };
        let client = async {
            let (mut ws, _) = tokio_tungstenite::client_async(request, client_stream).await.unwrap();
            ws.send(Message::Text(MARKER.into())).await.unwrap();
            ws.send(Message::Close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: MARKER.into(),
            })))
            .await
            .unwrap();
            let _ = ws.next().await;
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(server, client) })
            .await
            .unwrap();
        let captured = CAPTURE.0.lock().unwrap();
        assert!(captured.iter().any(|line| line.contains("capture-positive-control")));
        assert!(!captured.iter().any(|line| line.contains(MARKER)));
        assert!(!TRACE_VALUES.lock().unwrap().iter().any(|line| line.contains(MARKER)));
    }
}
