//! Strict, bounded broker messages. Never format request contents.

pub(super) fn redeem(frame: &[u8]) -> Option<&[u8]> {
    let (opcode, value) = frame.split_first()?;
    if *opcode != 1 || value.len() != 43 || !value.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-') {
        return None;
    }
    Some(value)
}

pub(super) fn heartbeat(frame: &[u8]) -> bool {
    frame == [2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_protocol_rejects_malformed_and_extra_bytes() {
        let mut frame = vec![1];
        frame.extend_from_slice(&[b'x'; 43]);
        assert!(redeem(&frame).is_some());
        frame.push(b'x');
        assert!(redeem(&frame).is_none());
        frame.pop();
        frame[5] = b'\n';
        assert!(redeem(&frame).is_none());
        assert!(redeem(&[]).is_none());
        assert!(heartbeat(&[2]));
        assert!(!heartbeat(&[2, 0]));
        assert!(!heartbeat(&[1]));
    }
}
