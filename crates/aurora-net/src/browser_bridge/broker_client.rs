//! Private, connection-scoped client for the broker control protocol.
//!
//! Confirmation is only an assertion by this process, not authenticated user
//! consent. This client grants no network or grid authority. The configured
//! non-root broker UID must be dedicated: peer credentials identify the socket
//! peer at connection time, not an executable or a later descriptor recipient.

use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};
use tokio::{net::UnixStream, time::timeout};

use super::broker_transport::{Peer, ReaderTask, Writer};

const DEADLINE: Duration = Duration::from_secs(2);
const HEARTBEAT: Duration = Duration::from_millis(500);

/// Sole owner of the connection and its one attempt. Dropping this value, or
/// cancelling any consuming operation, closes the connection and its authority.
pub struct Client {
    writer: Writer,
    frames: tokio::sync::mpsc::Receiver<io::Result<zeroize::Zeroizing<Vec<u8>>>>,
    _reader: ReaderTask,
    attempt: Option<Attempt>,
    sent: usize,
    started: Instant,
}

/// Observation only: this is not an egress lease and does not stop or roll
/// back any independent work. The sender closing is also treated as loss.
pub struct LossSignal(tokio::sync::watch::Receiver<bool>);

impl LossSignal {
    /// Wait for present or future loss, including a closed notification source.
    pub async fn wait(mut self) {
        loop {
            if *self.0.borrow() {
                return;
            }
            if self.0.changed().await.is_err() {
                return;
            }
        }
    }
}

/// A new ticket and connection are required. No confirmation is carried over.
#[derive(Debug)]
pub struct ReauthenticationRequired;

impl std::fmt::Display for ReauthenticationRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("broker reauthentication required")
    }
}

impl std::error::Error for ReauthenticationRequired {}

