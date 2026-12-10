//! Disabled credential framing primitive, not an admission or egress path.
//!
//! The receiver is owned by one admitted connection and borrows its real bound
//! session; wire bytes never choose that binding. Its fresh broker-generated
//! challenge must be delivered over that same admitted connection, never taken
//! from a browser assertion. A future caller must drop it
//! on disconnect, revocation, timeout or cancellation and must not log frames.
//! The caller must enforce `deadline` with an independent timer and drop the
//! receiver even when no further frame arrives. Frame checks alone cannot do so.
//! The current broker's 16-frame session budget is too small for a maximum
//! message; integration must introduce a separate bounded credential budget.
//! Browser confirmation is an untrusted assertion, not consent authority.
//! The challenge is not account authentication or proof of a user's action;
//! its secure issuance and delivery on the admitted session are not implemented.
//! This wipes application-owned allocations only: socket, allocator, compiler,
//! tungstenite fragmentation and deserialization may retain other copies.

use super::{broker_frame, login_attempt::BoundSession};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const LIMIT: usize = 8192;
const BEGIN: u8 = 6;
const CHUNK: u8 = 7;
const END: u8 = 8;
const HEADER: usize = 3;
const PAYLOAD: usize = broker_frame::MAX_FRAME - HEADER;
const MAX_FRAMES: usize = 2 + LIMIT.div_ceil(PAYLOAD);
const ATTEMPT_LIFETIME: Duration = Duration::from_secs(20);

/// One message, allocated at its maximum size so growth cannot abandon copies.
struct Secret {
    bytes: Zeroizing<Vec<u8>>,
    len: usize,
}

impl Secret {
    fn new() -> Self {
        Self {
            bytes: Zeroizing::new(vec![0; LIMIT]),
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// The returned frames and input are separately owned and must both be wiped.
/// The caller must stop immediately on transport failure and drop all frames.
fn encode(challenge: &[u8; 16], input: &[u8]) -> Option<Vec<Zeroizing<Vec<u8>>>> {
    if input.is_empty() || input.len() > LIMIT {
        return None;
    }
    let mut frames = Vec::with_capacity(2 + input.len().div_ceil(PAYLOAD));
    let mut begin = Zeroizing::new(vec![BEGIN]);
    begin.extend_from_slice(challenge);
    begin.extend_from_slice(&(input.len() as u16).to_be_bytes());
    frames.push(begin);
    for (index, chunk) in input.chunks(PAYLOAD).enumerate() {
        let mut frame = Zeroizing::new(Vec::with_capacity(HEADER + chunk.len()));
        frame.push(CHUNK);
        frame.extend_from_slice(&((index * PAYLOAD) as u16).to_be_bytes());
        frame.extend_from_slice(chunk);
        frames.push(frame);
    }
    frames.push(Zeroizing::new(vec![END]));
    Some(frames)
}

// Generic core allows purely offline tests. Production construction below
// accepts only an actual broker-bound session, not a browser-supplied identity.
struct Receiver<'a, S> {
    session: &'a S,
    secret: Option<Secret>,
    expected: usize,
    finished: bool,
    challenge: [u8; 16],
    deadline: Instant,
    frames: usize,
}

impl<'a, S> Receiver<'a, S> {
    fn new(session: &'a S) -> Self {
        Self {
            session,
            secret: None,
            expected: 0,
            finished: false,
            challenge: *uuid::Uuid::new_v4().as_bytes(),
            deadline: Instant::now() + ATTEMPT_LIFETIME,
            frames: 0,
        }
    }

    fn accept(&mut self, session: &S, frame: &[u8]) -> Result<Option<Secret>, ()> {
        if self.finished
            || Instant::now() >= self.deadline
            || self.frames >= MAX_FRAMES
            || !std::ptr::eq(self.session, session)
            || !broker_frame::allowed(frame.len())
        {
            return self.reject();
        }
        self.frames += 1;
        match frame {
            [BEGIN, nonce @ .., hi, lo] if self.secret.is_none() && nonce == self.challenge => {
                let expected = usize::from(u16::from_be_bytes([*hi, *lo]));
                if expected == 0 || expected > LIMIT {
                    return self.reject();
                }
                self.expected = expected;
                self.secret = Some(Secret::new());
                Ok(None)
            }
            [CHUNK, hi, lo, payload @ ..] if !payload.is_empty() => {
                let offset = usize::from(u16::from_be_bytes([*hi, *lo]));
                let Some(secret) = self.secret.as_mut() else {
                    return self.reject();
                };
                if offset != secret.len || payload.len() != PAYLOAD.min(self.expected - secret.len) {
                    return self.reject();
                }
                secret.bytes[offset..offset + payload.len()].copy_from_slice(payload);
                secret.len += payload.len();
                Ok(None)
            }
            [END] if self.secret.as_ref().is_some_and(|s| s.len == self.expected) => {
                self.finished = true;
                Ok(self.secret.take())
            }
            _ => self.reject(),
        }
    }

    fn reject(&mut self) -> Result<Option<Secret>, ()> {
        self.secret = None;
        self.finished = true;
        Err(())
    }
}

/// Local to the owning broker connection; no serialized identity is accepted.
struct BoundReceiver<'a>(Receiver<'a, BoundSession>);

impl<'a> BoundReceiver<'a> {
    fn new(session: &'a BoundSession) -> Self {
        Self(Receiver::new(session))
    }

    fn challenge(&self) -> &[u8; 16] {
        &self.0.challenge
    }

