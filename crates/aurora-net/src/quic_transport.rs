//! Reusable QUIC transport for raw LLUDP packets.
//!
//! It owns no circuit or login handshake; the peer endpoint is supplied out of
//! band. All external trust decisions stay explicit: WebPKI roots, a pinned
//! ALPN, and an explicit Rustls ring provider for QUIC only.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use aurora_llsd::Llsd;
use tokio::sync::mpsc;

const ALPN: &[u8] = b"opensim-ll/1";
/// Match the Legacy Viewer stream's raw LLUDP packet limit.
pub const DEFAULT_MAX_FRAME_SIZE: usize = 65_535;
const OUTBOUND_CAPACITY: usize = 128;
const INBOUND_CAPACITY: usize = 128;
const MIN_LLUDP_PACKET: usize = 6;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdvertisedEndpoint {
    pub host: String,
    pub port: u16,
}

/// Read only a complete, syntactically safe host/port advertisement.
///
/// Strict by design: reject URLs, userinfo, slashes, whitespace/control chars,
/// and malformed ports. A proxy URL parser must not be used here.
pub fn advertised_endpoint(info: &Llsd, host_key: &str, port_key: &str) -> Option<AdvertisedEndpoint> {
    let raw_host = info[host_key].as_str();
    let host = validate_host(raw_host)?;
    let port = parse_port(&info[port_key])?;
    Some(AdvertisedEndpoint { host, port })
}

fn validate_host(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 253 || raw != raw.trim() {
        return None;
    }
    if raw
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '@' | '?' | '#' | '%'))
    {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.contains("://") {
        return None;
    }
    // Reject userinfo/URL-ish forms that slipped past the char check.
    if raw.contains(':') && raw.parse::<IpAddr>().is_err() {
        // Allow bracketless IPv6 literals only when they parse as IP; hostnames
        // with ':' are invalid here (ports are carried separately).
        return None;
    }
    let host_for_parse = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(raw);
    if host_for_parse.parse::<IpAddr>().is_ok() {
        return Some(host_for_parse.to_owned());
    }
    if !host_for_parse
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return None;
    }
    // Hostname labels must not be empty and must not start/end with '-'.
    for label in host_for_parse.split('.') {
        if label.is_empty() || label.starts_with('-') || label.ends_with('-') {
            return None;
        }
    }
    Some(host_for_parse.to_owned())
}

fn parse_port(value: &Llsd) -> Option<u16> {
    let port = match value {
        Llsd::Integer(value) => u16::try_from(*value).ok()?,
        Llsd::String(value) => {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            value.parse::<u16>().ok()?
        }
        _ => return None,
    };
    (port != 0).then_some(port)
}