fn reauthentication_required() -> io::Error {
    io::Error::other(ReauthenticationRequired)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_bridge::{broker_database, broker_session};
    use tokio::net::UnixListener;

    struct Authority(Option<broker_session::BoundSession>);

    #[tokio::test]
    async fn malformed_and_old_broker_create_replies_fail_closed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (request, discriminator, response) in [
            ("https://example.invalid/login", 1, "https://example.invalid/login"),
            ("http://example.invalid/login", 2, "http://example.invalid/login"),
            ("https://example.invalid/login", 2, "https://other.invalid/login"),
            ("https://example.invalid/login", 2, "http://example.invalid/login"),
            ("https://example.invalid/login", 0, "https://example.invalid/login"),
        ] {
            let (_, db, dir) = broker_database::tests::fixture();
            let path = dir.join("bad-reply.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
            assert_ne!(uid, 0);
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                for admission in [true, false] {
                    let mut size = [0; 2];
                    stream.read_exact(&mut size).await.unwrap();
                    let mut frame = vec![0; usize::from(u16::from_be_bytes(size))];
                    stream.read_exact(&mut frame).await.unwrap();
                    let reply = if admission {
                        vec![1]
                    } else {
                        let mut reply = vec![3];
                        reply.extend_from_slice(&[7; 16]);
                        reply.push(discriminator);
                        reply.extend_from_slice(response.as_bytes());
                        reply
                    };
                    stream.write_all(&(reply.len() as u16).to_be_bytes()).await.unwrap();
                    stream.write_all(&reply).await.unwrap();
                }
                let mut byte = [0; 1];
                let _ = stream.read(&mut byte).await;
            });
            let client = Client::connect(&path, uid, &[b'x'; 43]).await.unwrap();
            assert!(client.create(request).await.is_err());
            timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
            drop(db);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn https_is_prepared_without_a_warning_or_confirmation() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("https-test.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), Authority(Some(session))).await
        });
        let client = Client::connect(&socket, uid, &[b'x'; 43])
            .await
            .unwrap()
            .create("https://example.invalid/login")
            .await
            .unwrap();
        assert_eq!(client.warning(), None);
        assert_eq!(client.prepared_https(), Some("https://example.invalid/login"));
        let client = client.cancel().await.unwrap();
        assert!(client.prepared_https().is_none());
        drop(client);
        assert!(server.await.unwrap().is_err());
        drop((worker, db));
        let _ = std::fs::remove_dir_all(dir);
    }

    impl broker_session::Authority for Authority {
        type Session = broker_session::BoundSession;

        async fn redeem(&mut self, _: &[u8]) -> Option<Self::Session> {
            self.0.take()
        }

        async fn live(&mut self, session: &Self::Session) -> bool {
            session.live().await
        }
    }

    #[tokio::test]
    async fn real_broker_control_replay_and_shutdown() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let (worker2, db2, dir2) = broker_database::tests::fixture();
        let session2 = worker2.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("client-test.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0, "run as non-root");
        let server = tokio::spawn(async move {
            let (s1, _) = listener.accept().await.unwrap();
            let first = tokio::spawn(broker_session::run(Peer::authenticate(s1, uid).unwrap(), Authority(Some(session))));
            let (s2, _) = listener.accept().await.unwrap();
            let second = tokio::spawn(broker_session::run(Peer::authenticate(s2, uid).unwrap(), Authority(Some(session2))));
            (first.await.unwrap(), second.await.unwrap())
        });
        let one = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let two = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let one = one.create("http://example.invalid/login").await.unwrap();
        let mut two = two.create("http://example.invalid/login").await.unwrap();
        let mut replay = vec![4];
        replay.extend_from_slice(&one.attempt.as_ref().unwrap().id);
        assert!(two.exchange(&replay, 4).await.is_err());
        drop(two);
        let warning = one.warning().unwrap().to_owned();
        let one = one.heartbeat().await.unwrap().confirm_untrusted(&warning).await.unwrap();
        let one = one.cancel().await.unwrap();
        assert!(one.warning().is_none());
        drop(one);
        let (a, b) = timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
        assert!(a.is_err() && b.is_err());
        drop((worker, db, worker2, db2));
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[tokio::test]
    async fn idle_broker_loss_notifies_without_an_operation() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("idle.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), Authority(Some(session))).await
        });
        let client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let mut revoked = client.revocation();
        assert!(!*revoked.borrow());
        server.abort();
        timeout(Duration::from_secs(3), revoked.changed()).await.unwrap().unwrap();
        assert!(*revoked.borrow());
        timeout(Duration::from_millis(100), client.loss_signal().wait())
            .await
            .expect("late subscriber sees loss");
        assert!(client.heartbeat().await.is_err());
        drop((worker, db));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn broker_loss_during_pending_control_notifies_and_fails() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("pending.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), Authority(Some(session))).await
        });
        let client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let mut revoked = client.revocation();
        let release = broker_database::tests::stall(&worker);
        let pending = tokio::spawn(client.create("http://example.invalid/login"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        server.abort();
        timeout(Duration::from_secs(3), revoked.changed()).await.unwrap().unwrap();
        assert!(*revoked.borrow());
        assert!(timeout(Duration::from_secs(3), pending).await.unwrap().unwrap().is_err());
        let _ = release.send(());
        drop((worker, db));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn cancelling_pending_client_operation_signals_loss() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("cancel-pending.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), Authority(Some(session))).await
        });
        let client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let mut revoked = client.revocation();
        let release = broker_database::tests::stall(&worker);
        let pending = tokio::spawn(client.create("http://example.invalid/login"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        pending.abort();
        timeout(Duration::from_secs(3), revoked.changed()).await.unwrap().unwrap();
        assert!(*revoked.borrow());
        let _ = release.send(());
        assert!(timeout(Duration::from_secs(3), server).await.unwrap().unwrap().is_err());
        drop((worker, db));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn real_broker_control_and_heartbeats_share_a_finite_budget() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("budget.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), Authority(Some(session))).await
        });
        let mut client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let mut revoked = client.revocation();
        for _ in 0..7 {
            client = client.create("http://example.invalid/login").await.unwrap().cancel().await.unwrap();
        }
        let error = client.heartbeat().await.err().expect("reauthentication required");
        assert!(error.get_ref().is_some_and(|inner| inner.is::<ReauthenticationRequired>()));
        timeout(Duration::from_secs(3), revoked.changed()).await.unwrap().unwrap();
        assert!(*revoked.borrow());
        assert!(timeout(Duration::from_secs(3), server).await.unwrap().unwrap().is_err());
        drop((worker, db));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn closed_loss_source_is_loss_for_late_waiter() {
        let (sender, receiver) = tokio::sync::watch::channel(false);
        drop(sender);
        timeout(Duration::from_millis(100), LossSignal(receiver).wait())
            .await
            .expect("closed source means loss");
    }

    #[tokio::test]
    async fn final_control_reply_requires_reauthentication() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("last-control.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), Authority(Some(session))).await
        });
        let mut client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let loss = client.loss_signal();
        for _ in 0..7 {
            client = client.create("http://example.invalid/login").await.unwrap().cancel().await.unwrap();
        }
        let error = client
            .create("http://example.invalid/login")
            .await
            .err()
            .expect("reauthentication required");
        assert!(error.get_ref().is_some_and(|inner| inner.is::<ReauthenticationRequired>()));
        timeout(Duration::from_secs(3), loss.wait()).await.unwrap();
        assert!(timeout(Duration::from_secs(3), server).await.unwrap().unwrap().is_err());
        drop((worker, db));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn control_reply_can_precede_an_outstanding_heartbeat_reply() {
        ordering(false, false).await;
    }

    #[tokio::test]
    async fn final_automatic_heartbeat_requires_reauthentication() {
        ordering(true, false).await;
    }

    #[tokio::test]
    async fn malformed_control_reply_after_final_automatic_heartbeat_is_protocol_failure() {
        ordering(true, true).await;
    }

    #[tokio::test]
    async fn malformed_final_warning_is_protocol_failure() {
        let mut frame = vec![3];
        frame.extend_from_slice(&[7; 16]);
        frame.extend_from_slice(&[1, 0xff]);
        malformed_final_reply(frame, true).await;
    }

    #[tokio::test]
    async fn mismatched_warning_at_final_budget_is_protocol_failure_and_closes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (_, db, dir) = broker_database::tests::fixture();
        let socket = dir.join("mismatched-warning.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut len = [0; 2];
            stream.read_exact(&mut len).await.unwrap();
            let mut admission = vec![0; usize::from(u16::from_be_bytes(len))];
            stream.read_exact(&mut admission).await.unwrap();
            assert_eq!(admission[0], 1);
            stream.write_all(&[0, 1, 1]).await.unwrap();
            stream.read_exact(&mut len).await.unwrap();
            let mut request = vec![0; usize::from(u16::from_be_bytes(len))];
            stream.read_exact(&mut request).await.unwrap();
            assert_eq!(request, b"\x03http://example.invalid/login?q=1");
            let mut reply = vec![3];
            reply.extend_from_slice(&[7; 16]);
            reply.push(1);
            reply.extend_from_slice(b"http://example.invalid/login?q=2");
            stream.write_all(&(reply.len() as u16).to_be_bytes()).await.unwrap();
            stream.write_all(&reply).await.unwrap();
            let mut byte = [0; 1];
            assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        });
        let mut client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let loss = client.loss_signal();
        client.sent = 14;
        let error = client
            .create("http://EXAMPLE.invalid:80/login?q=1")
            .await
            .err()
            .expect("warning mismatch");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!error.get_ref().is_some_and(|inner| inner.is::<ReauthenticationRequired>()));
        timeout(Duration::from_secs(3), loss.wait()).await.unwrap();
        timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn malformed_destinations_never_reach_the_broker() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for uri in [
            "http://user@example.invalid/login",
            "http://example.invalid/login#fragment",
            "not a url",
        ] {
            let (_, db, dir) = broker_database::tests::fixture();
            let socket = dir.join("invalid-destination.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
            assert_ne!(uid, 0);
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut len = [0; 2];
                stream.read_exact(&mut len).await.unwrap();
                let mut admission = vec![0; usize::from(u16::from_be_bytes(len))];
                stream.read_exact(&mut admission).await.unwrap();
                assert_eq!(admission[0], 1);
                stream.write_all(&[0, 1, 1]).await.unwrap();
                let mut byte = [0; 1];
                assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
            });
            let client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
            let loss = client.loss_signal();
            assert_eq!(client.create(uri).await.err().unwrap().kind(), io::ErrorKind::InvalidData);
            timeout(Duration::from_secs(3), loss.wait()).await.unwrap();
            timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
            drop(db);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn malformed_final_heartbeat_is_protocol_failure() {
        malformed_final_reply(vec![2, 0], false).await;
    }

    async fn malformed_final_reply(reply: Vec<u8>, create: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (_, db, dir) = broker_database::tests::fixture();
        let socket = dir.join("malformed-final.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            async fn read(stream: &mut UnixStream) -> Vec<u8> {
                let mut len = [0; 2];
                stream.read_exact(&mut len).await.unwrap();
                let mut frame = vec![0; usize::from(u16::from_be_bytes(len))];
                stream.read_exact(&mut frame).await.unwrap();
                frame
            }
            assert_eq!(read(&mut stream).await[0], 1);
            stream.write_all(&[0, 1, 1]).await.unwrap();
            assert_eq!(read(&mut stream).await[0], if create { 3 } else { 2 });
            stream.write_all(&(reply.len() as u16).to_be_bytes()).await.unwrap();
            stream.write_all(&reply).await.unwrap();
            let mut byte = [0; 1];
            let _ = stream.read(&mut byte).await;
        });
        let mut client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let loss = client.loss_signal();
        client.sent = 14;
        let result = if create {
            client.create("http://example.invalid/login").await
        } else {
            client.heartbeat().await
        };
        let error = result.err().expect("malformed reply");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!error.get_ref().is_some_and(|inner| inner.is::<ReauthenticationRequired>()));
        timeout(Duration::from_secs(3), loss.wait()).await.unwrap();
        timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn ordering(exhaust: bool, malformed: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (_, db, dir) = broker_database::tests::fixture();
        let socket = dir.join("ordering.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            async fn read(stream: &mut UnixStream) -> Vec<u8> {
                let mut len = [0; 2];
                stream.read_exact(&mut len).await.unwrap();
                let mut frame = vec![0; usize::from(u16::from_be_bytes(len))];
                stream.read_exact(&mut frame).await.unwrap();
                frame
            }
            async fn send(stream: &mut UnixStream, frame: &[u8]) {
                stream.write_all(&(frame.len() as u16).to_be_bytes()).await.unwrap();
                stream.write_all(frame).await.unwrap();
            }
            assert_eq!(read(&mut stream).await[0], 1);
            send(&mut stream, &[1]).await;
            assert_eq!(read(&mut stream).await[0], 3);
            assert_eq!(read(&mut stream).await, [2]);
            let mut warning = vec![3];
            warning.extend_from_slice(&[7; 16]);
            warning.push(1);
            warning.extend_from_slice(b"http://example.invalid/login");
            if malformed {
                send(&mut stream, &[3]).await;
            } else {
                send(&mut stream, &warning).await;
            }
            send(&mut stream, &[2]).await;
            // Keep the socket open until the client has consumed both replies.
            let mut byte = [0; 1];
            let _ = stream.read(&mut byte).await;
        });
        let mut client = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let loss = client.loss_signal();
        if exhaust {
            // Thirteen previous post-admission frames leave one normal
            // control plus the reserved final client allowance.
            client.sent = 13;
        }
        let result = client.create("http://example.invalid/login").await;
        if malformed {
            let error = result.err().expect("malformed reply");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(!error.get_ref().is_some_and(|inner| inner.is::<ReauthenticationRequired>()));
        } else if exhaust {
            let error = result.err().expect("reauthentication required");
            assert!(error.get_ref().is_some_and(|inner| inner.is::<ReauthenticationRequired>()));
        } else {
            let client = result.unwrap();
            assert_eq!(client.warning(), Some("http://example.invalid/login"));
            drop(client);
        }
        timeout(Duration::from_secs(3), loss.wait()).await.unwrap();
        timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}

