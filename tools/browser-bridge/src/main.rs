//! Disabled bridge process: no listener, credentials, DNS, or outbound dispatch.

fn ceilings_safe() -> bool {
    log::STATIC_MAX_LEVEL <= log::LevelFilter::Info && tracing::level_filters::STATIC_MAX_LEVEL <= tracing::level_filters::LevelFilter::INFO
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
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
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
    impl tracing::Subscriber for TraceCapture {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, _: &tracing::Event<'_>) {
            EVENTS.fetch_add(1, Ordering::SeqCst);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[test]
    fn static_ceilings_and_in_memory_websocket_do_not_emit_synthetic_payload() {
        assert!(super::ceilings_safe());
        log::set_logger(&CAPTURE).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
        const MARKER: &str = "synthetic-private-payload-63855";
        log::debug!("{MARKER}");
        log::trace!("{MARKER}");
        log::info!("capture-positive-control");

        tracing::subscriber::with_default(TraceCapture, || {
            tracing::info!("positive control");
            tracing::debug!("{MARKER}");
            tracing::trace!("{MARKER}");
        });
        assert_eq!(EVENTS.load(Ordering::SeqCst), 1);

        // A server-side text frame, handled entirely in memory. Tungstenite
        // logs frames on its ordinary read path at trace/debug levels.
        let mut frame = vec![0x81, MARKER.len() as u8];
        frame.extend_from_slice(MARKER.as_bytes());
        let stream = std::io::Cursor::new(frame);
        let mut socket = tungstenite::protocol::WebSocket::from_raw_socket(stream, tungstenite::protocol::Role::Client, None);
        assert_eq!(socket.read().unwrap().into_text().unwrap(), MARKER);
        let captured = CAPTURE.0.lock().unwrap();
        assert!(captured.iter().any(|line| line.contains("capture-positive-control")));
        assert!(!captured.iter().any(|line| line.contains(MARKER)));
    }
}