#[derive(Clone, Copy, Debug, thiserror::Error, Eq, PartialEq)]
pub enum QuicTransportError {
    #[error("invalid transport configuration")]
    InvalidConfiguration,
    #[error("QUIC connection timed out")]
    Timeout,
    #[error("QUIC connection failed")]
    Connect,
    #[error("QUIC transport is closed")]
    Closed,
    #[error("frame exceeds configured limit")]
    FrameTooLarge,
    #[error("frame is shorter than the minimum LLUDP packet")]
    PacketTooSmall,
    #[error("QUIC transport operation failed")]
    Operation,
    #[error("QUIC stream ended in the middle of a packet frame")]
    TruncatedFrame,
    #[error("QUIC outbound queue is full")]
    Backpressure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportState {
    Connected,
    Closing,
    Closed,
}

#[derive(Debug)]
pub enum QuicEvent {
    StreamPacket(Vec<u8>),
    Closed(QuicTransportError),
}

/// Options are deliberately protocol-neutral beyond the fixed ALPN.
#[derive(Clone, Debug)]
pub struct QuicClientConfig {
    pub server_name: String,
    pub connect_timeout: Duration,
    pub max_frame_size: usize,
}

impl Default for QuicClientConfig {
    fn default() -> Self {
        Self {
            server_name: String::new(),
            connect_timeout: Duration::from_secs(10),
            max_frame_size: DEFAULT_MAX_FRAME_SIZE,
        }
    }
}

pub struct QuicClientTransport {
    _endpoint: quinn::Endpoint,
    sender: QuicSender,
    events: mpsc::Receiver<QuicEvent>,
}

#[derive(Clone)]
pub struct QuicSender {
    connection: quinn::Connection,
    outgoing: mpsc::Sender<Vec<u8>>,
    max_frame_size: usize,
    state: Arc<AtomicU8>,
}

impl QuicClientTransport {
    /// Connects to the explicitly supplied peer and opens one bidirectional stream.
    ///
    /// `peer` must be resolved by the caller according to Aurora network policy;
    /// this transport never performs DNS and never bypasses a configured proxy.
    pub async fn connect(peer: SocketAddr, config: QuicClientConfig) -> Result<Self, QuicTransportError> {
        if config.server_name.is_empty()
            || config.max_frame_size == 0
            || config.max_frame_size > DEFAULT_MAX_FRAME_SIZE
            || config.connect_timeout.is_zero()
        {
            return Err(QuicTransportError::InvalidConfiguration);
        }
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = client_tls_config(roots)?;
        let quic_tls = quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(|_| QuicTransportError::InvalidConfiguration)?;
        let client = quinn::ClientConfig::new(Arc::new(quic_tls));
        let local_addr: SocketAddr = if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }
            .parse()
            .map_err(|_| QuicTransportError::InvalidConfiguration)?;
        let mut endpoint = quinn::Endpoint::client(local_addr).map_err(|_| QuicTransportError::Operation)?;
        endpoint.set_default_client_config(client);
        let connecting = endpoint
            .connect(peer, &config.server_name)
            .map_err(|_| QuicTransportError::Connect)?;
        let connection = tokio::time::timeout(config.connect_timeout, connecting)
            .await
            .map_err(|_| QuicTransportError::Timeout)?
            .map_err(|_| QuicTransportError::Connect)?;
        let (send, recv) = tokio::time::timeout(config.connect_timeout, connection.open_bi())
            .await
            .map_err(|_| QuicTransportError::Timeout)?
            .map_err(|_| QuicTransportError::Operation)?;
        let (outgoing, mut outgoing_rx) = mpsc::channel::<Vec<u8>>(OUTBOUND_CAPACITY);
        let (event_tx, events) = mpsc::channel::<QuicEvent>(INBOUND_CAPACITY);
        let max_frame_size = config.max_frame_size;
        let state = Arc::new(AtomicU8::new(TransportState::Connected as u8));

        let writer_events = event_tx.clone();
        let writer_state = state.clone();
        tokio::spawn(async move {
            let mut send = send;
            while let Some(packet) = outgoing_rx.recv().await {
                if write_record(&mut send, &packet).await.is_err() {
                    writer_state.store(TransportState::Closed as u8, Ordering::Release);
                    let _ = writer_events.send(QuicEvent::Closed(QuicTransportError::Operation)).await;
                    return;
                }
            }
        });

        let stream_events = event_tx.clone();
        let stream_state = state.clone();
        tokio::spawn(async move {
            let mut recv = recv;
            let mut buffered = Vec::new();
            loop {
                match read_record(&mut recv, &mut buffered, max_frame_size).await {
                    Ok(Some(frame)) => {
                        if stream_events.send(QuicEvent::StreamPacket(frame)).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        stream_state.store(TransportState::Closed as u8, Ordering::Release);
                        let _ = stream_events.send(QuicEvent::Closed(QuicTransportError::Closed)).await;
                        break;
                    }
                    Err(error) => {
                        stream_state.store(TransportState::Closed as u8, Ordering::Release);
                        let _ = stream_events.send(QuicEvent::Closed(error)).await;
                        break;
                    }
                }
            }
        });

        let accept_connection = connection.clone();
        let accept_events = event_tx.clone();
        let accept_state = state.clone();
        tokio::spawn(async move {
            loop {
                match accept_connection.accept_bi().await {
                    Ok((_send, mut recv)) => {
                        let stream_events = accept_events.clone();
                        let stream_state = accept_state.clone();
                        tokio::spawn(async move {
                            let mut buffered = Vec::new();
                            loop {
                                match read_record(&mut recv, &mut buffered, max_frame_size).await {
                                    Ok(Some(frame)) => {
                                        if stream_events.send(QuicEvent::StreamPacket(frame)).await.is_err() {
                                            return;
                                        }
                                    }
                                    Ok(None) => return,
                                    Err(error) => {
                                        stream_state.store(TransportState::Closed as u8, Ordering::Release);
                                        let _ = stream_events.send(QuicEvent::Closed(error)).await;
                                        return;
                                    }
                                }
                            }
                        });
                    }
                    Err(_) => {
                        accept_state.store(TransportState::Closed as u8, Ordering::Release);
                        let _ = accept_events.send(QuicEvent::Closed(QuicTransportError::Closed)).await;
                        break;
                    }
                }
            }
        });