struct Attempt {
    id: [u8; 16],
    warning: Option<String>,
    destination: String,
    confirmed: bool,
}

fn rejected() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "broker control rejected")
}

impl Client {
    /// Connect only to a trusted operator-provisioned private socket. A ticket
    /// is redeemed once, on this connection, and is never retained or logged.
    pub async fn connect(path: &Path, broker_uid: u32, ticket: &[u8]) -> io::Result<Self> {
        let started = Instant::now();
        if broker_uid == 0 || ticket.len() != 43 || !ticket.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-') {
            return Err(rejected());
        }
        let stream = timeout(DEADLINE, UnixStream::connect(path)).await.map_err(|_| rejected())??;
        let peer = Peer::authenticate(stream, broker_uid)?;
        let frame = zeroize::Zeroizing::new([&[1][..], ticket].concat());
        let peer = peer.send(&frame).await?;
        drop(frame);
        let (peer, reply) = peer.receive().await?;
        let reply = zeroize::Zeroizing::new(reply);
        if reply.as_slice() != [1] {
            return Err(rejected());
        }
        let (writer, frames, reader) = peer.split();
        Ok(Self {
            writer,
            frames,
            _reader: reader,
            attempt: None,
            sent: 0,
            started,
        })
    }

    /// False while the reader is operational; true after EOF, invalid or
    /// incomplete framing, timeout, overflow, or client drop. This is a loss
    /// notification, not proof that external work has stopped or rolled back.
    /// A receiver conveys no socket or session authority.
    pub fn loss_signal(&self) -> LossSignal {
        LossSignal(self._reader.revocation())
    }

    fn revocation(&self) -> tokio::sync::watch::Receiver<bool> {
        self._reader.revocation()
    }

    /// Request a warning. The returned text is untrusted broker data, not a
    /// user confirmation; it must not be logged.
    pub async fn create(mut self, url: &str) -> io::Result<Self> {
        let url = super::login_attempt::canonical(url).ok_or_else(rejected)?;
        let url = url.as_str();
        if self.attempt.is_some() || !super::broker_frame::allowed(1 + url.len()) {
            return Err(rejected());
        }
        let mut frame = zeroize::Zeroizing::new(Vec::with_capacity(1 + url.len()));
        frame.push(3);
        frame.extend_from_slice(url.as_bytes());
        let reply = self.exchange(&frame, 3).await?;
        if reply.len() <= 18 {
            return Err(rejected());
        }
        let id = reply[1..17].try_into().map_err(|_| rejected())?;
        let warning = std::str::from_utf8(&reply[18..]).map_err(|_| rejected())?.to_owned();
        let is_http = url.starts_with("http://");
        if (is_http && (reply[17] != 1 || !super::login_attempt::warning_matches(url, &warning)))
            || (!is_http && (reply[17] != 2 || warning != url))
        {
            return Err(rejected());
        }
        self.finish()?;
        self.attempt = Some(Attempt {
            id,
            destination: url.to_owned(),
            warning: is_http.then_some(warning),
            confirmed: false,
        });
        Ok(self)
    }

    pub fn warning(&self) -> Option<&str> {
        if *self.revocation().borrow() {
            None
        } else {
            self.attempt.as_ref().and_then(|a| a.warning.as_deref())
        }
    }

    pub fn prepared_https(&self) -> Option<&str> {
        if *self.revocation().borrow() {
            return None;
        }
        self.attempt
            .as_ref()
            .filter(|a| a.warning.is_none())
            .map(|a| a.destination.as_str())
    }

    /// Sends an assertion only. Until authenticated UI is integrated, a
    /// successful response must never be treated as proof of user consent.
    pub async fn confirm_untrusted(mut self, displayed: &str) -> io::Result<Self> {
        let attempt = self.attempt.as_ref().ok_or_else(rejected)?;
        if attempt.confirmed || attempt.warning.as_deref() != Some(displayed) || !super::broker_frame::allowed(17 + displayed.len()) {
            return Err(rejected());
        }
        let mut frame = zeroize::Zeroizing::new(Vec::with_capacity(17 + displayed.len()));
        frame.push(5);
        frame.extend_from_slice(&attempt.id);
        frame.extend_from_slice(displayed.as_bytes());
        if self.exchange(&frame, 5).await?.as_slice() != [5] {
            return Err(rejected());
        }
        self.finish()?;
        self.attempt.as_mut().ok_or_else(rejected)?.confirmed = true;
        Ok(self)
    }

    pub async fn cancel(mut self) -> io::Result<Self> {
        let attempt = self.attempt.as_ref().ok_or_else(rejected)?;
        let mut frame = zeroize::Zeroizing::new(Vec::with_capacity(17));
        frame.push(4);
        frame.extend_from_slice(&attempt.id);
        if self.exchange(&frame, 4).await?.as_slice() != [4] {
            return Err(rejected());
        }
        self.finish()?;
        self.attempt = None;
        Ok(self)
    }

    /// Call at least once per second while idle. Every heartbeat and control
    /// frame consumes the same finite broker budget. We reserve the last frame
    /// rather than returning an apparently usable client as the broker closes
    /// it. Consuming the final client allowance returns an `io::Error` whose
    /// inner error is `ReauthenticationRequired`, even if the operation itself
    /// succeeded. A new ticket and client are required; an attempt or
    /// confirmation is never carried to that new connection.
    pub async fn heartbeat(mut self) -> io::Result<Self> {
        if self.exchange(&[2], 2).await?.as_slice() != [2] {
            return Err(rejected());
        }
        self.finish()?;
        Ok(self)
    }

    async fn exchange(&mut self, frame: &[u8], expected: u8) -> io::Result<zeroize::Zeroizing<Vec<u8>>> {
        self.send(frame).await?;
        let mut outstanding = 0usize;
        let mut response = None;
        let mut interval = tokio::time::interval(HEARTBEAT);
        interval.tick().await;
        timeout(DEADLINE, async {
            loop {
                tokio::select! {
                    reply = self.frames.recv() => {
                        let reply = reply.ok_or_else(rejected)??;
                        if *self.revocation().borrow() {
                            return Err(rejected());
                        }
                        if reply.as_slice() == [2] && expected != 2 && outstanding > 0 {
                            outstanding -= 1;
                            if let Some(response) = response.take() {
                                return Ok(response);
                            }
                        } else if reply.first() == Some(&expected) && response.is_none() {
                            if outstanding == 0 {
                                return Ok(reply);
                            }
                            response = Some(reply);
                        } else {
                            return Err(rejected());
                        }
                    }
                    _ = interval.tick(), if expected != 2 && outstanding == 0
                        && self.sent < super::broker_session::MAX_HEARTBEATS - 1 => {
                        self.send(&[2]).await?;
                        outstanding += 1;
                    }
                }
            }
        })
        .await
        .map_err(|_| rejected())?
    }

    async fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        if *self.revocation().borrow() || self.started.elapsed() >= super::broker_session::SESSION_LIFETIME {
            return Err(rejected());
        }
        if self.sent >= super::broker_session::MAX_HEARTBEATS - 1 {
            return Err(reauthentication_required());
        }
        self.sent += 1;
        self.writer.send(frame).await
    }

    fn finish(&self) -> io::Result<()> {
        if self.sent >= super::broker_session::MAX_HEARTBEATS - 1 {
            Err(reauthentication_required())
        } else {
            Ok(())
        }
    }
}