    fn deadline(&self) -> Instant {
        self.0.deadline
    }

    fn accept(&mut self, session: &BoundSession, frame: &[u8]) -> Result<Option<Secret>, ()> {
        if session.is_closed() {
            return self.0.reject();
        }
        self.0.accept(session, frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_round_trip_is_single_use() {
        for size in [1, PAYLOAD, PAYLOAD + 1, LIMIT] {
            let input = Zeroizing::new(vec![b'x'; size]);
            let session = 1u8;
            let mut receiver = Receiver::new(&session);
            let frames = encode(&receiver.challenge, &input).unwrap();
            let mut result = None;
            for frame in &frames {
                assert!(broker_frame::allowed(frame.len()));
                result = receiver.accept(&session, frame).unwrap();
            }
            assert_eq!(result.unwrap().as_bytes(), input.as_slice());
            assert!(receiver.accept(&session, &frames[0]).is_err());
        }
        assert!(encode(&[0; 16], &[]).is_none());
        assert!(encode(&[0; 16], &vec![0; LIMIT + 1]).is_none());
    }

    #[test]
    fn malformed_replay_and_cross_session_are_terminal() {
        let a = 1u8;
        let b = 1u8;
        let mut receiver = Receiver::new(&a);
        let frames = encode(&receiver.challenge, &[b'x'; PAYLOAD + 1]).unwrap();
        for bad in [&[BEGIN, 0, 0][..], &[CHUNK, 0, 0, 1], &[END], &[9], &[0; 257]] {
            let mut receiver = Receiver::new(&a);
            assert!(receiver.accept(&a, bad).is_err());
            assert!(receiver.accept(&a, &frames[0]).is_err());
        }
        receiver.accept(&a, &frames[0]).unwrap();
        receiver.accept(&a, &frames[1]).unwrap();
        assert!(receiver.accept(&a, &frames[1]).is_err());
        let mut receiver = Receiver::new(&a);
        let frames = encode(&receiver.challenge, &[b'x'; PAYLOAD + 1]).unwrap();
        receiver.accept(&a, &frames[0]).unwrap();
        assert!(receiver.accept(&b, &frames[1]).is_err());
        assert!(receiver.accept(&a, &frames[1]).is_err());
        let mut other_connection = Receiver::new(&b);
        assert!(other_connection.accept(&b, &frames[0]).is_err());
    }

    #[test]
    fn cancellation_drops_partial_message_and_fresh_receiver_starts_empty() {
        let session = 1u8;
        let mut receiver = Receiver::new(&session);
        let frames = encode(&receiver.challenge, &[b'x'; 300]).unwrap();
        receiver.accept(&session, &frames[0]).unwrap();
        receiver.accept(&session, &frames[1]).unwrap();
        drop(receiver);
        let mut replacement = Receiver::new(&session);
        assert!(replacement.accept(&session, &frames[2]).is_err());
    }

    #[test]
    fn incomplete_overflow_and_out_of_order_messages_fail_closed() {
        let session = 1u8;
        let mut receiver = Receiver::new(&session);
        let frames = encode(&receiver.challenge, &[b'x'; 300]).unwrap();
        receiver.accept(&session, &frames[0]).unwrap();
        assert!(receiver.accept(&session, &[END]).is_err());
        let mut receiver = Receiver::new(&session);
        let frames = encode(&receiver.challenge, &[b'x'; 300]).unwrap();
        receiver.accept(&session, &frames[0]).unwrap();
        assert!(receiver.accept(&session, &frames[2]).is_err());
        let mut receiver = Receiver::new(&session);
        let frames = encode(&receiver.challenge, &[1]).unwrap();
        receiver.accept(&session, &frames[0]).unwrap();
        assert!(receiver.accept(&session, &[CHUNK, 0, 0, 1, 2]).is_err());
        let mut receiver = Receiver::new(&session);
        assert!(receiver.accept(&session, &[BEGIN, 0x20, 1]).is_err());
    }

    #[test]
    fn noncanonical_chunks_and_frame_budget_are_terminal() {
        let session = 1u8;
        let mut receiver = Receiver::new(&session);
        let frames = encode(&receiver.challenge, &[b'x'; 300]).unwrap();
        receiver.accept(&session, &frames[0]).unwrap();
        assert!(receiver.accept(&session, &[CHUNK, 0, 0, b'x']).is_err());
        assert!(receiver.secret.is_none());
        assert!(receiver.accept(&session, &frames[1]).is_err());

        let mut receiver = Receiver::new(&session);
        let frames = encode(&receiver.challenge, &[b'x'; LIMIT]).unwrap();
        assert_eq!(frames.len(), MAX_FRAMES);
        receiver.frames = MAX_FRAMES;
        assert!(receiver.accept(&session, &frames[0]).is_err());
    }

    #[test]
    fn absolute_deadline_discards_a_partial_message_without_extending() {
        let session = 1u8;
        let mut receiver = Receiver::new(&session);
        let frames = encode(&receiver.challenge, &[b'x'; 300]).unwrap();
        let deadline = receiver.deadline;
        receiver.accept(&session, &frames[0]).unwrap();
        receiver.accept(&session, &frames[1]).unwrap();
        assert_eq!(receiver.deadline, deadline);
        receiver.deadline = Instant::now();
        assert!(receiver.accept(&session, &frames[2]).is_err());
        assert!(receiver.secret.is_none());
        assert!(receiver.accept(&session, &frames[2]).is_err());
    }
}