        let close_connection = connection.clone();
        let close_events = event_tx;
        let close_state = state.clone();
        tokio::spawn(async move {
            let _ = close_connection.closed().await;
            close_state.store(TransportState::Closed as u8, Ordering::Release);
            let _ = close_events.send(QuicEvent::Closed(QuicTransportError::Closed)).await;
        });

        Ok(Self {
            _endpoint: endpoint,
            sender: QuicSender {
                connection,
                outgoing,
                max_frame_size,
                state,
            },
            events,
        })
    }

    /// Queues one raw LLUDP packet on the framed bidirectional stream.
    pub fn send_frame(&self, packet: &[u8], _reliable: bool) -> Result<(), QuicTransportError> {
        self.sender.send_frame(packet, _reliable)
    }

    pub fn sender(&self) -> QuicSender {
        self.sender.clone()
    }

    pub fn state(&self) -> TransportState {
        self.sender.state()
    }

    pub fn close(&mut self) {
        self.sender.close();
    }

    pub fn try_recv(&mut self) -> Result<Option<QuicEvent>, QuicTransportError> {
        match self.events.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(mpsc::error::TryRecvError::Empty) => Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => Err(QuicTransportError::Closed),
        }
    }

    pub async fn recv(&mut self) -> Result<Option<QuicEvent>, QuicTransportError> {
        Ok(self.events.recv().await)
    }
}

fn client_tls_config(roots: rustls::RootCertStore) -> Result<rustls::ClientConfig, QuicTransportError> {
    // Explicit QUIC-only provider: do not install or rely on process-global state.
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| QuicTransportError::InvalidConfiguration)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    Ok(tls)
}

impl QuicSender {
    pub fn send_frame(&self, packet: &[u8], _reliable: bool) -> Result<(), QuicTransportError> {
        if self.state() != TransportState::Connected {
            return Err(QuicTransportError::Closed);
        }
        if packet.len() < MIN_LLUDP_PACKET {
            return Err(QuicTransportError::PacketTooSmall);
        }
        if packet.len() > self.max_frame_size {
            return Err(QuicTransportError::FrameTooLarge);
        }
        self.outgoing.try_send(packet.to_vec()).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => QuicTransportError::Backpressure,
            mpsc::error::TrySendError::Closed(_) => QuicTransportError::Closed,
        })
    }

    pub fn state(&self) -> TransportState {
        match self.state.load(Ordering::Acquire) {
            0 => TransportState::Connected,
            1 => TransportState::Closing,
            _ => TransportState::Closed,
        }
    }

    pub fn close(&mut self) {
        if self
            .state
            .compare_exchange(
                TransportState::Connected as u8,
                TransportState::Closing as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            self.connection.close(0u32.into(), b"closed");
            self.state.store(TransportState::Closed as u8, Ordering::Release);
        }
    }
}

impl Drop for QuicClientTransport {
    fn drop(&mut self) {
        self.close();
    }
}

async fn write_record(send: &mut quinn::SendStream, packet: &[u8]) -> Result<(), QuicTransportError> {
    let len = u32::try_from(packet.len()).map_err(|_| QuicTransportError::FrameTooLarge)?;
    send.write_all(&len.to_be_bytes())
        .await
        .map_err(|_| QuicTransportError::Operation)?;
    send.write_all(packet).await.map_err(|_| QuicTransportError::Operation)
}

async fn read_record(recv: &mut quinn::RecvStream, buffered: &mut Vec<u8>, max: usize) -> Result<Option<Vec<u8>>, QuicTransportError> {
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(record) = decode_buffered_record(buffered, max)? {
            if !record.is_empty() {
                return Ok(Some(record));
            }
            // Empty frame is a keepalive marker.
            continue;
        }
        let n = recv.read(&mut chunk).await.map_err(|_| QuicTransportError::Operation)?;
        let Some(n) = n else {
            return if buffered.is_empty() {
                Ok(None)
            } else {
                Err(QuicTransportError::TruncatedFrame)
            };
        };
        buffered.extend_from_slice(&chunk[..n]);
    }
}

