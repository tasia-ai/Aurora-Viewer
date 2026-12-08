//! Disconnected broker session loop: no listener or public service.
//!
//! A checked connection-time UID is not an executable or current-writer
//! identity. The caller must enforce a dedicated UID, socket permissions and
//! connection limits. A database worker is available separately.

use super::{broker_protocol, broker_transport::Peer};
use std::{future::Future, io, time::Duration};
use tokio::time::timeout;

const SESSION_LIFETIME: Duration = Duration::from_secs(30);
const AUTHORITY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HEARTBEATS: usize = 16;

/// Implementations must atomically redeem once, avoid blocking the runtime,
/// and fail closed on all errors.
/// A session handle stays inside this connection and is never sent or logged.
/// Dropping a timed-out future does not roll back external work. A production
/// authority must not detach side effects: it must either confirm cancellation
/// and rollback, or make its only late commit consume the ticket without
/// creating a grant, connection, or other authority. A late success is always
/// discarded. This interface cannot enforce that contract; it must not be used
/// for deployment until independently
/// verified with commit/timeout race tests.
pub trait Authority: Send {
    type Session: SessionHandle + Send + Sync;

    fn redeem<'a>(&'a mut self, ticket: &'a [u8]) -> impl Future<Output = Option<Self::Session>> + Send + 'a;
    fn live<'a>(&'a mut self, session: &'a Self::Session) -> impl Future<Output = bool> + Send + 'a;
}

/// Closing the owning connection invalidates even retained references.
pub trait SessionHandle {
    fn close(&self);
}

impl SessionHandle for () {
    fn close(&self) {}
}

impl SessionHandle for super::login_attempt::BoundSession {
    fn close(&self) {
        self.close();
    }
}

struct ConnectionSession<S: SessionHandle>(S);

impl<S: SessionHandle> Drop for ConnectionSession<S> {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Safe default; this implementation never admits a session.
pub struct DenyAll;

impl Authority for DenyAll {
    type Session = ();

    async fn redeem(&mut self, _ticket: &[u8]) -> Option<()> {
        None
    }

    async fn live(&mut self, _session: &()) -> bool {
        false
    }
}

/// Runs a single authenticated local stream. The only wire replies are [1]
/// after redemption plus live validation, and [2] after each validated
/// heartbeat. All errors, malformed input, silence and expiry close it.
pub async fn run<A: Authority>(peer: Peer, mut authority: A) -> io::Result<()> {
    timeout(SESSION_LIFETIME, run_inner(peer, &mut authority))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "session timeout"))?
}

async fn run_inner<A: Authority>(peer: Peer, authority: &mut A) -> io::Result<()> {
    let (peer, frame) = peer.receive().await?;
    let ticket = broker_protocol::redeem(&frame).ok_or_else(rejected)?;
    let session = ConnectionSession(
        timeout(AUTHORITY_TIMEOUT, authority.redeem(ticket))
            .await
            .map_err(|_| rejected())?
            .ok_or_else(rejected)?,
    );
    drop(frame);
    if !timeout(AUTHORITY_TIMEOUT, authority.live(&session.0)).await.unwrap_or(false) {
        return Err(rejected());
    }
    let mut peer = peer.send(&[1]).await?;
    for _ in 0..MAX_HEARTBEATS {
        let receiving = peer.receive();
        tokio::pin!(receiving);
        let (next, frame) = loop {
            tokio::select! {
                frame = &mut receiving => break frame?,
                () = tokio::time::sleep(Duration::from_secs(1)) => {
                    if !timeout(AUTHORITY_TIMEOUT, authority.live(&session.0)).await.unwrap_or(false) {
                        return Err(rejected());
                    }
                }
            }
        };
        if !broker_protocol::heartbeat(&frame) || !timeout(AUTHORITY_TIMEOUT, authority.live(&session.0)).await.unwrap_or(false) {
            return Err(rejected());
        }
        peer = next.send(&[2]).await?;
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "session limit"))
}

