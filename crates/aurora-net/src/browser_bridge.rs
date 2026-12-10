//! Offline building blocks only; this module does not authenticate or relay.
//!
//! A browser message carries exactly one unchanged LLUDP packet. QUIC's
//! existing stream framing is a four-byte big-endian length and packet.
//! Never expose these helpers as a service without the authorization and
//! session controls described in the architecture.

use std::net::SocketAddr;

use crate::quic_transport::DEFAULT_MAX_FRAME_SIZE;

/// Disconnected, opt-in packet validation; this module owns no transport.
#[cfg(any(test, feature = "browser-lludp-validation"))]
pub mod lludp_validation;

#[cfg(target_os = "linux")]
pub mod broker_transport;

#[cfg(target_os = "linux")]
pub mod broker_client;

#[cfg(target_os = "linux")]
pub mod broker_session;

#[cfg(target_os = "linux")]
pub mod broker_listener;

#[cfg(any(target_os = "linux", test))]
pub mod broker_config;

#[cfg(any(target_os = "linux", test))]
pub mod broker_database;

// This direct-child-only prototype is unavailable in non-test builds. A
// process group alone cannot contain descendants that create a new session.
#[cfg(all(target_os = "linux", test))]
mod broker_worker;

#[cfg(any(target_os = "linux", test))]
mod broker_protocol;

#[cfg(any(target_os = "linux", test))]
mod broker_frame;

// Compiled into the broker, but no control message enables it yet.
#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
mod credential_frame;

// The prototype resolves and connects directly: keep it out of production
// until proxy routing and public-address pinning can both be guaranteed.
#[allow(dead_code)]
#[cfg(test)]
#[path = "browser_bridge/outbound_policy_tests.rs"]
mod outbound_policy;

// Private seam only: no broker command or public entry point enables egress.
#[cfg(all(feature = "experimental-bound-outbound", any(target_os = "linux", test)))]
#[allow(dead_code)]
mod bound_outbound;

// Disconnected prototype: fake sessions must not become production authority.
#[cfg(test)]
mod login_grant;

// The broker uses the bound handle for liveness, never for network authority.
#[cfg(any(target_os = "linux", test))]
#[allow(dead_code)]
mod login_attempt;

#[cfg(test)]
mod login_serialization_test;

// Private and disconnected: nothing starts this ingress in a production build.
#[cfg(test)]
#[allow(dead_code)]
mod login_ingress;

// Offline policy only; no browser endpoint is enabled.
#[cfg(any(test, all(target_os = "linux", feature = "private-browser-ingress")))]
mod loopback_policy;

// Control only: no login data, consent authority, or egress.
#[cfg(all(target_os = "linux", feature = "private-browser-ingress"))]
mod private_websocket;

#[cfg(all(target_os = "linux", feature = "private-browser-ingress"))]
pub mod private_unix_ingress;

// Synthetic authority and endpoint, unavailable in production builds.
#[cfg(test)]
mod endpoint_fixture;

// Real sockets, but only synthetic IPv4 loopback fixtures, never a service.
#[cfg(test)]
mod udp_relay_fixture;

// Explicitly offline-only until a separately authenticated UI consent boundary
// and deployment policy exist. This listener never grants network authority.
#[cfg(all(test, target_os = "linux"))]
mod broker_websocket_fixture;

const MIN_PACKET: usize = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PacketError {
    TooShort,
    TooLarge,
    Incomplete,
    TrailingBytes,
}

/// Validate without interpreting or modifying LLUDP headers or payloads.
pub fn packet(bytes: &[u8]) -> Result<&[u8], PacketError> {
    if bytes.len() < MIN_PACKET {
        return Err(PacketError::TooShort);
    }
    if bytes.len() > DEFAULT_MAX_FRAME_SIZE {
        return Err(PacketError::TooLarge);
    }
    Ok(bytes)
}

/// Encode one packet using the desktop QUIC stream's existing framing.
pub fn quic_record(bytes: &[u8]) -> Result<Vec<u8>, PacketError> {
    let bytes = packet(bytes)?;
    let mut record = Vec::with_capacity(4 + bytes.len());
    record.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    record.extend_from_slice(bytes);
    Ok(record)
}

/// Decode exactly one complete record; reject trailing or truncated data.
pub fn decode_quic_record(record: &[u8]) -> Result<&[u8], PacketError> {
    let header = record.get(..4).ok_or(PacketError::Incomplete)?;
    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if length < MIN_PACKET {
        return Err(PacketError::TooShort);
    }
    if length > DEFAULT_MAX_FRAME_SIZE {
        return Err(PacketError::TooLarge);
    }
    match record.len().cmp(&(4 + length)) {
        std::cmp::Ordering::Less => Err(PacketError::Incomplete),
        std::cmp::Ordering::Greater => Err(PacketError::TrailingBytes),
        std::cmp::Ordering::Equal => Ok(&record[4..]),
    }
}

/// An exact operator-supplied IP and port allowlist, not DNS authorization.
/// A future service must additionally authorize each destination per session.
pub struct DestinationAllowlist {
    peers: Vec<SocketAddr>,
}

impl DestinationAllowlist {
    pub fn new(peers: Vec<SocketAddr>) -> Self {
        Self { peers }
    }

    pub fn permits(&self, peer: SocketAddr) -> bool {
        peer.port() != 0 && self.peers.contains(&peer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_preserves_packet_and_matches_desktop_wire() {
        let payload = [0x40, 0, 0, 0, 1, 0, 0xff];
        let record = quic_record(&payload).expect("valid packet");
        assert_eq!(record, [0, 0, 0, 7, 0x40, 0, 0, 0, 1, 0, 0xff]);
        assert_eq!(decode_quic_record(&record), Ok(payload.as_slice()));
    }

    #[test]
    fn bounds_and_incomplete_records_are_rejected() {
        assert_eq!(packet(&[0; 5]), Err(PacketError::TooShort));
        assert_eq!(packet(&vec![0; DEFAULT_MAX_FRAME_SIZE + 1]), Err(PacketError::TooLarge));
        assert_eq!(decode_quic_record(&[0, 0, 0]), Err(PacketError::Incomplete));
        assert_eq!(decode_quic_record(&[0, 0, 0, 6, 0]), Err(PacketError::Incomplete));
        assert_eq!(decode_quic_record(&[0, 0, 0, 5]), Err(PacketError::TooShort));
        assert_eq!(decode_quic_record(&[0, 1, 0, 0]), Err(PacketError::TooLarge));
        assert_eq!(
            decode_quic_record(&[0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]),
            Err(PacketError::TrailingBytes)
        );
        let max = vec![0; DEFAULT_MAX_FRAME_SIZE];
        assert_eq!(decode_quic_record(&quic_record(&max).expect("maximum packet")), Ok(max.as_slice()));
    }

    #[test]
    fn destinations_are_deny_by_default_and_exact() {
        let peer: SocketAddr = "192.0.2.1:9000".parse().expect("fixture");
        let other_port: SocketAddr = "192.0.2.1:9001".parse().expect("fixture");
        let other_ip: SocketAddr = "192.0.2.2:9000".parse().expect("fixture");
        let zero: SocketAddr = "192.0.2.1:0".parse().expect("fixture");
        assert!(!DestinationAllowlist::new(vec![]).permits(peer));
        let list = DestinationAllowlist::new(vec![peer, zero]);
        assert!(list.permits(peer));
        assert!(!list.permits(other_port));
        assert!(!list.permits(other_ip));
        assert!(!list.permits(zero));
    }
}

pub mod fixture_connector;