fn decode_buffered_record(buffered: &mut Vec<u8>, max: usize) -> Result<Option<Vec<u8>>, QuicTransportError> {
    if buffered.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_be_bytes(buffered[..4].try_into().map_err(|_| QuicTransportError::Operation)?) as usize;
    if len == 0 {
        buffered.drain(..4);
        return Ok(Some(Vec::new()));
    }
    if len < MIN_LLUDP_PACKET {
        return Err(QuicTransportError::PacketTooSmall);
    }
    if len > max {
        return Err(QuicTransportError::FrameTooLarge);
    }
    if buffered.len() < 4 + len {
        return Ok(None);
    }
    let record = buffered[4..4 + len].to_vec();
    buffered.drain(..4 + len);
    Ok(Some(record))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint_info(host: Llsd, port: Llsd) -> Llsd {
        let mut info = aurora_llsd::Map::new();
        info.insert("host".into(), host);
        info.insert("port".into(), port);
        Llsd::Map(info)
    }

    #[test]
    fn tls_configuration_selects_ring_without_global_provider_inference() {
        let config = client_tls_config(rustls::RootCertStore::empty()).expect("build TLS config");
        assert_eq!(config.alpn_protocols, [ALPN.to_vec()]);
    }

    #[test]
    fn advertised_endpoint_requires_strict_host_and_port() {
        let info = endpoint_info("sim.example.org".into(), "4433".into());
        assert_eq!(
            advertised_endpoint(&info, "host", "port"),
            Some(AdvertisedEndpoint {
                host: "sim.example.org".into(),
                port: 4433,
            })
        );
        let info = endpoint_info("127.0.0.1".into(), 12000.into());
        assert_eq!(advertised_endpoint(&info, "host", "port").unwrap().port, 12000);
        for bad in [
            endpoint_info("sim.example.org".into(), 65_536.into()),
            endpoint_info("sim.example.org".into(), 0.into()),
            endpoint_info("sim.example.org".into(), "44x3".into()),
            endpoint_info("bad host".into(), "4433".into()),
            endpoint_info("user:pass@sim.example.org".into(), "4433".into()),
            endpoint_info("https://sim.example.org".into(), "4433".into()),
            endpoint_info("sim.example.org/path".into(), "4433".into()),
            endpoint_info("sim.example.org\\path".into(), "4433".into()),
            endpoint_info("sim.example.org?x=1".into(), "4433".into()),
            endpoint_info("sim.example.org#frag".into(), "4433".into()),
            endpoint_info(" sim.example.org ".into(), "4433".into()),
            endpoint_info("".into(), "4433".into()),
        ] {
            assert_eq!(advertised_endpoint(&bad, "host", "port"), None, "{bad:?}");
        }
    }

    #[test]
    fn decoder_handles_split_and_coalesced_records() {
        let mut buffer = vec![0, 0];
        assert_eq!(decode_buffered_record(&mut buffer, 32).expect("partial header"), None);
        let first = b"packet";
        let second = b"second";
        buffer.extend_from_slice(&[0, 6]);
        buffer.extend_from_slice(first);
        buffer.extend_from_slice(&[0, 0, 0, 6]);
        buffer.extend_from_slice(second);
        assert_eq!(decode_buffered_record(&mut buffer, 32).expect("first"), Some(first.to_vec()));
        assert_eq!(decode_buffered_record(&mut buffer, 32).expect("second"), Some(second.to_vec()));
        assert!(buffer.is_empty());
    }

    #[test]
    fn decoder_rejects_overlarge_record_before_payload_arrives() {
        let mut buffer = vec![0, 0, 1, 0];
        assert!(matches!(
            decode_buffered_record(&mut buffer, 128),
            Err(QuicTransportError::FrameTooLarge)
        ));
    }

    #[test]
    fn decoder_rejects_records_shorter_than_an_lludp_packet() {
        let mut buffer = vec![0, 0, 0, 5, b'a', b'b', b'c', b'd', b'e'];
        assert!(matches!(
            decode_buffered_record(&mut buffer, DEFAULT_MAX_FRAME_SIZE),
            Err(QuicTransportError::PacketTooSmall)
        ));
    }

    #[test]
    fn decoder_accepts_empty_keepalive_frames() {
        let mut buffer = vec![0, 0, 0, 0];
        assert_eq!(decode_buffered_record(&mut buffer, 32).expect("keepalive"), Some(Vec::new()));
        assert!(buffer.is_empty());
    }
}