fn rejected() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "admission rejected")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };

    struct Synthetic(Arc<AtomicBool>);

    impl SessionHandle for Arc<super::super::login_attempt::BoundSession> {
        fn close(&self) {
            (**self).close();
        }
    }

    struct Retained(Option<Arc<super::super::login_attempt::BoundSession>>);
    impl Authority for Retained {
        type Session = Arc<super::super::login_attempt::BoundSession>;

        async fn redeem(&mut self, _: &[u8]) -> Option<Self::Session> {
            self.0.take()
        }

        async fn live(&mut self, session: &Self::Session) -> bool {
            session.live().await
        }
    }

    struct Stalled;
    impl Authority for Stalled {
        type Session = ();

        async fn redeem(&mut self, _: &[u8]) -> Option<()> {
            std::future::pending().await
        }

        async fn live(&mut self, _: &()) -> bool {
            false
        }
    }

    // Deliberately violates the production contract to prove that a late side
    // effect can still happen after the transport has rejected the request.
    struct LateCommit(Option<tokio::sync::oneshot::Sender<()>>);
    impl Authority for LateCommit {
        type Session = ();

        async fn redeem(&mut self, _: &[u8]) -> Option<()> {
            if let Some(done) = self.0.take() {
                tokio::spawn(async move {
                    tokio::time::sleep(AUTHORITY_TIMEOUT + Duration::from_millis(100)).await;
                    let _ = done.send(());
                });
            }
            std::future::pending().await
        }

        async fn live(&mut self, _: &()) -> bool {
            false
        }
    }

    impl Authority for Synthetic {
        type Session = ();

        async fn redeem(&mut self, ticket: &[u8]) -> Option<()> {
            (ticket == [b'x'; 43]).then_some(())
        }

        async fn live(&mut self, _: &()) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn pair() -> (Peer, UnixStream) {
        let (server, client) = UnixStream::pair().expect("local pair");
        let uid = server.peer_cred().expect("identity").uid();
        assert_ne!(uid, 0, "run broker session tests as a non-root test user");
        (Peer::authenticate(server, uid).expect("peer"), client)
    }

    async fn request(client: &mut UnixStream, data: &[u8]) {
        client.write_all(&(data.len() as u16).to_be_bytes()).await.expect("length");
        client.write_all(data).await.expect("synthetic message");
    }

    #[tokio::test]
    async fn sqlite_session_admits_then_closes_after_revocation_without_heartbeat() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let authority = worker.session().expect("slot");
        let (peer, mut client) = pair();
        let client_work = async {
            let mut frame = vec![1];
            frame.extend_from_slice(&[b'a'; 43]);
            request(&mut client, &frame).await;
            let mut reply = [0; 3];
            client.read_exact(&mut reply).await.expect("admission");
            assert_eq!(reply, [0, 1, 1]);
            db.execute("DELETE FROM sessions", []).expect("revoke");
            let mut byte = [0];
            assert_eq!(
                timeout(Duration::from_secs(3), client.read(&mut byte))
                    .await
                    .expect("close deadline")
                    .expect("closed"),
                0
            );
        };
        let (result, ()) = tokio::join!(run(peer, authority), client_work);
        assert!(result.is_err());
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn connection_exit_closes_retained_session_and_pending_warning() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (peer, mut client) = pair();
        let running = tokio::spawn(run(peer, Retained(Some(Arc::clone(&session)))));
        let mut frame = vec![1];
        frame.extend_from_slice(&[b'x'; 43]);
        request(&mut client, &frame).await;
        let mut reply = [0; 3];
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [0, 1, 1]);
        let uri = "http://example.invalid/login";
        let mut attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert_eq!(attempt.warning().await, Some(uri));
        let slots: Vec<_> = (0..31).map(|_| worker.session().unwrap()).collect();
        assert!(worker.session().is_none());
        drop(client);
        assert!(running.await.unwrap().is_err());
        assert!(
            worker.session().is_some(),
            "connection exit releases the slot despite the retained handle"
        );
        assert!(!session.live().await);
        assert!(!attempt.confirm(id, uri).await);
        assert!(!attempt.consume(uri).await);
        drop(slots);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn sqlite_session_deadline_closes_and_late_work_cannot_admit() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let release = super::super::broker_database::tests::stall(&worker);
        let authority = worker.session().expect("slot");
        let (peer, mut client) = pair();
        let client_work = async {
            let mut frame = vec![1];
            frame.extend_from_slice(&[b'a'; 43]);
            request(&mut client, &frame).await;
            let mut byte = [0];
            assert_eq!(
                timeout(Duration::from_secs(3), client.read(&mut byte))
                    .await
                    .expect("deadline")
                    .expect("closed"),
                0
            );
        };
        let (result, ()) = tokio::join!(run(peer, authority), client_work);
        assert!(result.is_err());
        release.send(()).expect("release");
        let mut retry = worker.session().expect("retry slot");
        assert!(
            timeout(Duration::from_secs(3), retry.redeem(&[b'a'; 43]))
                .await
                .expect("retry deadline")
                .is_some()
        );
        drop(retry);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn sqlite_session_slots_bound_concurrent_connections() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let sessions: Vec<_> = (0..32).map(|_| worker.session().expect("slot")).collect();
        assert!(worker.session().is_none());
        drop(sessions);
        assert!(worker.session().is_some());
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn deny_all_closes_without_admission() {
        let (peer, mut client) = pair();
        let client_work = async {
            let mut frame = vec![1];
            frame.extend_from_slice(&[b'x'; 43]);
            request(&mut client, &frame).await;
            let mut byte = [0];
            assert_eq!(client.read(&mut byte).await.expect("closed"), 0);
        };
        let (server, ()) = tokio::join!(run(peer, DenyAll), client_work);
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn revocation_closes_bound_connection_without_heartbeat_ack() {
        let live = Arc::new(AtomicBool::new(true));
        let (peer, mut client) = pair();
        let client_work = async {
            let mut frame = vec![1];
            frame.extend_from_slice(&[b'x'; 43]);
            request(&mut client, &frame).await;
            let mut reply = [0; 3];
            client.read_exact(&mut reply).await.expect("admission");
            assert_eq!(reply, [0, 1, 1]);
            request(&mut client, &[2]).await;
            client.read_exact(&mut reply).await.expect("heartbeat");
            assert_eq!(reply, [0, 1, 2]);
            live.store(false, Ordering::SeqCst);
            request(&mut client, &[2]).await;
            let mut byte = [0];
            assert_eq!(client.read(&mut byte).await.expect("closed"), 0);
        };
        let (server, ()) = tokio::join!(run(peer, Synthetic(Arc::clone(&live))), client_work);
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn malformed_first_request_closes_without_authorization() {
        let (peer, mut client) = pair();
        let client_work = async {
            request(&mut client, &[2]).await;
            let mut byte = [0];
            assert_eq!(client.read(&mut byte).await.expect("closed"), 0);
        };
        let (server, ()) = tokio::join!(run(peer, Synthetic(Arc::new(AtomicBool::new(true)))), client_work);
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn stalled_authority_is_timed_out_and_connection_is_closed() {
        let (peer, mut client) = pair();
        let client_work = async {
            let mut frame = vec![1];
            frame.extend_from_slice(&[b'x'; 43]);
            request(&mut client, &frame).await;
            let mut byte = [0];
            assert_eq!(client.read(&mut byte).await.expect("closed"), 0);
        };
        let (server, ()) = tokio::join!(run(peer, Stalled), client_work);
        assert!(server.is_err());
    }

    #[tokio::test]
    async fn timeout_rejects_even_when_detached_side_effect_finishes_later() {
        let (peer, mut client) = pair();
        let (done, committed) = tokio::sync::oneshot::channel();
        let client_work = async {
            let mut frame = vec![1];
            frame.extend_from_slice(&[b'x'; 43]);
            request(&mut client, &frame).await;
            let mut byte = [0];
            assert_eq!(client.read(&mut byte).await.expect("closed without admission"), 0);
        };
        let (server, ()) = tokio::join!(run(peer, LateCommit(Some(done))), client_work);
        assert!(server.is_err());
        assert!(
            timeout(Duration::from_secs(3), committed)
                .await
                .expect("late side effect observed")
                .is_ok()
        );
    }
}
