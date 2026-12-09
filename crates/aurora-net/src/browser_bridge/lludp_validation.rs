//! Bounded bridge-record validation using the native LLUDP parser.
//!
//! This is not a relay, authenticator, session binding, or authorization
//! decision. An untrusted sender can forge LLUDP headers and acknowledgements.
//! A future caller must authenticate and bind its transport separately, and
//! must not hand packets to a circuit merely because this parser accepted them.
//! No socket, destination, credentials, or persistent queue is owned here.
//! The native reader zero-fills entirely absent trailing fields, so even typed
//! decoding alone is not proof that the sender supplied a complete body.

use aurora_msg::{IncomingPacket, parse_packet};

use super::{PacketError, decode_quic_record, packet, quic_record};

/// Framing errors and LLUDP parse errors intentionally expose no packet data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationError {
    Framing(PacketError),
    InvalidLludp,
}

/// Parse a complete datagram. This validates LLUDP framing, not message bodies
/// or the origin of its sequence number and appended acknowledgements.
pub fn parse_datagram(bytes: &[u8]) -> Result<IncomingPacket, ValidationError> {
    let bytes = packet(bytes).map_err(ValidationError::Framing)?;
    parse_packet(bytes).map_err(|_| ValidationError::InvalidLludp)
}

/// Decode exactly one bounded desktop-compatible QUIC record and parse it.
pub fn parse_record(record: &[u8]) -> Result<IncomingPacket, ValidationError> {
    let bytes = decode_quic_record(record).map_err(ValidationError::Framing)?;
    parse_datagram(bytes)
}

/// Frame an already-encoded LLUDP datagram without changing its wire bytes.
pub fn frame_datagram(bytes: &[u8]) -> Result<Vec<u8>, ValidationError> {
    parse_datagram(bytes)?;
    quic_record(bytes).map_err(ValidationError::Framing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurora_msg::{Msg, msgs::UseCircuitCode, packet::build_packet};

    #[test]
    fn lludp_bridge_record_preserves_native_packet_and_appended_acks() {
        let message = UseCircuitCode::default();
        let mut wire = Vec::new();
        build_packet(&message, 42, true, false, &[4, 9], &mut wire);
        let record = frame_datagram(&wire).expect("native packet");
        assert_eq!(&record[4..], wire);
        let parsed = parse_record(&record).expect("framed packet");
        assert_eq!(parsed.id, UseCircuitCode::ID);
        assert_eq!(parsed.sequence, 42);
        assert!(parsed.reliable());
        assert_eq!(parsed.acks, [4, 9]);
        assert_eq!(parsed.decode::<UseCircuitCode>().expect("body"), message);
    }

    #[test]
    fn lludp_bridge_rejects_bad_headers_acks_and_records() {
        assert_eq!(
            parse_datagram(&[0; 5]).unwrap_err(),
            ValidationError::Framing(PacketError::TooShort)
        );
        assert_eq!(parse_datagram(&[0; 6]).unwrap_err(), ValidationError::InvalidLludp);
        assert_eq!(
            parse_datagram(&[0x10, 0, 0, 0, 1, 0, 255]).unwrap_err(),
            ValidationError::InvalidLludp
        );
        assert_eq!(
            parse_datagram(&[0, 0, 0, 0, 1, 0, 0xff]).unwrap_err(),
            ValidationError::InvalidLludp
        );
        assert_eq!(
            parse_record(&[0, 0, 0, 7, 0]).unwrap_err(),
            ValidationError::Framing(PacketError::Incomplete)
        );
        assert_eq!(
            parse_record(&[0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]).unwrap_err(),
            ValidationError::Framing(PacketError::TrailingBytes)
        );
        assert_eq!(
            parse_record(&[0, 1, 0, 0]).unwrap_err(),
            ValidationError::Framing(PacketError::TooLarge)
        );
    }

    #[test]
    fn lludp_bridge_bounds_zero_expansion() {
        let mut wire = vec![0x80, 0, 0, 0, 1, 0, 0];
        wire.extend_from_slice(&[0; 258]);
        assert_eq!(parse_datagram(&wire).unwrap_err(), ValidationError::InvalidLludp);
    }

    #[test]
    fn lludp_bridge_framing_is_not_body_validation() {
        let mut wire = vec![0, 0, 0, 0, 1, 0];
        UseCircuitCode::ID.encode(&mut wire);
        let parsed = parse_datagram(&wire).expect("message number alone is framed");
        assert!(parsed.body.is_empty());
        // The native reader zero-fills entirely absent trailing fields.
        assert!(parsed.decode::<UseCircuitCode>().is_ok());
        wire.push(1);
        assert!(
            parse_datagram(&wire)
                .expect("partial body is framed")
                .decode::<UseCircuitCode>()
                .is_err()
        );
        assert!(frame_datagram(&wire).is_ok());
    }

    #[test]
    fn lludp_bridge_checks_both_datagram_size_boundaries() {
        let mut wire = vec![1; super::super::DEFAULT_MAX_FRAME_SIZE];
        wire[0] = 0;
        wire[5] = 0;
        assert!(parse_datagram(&wire).is_ok());
        wire.push(1);
        assert_eq!(parse_datagram(&wire).unwrap_err(), ValidationError::Framing(PacketError::TooLarge));
        assert_eq!(frame_datagram(&wire).unwrap_err(), ValidationError::Framing(PacketError::TooLarge));
    }
}
