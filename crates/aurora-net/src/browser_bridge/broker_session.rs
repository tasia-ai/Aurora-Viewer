//! Disconnected broker session loop: no listener or public service.
//!
//! A checked connection-time UID is not an executable or current-writer
//! identity. The caller must enforce a dedicated UID, socket permissions and
//! connection limits. A database worker is available separately.

use super::{broker_protocol, broker_transport::Peer};
use std::{future::Future, io, time::Duration};
use tokio::time::timeout;

pub use super::login_attempt::BoundSession;

pub(super) const SESSION_LIFETIME: Duration = Duration::from_secs(30);
const AUTHORITY_TIMEOUT: Duration = Duration::from_secs(2);
// This counts every post-admission frame, not only heartbeats.
pub(super) const MAX_HEARTBEATS: usize = 16;
#[cfg(not(test))]
const REVALIDATE_INTERVAL: Duration = Duration::from_secs(1);
#[cfg(test)]
const REVALIDATE_INTERVAL: Duration = Duration::from_millis(100);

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

    fn bound(&self) -> Option<&BoundSession> {
        None
    }
}

impl SessionHandle for () {
    fn close(&self) {}
}

impl SessionHandle for super::login_attempt::BoundSession {
    fn close(&self) {
        self.close();
    }

    fn bound(&self) -> Option<&BoundSession> {
        Some(self)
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

/// Runs a single authenticated local stream. Control messages are assertions
/// from the private peer, not proof of a user action or permission for egress.
/// All errors, malformed input, silence and expiry close the connection.
pub async fn run<A: Authority>(peer: Peer, mut authority: A) -> io::Result<()> {
    timeout(SESSION_LIFETIME, run_inner(peer, &mut authority, false))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "session timeout"))?
}

// Only the private experimental listener calls this; the ordinary service
// never selects it. The sink is a zeroizing drop, not consent or egress.
#[cfg(any(test, feature = "experimental-broker-credential-frames"))]
#[allow(dead_code)]
pub(super) async fn run_credential_experiment<A: Authority>(peer: Peer, mut authority: A) -> io::Result<()> {
    timeout(SESSION_LIFETIME, run_inner(peer, &mut authority, true))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "session timeout"))?
}

async fn run_inner<A: Authority>(peer: Peer, authority: &mut A, experimental: bool) -> io::Result<()> {
    let (peer, frame) = peer.receive().await?;
    let frame = zeroize::Zeroizing::new(frame);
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
    let (requests, mut checks) = tokio::sync::mpsc::channel::<bool>(MAX_HEARTBEATS);
    let (results, results_rx) = tokio::sync::mpsc::channel::<(bool, bool)>(MAX_HEARTBEATS);
    let worker = async {
        while let Some(heartbeat) = checks.recv().await {
            let live = timeout(AUTHORITY_TIMEOUT, authority.live(&session.0)).await.unwrap_or(false);
            if results.send((heartbeat, live)).await.is_err() || !live {
                return;
            }
        }
    };
    tokio::select! {
        result = connected(peer, &session.0, requests, results_rx, experimental) => result,
        () = worker => Err(rejected()),
    }
}

async fn connected<S: SessionHandle>(
    peer: Peer,
    session: &S,
    requests: tokio::sync::mpsc::Sender<bool>,
    mut results: tokio::sync::mpsc::Receiver<(bool, bool)>,
    _experimental: bool,
) -> io::Result<()> {
    let (mut writer, mut frames, _reader) = peer.split();
    writer.send(&[1]).await?;
    let mut attempt = None;
    let mut revalidate = tokio::time::interval(REVALIDATE_INTERVAL);
    revalidate.tick().await;
    let mut remaining = MAX_HEARTBEATS;
    let mut pending = 0usize;
    // Private experimental wire: [9] requests [9, challenge]; [6, challenge, len],
    // canonical [7, offset, bytes] and [8] each receive their opcode as an
    // acknowledgement. The acknowledgements bound the reader queue. No
    // ordinary service message can activate this path; it never grants consent.
    // The [9] request starts a separate one-use credential attempt bound to
    // the admitted account session; it is not a login attempt or confirmation.
    #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
    let mut credential: Option<super::credential_frame::BoundReceiver<'_>> = None;
    #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
    let mut credential_used = false;
    loop {
        #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
        let receiving = credential.is_some();
        #[cfg(not(any(test, feature = "experimental-broker-credential-frames")))]
        let receiving = false;
        if remaining == 0 && pending == 0 && !receiving {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "session limit"));
        }
        let frame = loop {
            tokio::select! {
                frame = frames.recv(), if remaining > 0 || receiving => break frame.ok_or_else(rejected)??,
                _ = async {
                    #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
                    if let (Some(receiver), Some(bound)) = (credential.as_ref(), session.bound()) {
                        tokio::select! {
                            _ = tokio::time::sleep_until(receiver.deadline().into()) => {}
                            _ = bound.cancelled() => {}
                        }
                        return;
                    }
                    std::future::pending::<()>().await;
                }, if receiving => {
                    return Err(rejected());
                }
                _ = revalidate.tick() => {
                    requests.try_send(false).map_err(|_| rejected())?;
                    pending += 1;
                }
                result = results.recv(), if pending > 0 => {
                    let (heartbeat, live) = result.ok_or_else(rejected)?;
                    pending -= 1;
                    if !live { return Err(rejected()); }
                    if heartbeat {
                        #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
                        if let Some(receiver) = credential.as_ref() {
                            send_credential(&mut writer, session.bound().ok_or_else(rejected)?, receiver.deadline(), &[2]).await?;
                        } else {
                            writer.send(&[2]).await?;
                        }
                        #[cfg(not(any(test, feature = "experimental-broker-credential-frames")))]
                        writer.send(&[2]).await?;
                    }
                    if remaining == 0 && pending == 0 && !receiving {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "session limit"));
                    }
                }
            }
        };
        #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
        if _experimental && frame.as_slice() == [9] {
            if receiving || credential_used || remaining == 0 {
                return Err(rejected());
            }
            remaining -= 1;
            let bound = session.bound().ok_or_else(rejected)?;
            if bound.is_closed() {
                return Err(rejected());
            }
            let receiver = super::credential_frame::BoundReceiver::new(bound);
            let mut challenge = [0u8; 17];
            challenge[0] = 9;
            challenge[1..].copy_from_slice(receiver.challenge());
            credential_used = true;
            let deadline = receiver.deadline();
            credential = Some(receiver);
            send_credential(&mut writer, bound, deadline, &challenge).await?;
            continue;
        }
        #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
        if receiving && !broker_protocol::heartbeat(&frame) {
            let bound = session.bound().ok_or_else(rejected)?;
            let opcode = *frame.first().ok_or_else(rejected)?;
            let deadline = credential.as_ref().ok_or_else(rejected)?.deadline();
            let result = credential
                .as_mut()
                .ok_or_else(rejected)?
                .accept(bound, &frame)
                .map_err(|_| rejected())?;
            if let Some(secret) = result {
                // This experiment consumes and wipes the value. It never gives
                // it to a login, network, logging, or browser component.
                drop(secret);
                credential = None;
            }
            send_credential(&mut writer, bound, deadline, &[opcode]).await?;
            continue;
        }
        if remaining == 0 {
            return Err(rejected());
        }
        remaining -= 1;
        if broker_protocol::heartbeat(&frame) {
            requests.try_send(true).map_err(|_| rejected())?;
            pending += 1;
            continue;
        }
        let bound = session.bound().ok_or_else(rejected)?;
        let operation = timeout(AUTHORITY_TIMEOUT, control(&frame, bound, &mut attempt));
        tokio::pin!(operation);
        let response = loop {
            tokio::select! {
                response = &mut operation => break response.map_err(|_| rejected())??,
                _ = revalidate.tick() => {
                    requests.try_send(false).map_err(|_| rejected())?;
                    pending += 1;
                }
                result = results.recv(), if pending > 0 => {
                    let (heartbeat, live) = result.ok_or_else(rejected)?;
                    pending -= 1;
                    if !live { return Err(rejected()); }
                    if heartbeat { writer.send(&[2]).await?; }
                }
                incoming = frames.recv() => {
                    let incoming = incoming.ok_or_else(rejected)??;
                    if remaining == 0 || !broker_protocol::heartbeat(&incoming) {
                        return Err(rejected());
                    }
                    remaining -= 1;
                    requests.try_send(true).map_err(|_| rejected())?;
                    pending += 1;
                }
            }
        };
        let response = zeroize::Zeroizing::new(response);
        writer.send(&response).await?;
    }
}

#[cfg(any(test, feature = "experimental-broker-credential-frames"))]
async fn send_credential(
    writer: &mut super::broker_transport::Writer,
    bound: &BoundSession,
    deadline: std::time::Instant,
    data: &[u8],
) -> io::Result<()> {
    tokio::select! {
        biased;
        _ = tokio::time::sleep_until(deadline.into()) => Err(rejected()),
        _ = bound.cancelled() => Err(rejected()),
        result = writer.send(data) => result,
    }
}

// Wire format: create [3, UTF-8 URL], cancel [4, 16-byte attempt id],
// confirm [5, id, exact displayed UTF-8 URL]. The create response is
// [3, id, 1, canonical HTTP warning URL] or [3, id, 2, canonical HTTPS URL].
// The latter is a disabled test-only prepared state, never login authority.
async fn control<'a>(
    frame: &[u8],
    bound: &'a BoundSession,
    attempt: &mut Option<super::login_attempt::Attempt<'a>>,
) -> io::Result<Vec<u8>> {
    if frame.first() == Some(&3) && attempt.is_none() {
        let uri = std::str::from_utf8(&frame[1..]).map_err(|_| rejected())?;
        let mut created = bound.attempt(uri, Duration::from_secs(20)).await.ok_or_else(rejected)?;
        let id = created.wire_id();
        let is_http = super::login_attempt::canonical(uri).ok_or_else(rejected)?.scheme() == "http";
        let uri = if is_http {
            created.warning().await
        } else {
            created.prepared_https().await
        }
        .ok_or_else(rejected)?;
        let mut response = zeroize::Zeroizing::new(Vec::with_capacity(18 + uri.len()));
        response.push(3);
        response.extend_from_slice(&id);
        response.push(if is_http { 1 } else { 2 });
        response.extend_from_slice(uri.as_bytes());
        if !super::broker_frame::allowed(response.len()) {
            return Err(rejected());
        }
        *attempt = Some(created);
        Ok(response.to_vec())
    } else if frame.len() == 17 && frame[0] == 4 {
        let current = attempt.take().ok_or_else(rejected)?;
        if frame[1..] != current.wire_id() {
            return Err(rejected());
        }
        Ok(vec![4])
    } else if frame.len() > 17 && frame[0] == 5 {
        let current = attempt.as_mut().ok_or_else(rejected)?;
        if frame[1..17] != current.wire_id() {
            return Err(rejected());
        }
        let uri = std::str::from_utf8(&frame[17..]).map_err(|_| rejected())?;
        if !current.confirm(current.id(), uri).await {
            return Err(rejected());
        }
        Ok(vec![5])
    } else {
        Err(rejected())
    }
}

fn rejected() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "admission rejected")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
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
        fn bound(&self) -> Option<&BoundSession> {
            Some(self)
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

    struct TrackReal {
        authority: super::super::broker_database::SessionAuthority,
        session: Option<tokio::sync::oneshot::Sender<Arc<BoundSession>>>,
    }

    impl Authority for TrackReal {
        type Session = Arc<BoundSession>;

        async fn redeem(&mut self, ticket: &[u8]) -> Option<Self::Session> {
            let session = Arc::new(self.authority.redeem(ticket).await?);
            self.session.take()?.send(Arc::clone(&session)).ok()?;
            Some(session)
        }

        async fn live(&mut self, session: &Self::Session) -> bool {
            self.authority.live(session.as_ref()).await
        }
    }

    // Test-only observer: the bound session still uses the real local database.
    // Its independent liveness counter exposes loop scheduling during a stalled
    // control operation, without granting any egress authority.
    struct Observed {
        session: Option<Arc<BoundSession>>,
        checks: Arc<AtomicUsize>,
    }

    impl Authority for Observed {
        type Session = Arc<BoundSession>;

        async fn redeem(&mut self, _: &[u8]) -> Option<Self::Session> {
            self.session.take()
        }

        async fn live(&mut self, _: &Self::Session) -> bool {
            self.checks.fetch_add(1, Ordering::SeqCst);
            true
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

    async fn reply(client: &mut UnixStream) -> Vec<u8> {
        let mut length = [0; 2];
        timeout(Duration::from_secs(2), client.read_exact(&mut length))
            .await
            .expect("reply deadline")
            .expect("reply length");
        let mut data = vec![0; usize::from(u16::from_be_bytes(length))];
        client.read_exact(&mut data).await.expect("reply body");
        data
    }

    async fn admit(client: &mut UnixStream) {
        let mut frame = vec![1];
        frame.extend_from_slice(&[b'x'; 43]);
        request(client, &frame).await;
        assert_eq!(reply(client).await, [1]);
    }

    async fn create(client: &mut UnixStream) -> Vec<u8> {
        request(client, b"\x03http://example.invalid/login").await;
        let data = reply(client).await;
        assert_eq!(data[0], 3);
        assert_eq!(data[17], 1);
        assert_eq!(&data[18..], b"http://example.invalid/login");
        data[1..17].to_vec()
    }

    async fn closed(client: &mut UnixStream) {
        let mut byte = [0];
        assert_eq!(timeout(Duration::from_secs(3), client.read(&mut byte)).await.unwrap().unwrap(), 0);
    }

    async fn experimental(peer: Peer, authority: Retained) -> io::Result<()> {
        run_credential_experiment(peer, authority).await
    }

    #[tokio::test]
    async fn normal_connection_rejects_experimental_challenge_request() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (peer, mut client) = pair();
        let running = tokio::spawn(run(peer, Retained(Some(session))));
        admit(&mut client).await;
        request(&mut client, &[9]).await;
        closed(&mut client).await;
        assert!(running.await.unwrap().is_err());
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn experimental_noncanonical_chunk_closes_connection() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (peer, mut client) = pair();
        let running = tokio::spawn(experimental(peer, Retained(Some(session))));
        admit(&mut client).await;
        let nonce = challenge(&mut client).await;
        begin(&mut client, &nonce, 300).await;
        request(&mut client, &[7, 0, 0, 42]).await;
        closed(&mut client).await;
        assert!(running.await.unwrap().is_err());
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn challenge(client: &mut UnixStream) -> [u8; 16] {
        request(client, &[9]).await;
        let response = reply(client).await;
        assert_eq!(response.len(), 17);
        assert_eq!(response[0], 9);
        response[1..].try_into().unwrap()
    }

    async fn begin(client: &mut UnixStream, challenge: &[u8; 16], len: usize) {
        let mut frame = [0u8; 19];
        frame[0] = 6;
        frame[1..17].copy_from_slice(challenge);
        frame[17..].copy_from_slice(&(len as u16).to_be_bytes());
        request(client, &frame).await;
        assert_eq!(reply(client).await, [6]);
    }

    #[tokio::test]
    async fn experimental_maximum_message_has_a_separate_budget_and_one_use_challenge() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (peer, mut client) = pair();
        let running = tokio::spawn(experimental(peer, Retained(Some(session))));
        admit(&mut client).await;
        let nonce = challenge(&mut client).await;
        begin(&mut client, &nonce, 8192).await;
        for offset in (0..8192).step_by(253) {
            let size = (8192 - offset).min(253);
            let mut chunk = zeroize::Zeroizing::new(vec![0u8; 3 + size]);
            chunk[0] = 7;
            chunk[1..3].copy_from_slice(&(offset as u16).to_be_bytes());
            chunk[3..].fill(42);
            request(&mut client, &chunk).await;
            assert_eq!(reply(&mut client).await, [7]);
            if offset == 253 {
                request(&mut client, &[2]).await;
                assert_eq!(reply(&mut client).await, [2]);
            }
        }
        request(&mut client, &[8]).await;
        assert_eq!(reply(&mut client).await, [8]);
        request(&mut client, &[9]).await;
        closed(&mut client).await;
        assert!(running.await.unwrap().is_err());
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn experimental_challenge_is_connection_bound_and_revocation_cancels() {
        let (w1, db1, dir1) = super::super::broker_database::tests::fixture();
        let (w2, db2, dir2) = super::super::broker_database::tests::fixture();
        let s1 = Arc::new(w1.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let s2 = Arc::new(w2.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (p1, mut c1) = pair();
        let (p2, mut c2) = pair();
        let t1 = tokio::spawn(experimental(p1, Retained(Some(s1.clone()))));
        let t2 = tokio::spawn(experimental(p2, Retained(Some(s2))));
        admit(&mut c1).await;
        admit(&mut c2).await;
        let first = challenge(&mut c1).await;
        let second = challenge(&mut c2).await;
        assert_ne!(first, second);
        let mut wrong = [0u8; 19];
        wrong[0] = 6;
        wrong[1..17].copy_from_slice(&first);
        wrong[18] = 1;
        request(&mut c2, &wrong).await;
        closed(&mut c2).await;
        assert!(t2.await.unwrap().is_err());
        begin(&mut c1, &first, 1).await;
        s1.close();
        closed(&mut c1).await;
        assert!(t1.await.unwrap().is_err());
        drop((w1, w2, db1, db2));
        let _ = std::fs::remove_dir_all(dir1);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[tokio::test]
    async fn experimental_absolute_deadline_expires_despite_partial_progress() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (peer, mut client) = pair();
        let running = tokio::spawn(experimental(peer, Retained(Some(session))));
        admit(&mut client).await;
        let nonce = challenge(&mut client).await;
        begin(&mut client, &nonce, 8192).await;
        for index in 0..10 {
            tokio::time::sleep(Duration::from_millis(1800)).await;
            let mut chunk = [42u8; 256];
            chunk[0] = 7;
            chunk[1..3].copy_from_slice(&((index * 253) as u16).to_be_bytes());
            request(&mut client, &chunk).await;
            assert_eq!(reply(&mut client).await, [7]);
        }
        // The socket's per-frame timeout is two seconds; complete a heartbeat
        // near its edge so that the independent 20-second deadline fires first.
        tokio::time::sleep(Duration::from_millis(1000)).await;
        request(&mut client, &[2]).await;
        assert_eq!(reply(&mut client).await, [2]);
        closed(&mut client).await;
        assert!(running.await.unwrap().is_err());
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn control_cross_connection_replay_is_rejected_and_other_connection_survives() {
        let (worker1, db1, dir1) = super::super::broker_database::tests::fixture();
        let (worker2, db2, dir2) = super::super::broker_database::tests::fixture();
        let s1 = Arc::new(worker1.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let s2 = Arc::new(worker2.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (p1, mut c1) = pair();
        let (p2, mut c2) = pair();
        let t1 = tokio::spawn(run(p1, Retained(Some(s1))));
        let t2 = tokio::spawn(run(p2, Retained(Some(s2))));
        admit(&mut c1).await;
        admit(&mut c2).await;
        let id1 = create(&mut c1).await;
        let id2 = create(&mut c2).await;
        assert_ne!(id1, id2);
        let mut confirm = vec![5];
        confirm.extend_from_slice(&id1);
        confirm.extend_from_slice(b"http://example.invalid/login");
        request(&mut c2, &confirm).await;
        closed(&mut c2).await;
        assert!(t2.await.unwrap().is_err());
        request(&mut c1, &[2]).await;
        assert_eq!(reply(&mut c1).await, [2]);
        request(&mut c1, &confirm).await;
        assert_eq!(reply(&mut c1).await, [5]);
        let mut cancel = vec![4];
        cancel.extend_from_slice(&id1);
        request(&mut c1, &cancel).await;
        assert_eq!(reply(&mut c1).await, [4]);
        let _ = create(&mut c1).await;
        drop(c1);
        assert!(t1.await.unwrap().is_err());
        drop(worker1);
        drop(worker2);
        drop(db1);
        drop(db2);
        let _ = std::fs::remove_dir_all(dir1);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[tokio::test]
    async fn control_pending_operation_does_not_block_heartbeat_or_periodic_checks() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let checks = Arc::new(AtomicUsize::new(0));
        let (peer, mut client) = pair();
        let running = tokio::spawn(run(
            peer,
            Observed {
                session: Some(session),
                checks: Arc::clone(&checks),
            },
        ));
        admit(&mut client).await;
        let release = super::super::broker_database::tests::stall(&worker);
        let before = checks.load(Ordering::SeqCst);
        request(&mut client, b"\x03http://example.invalid/login").await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(
            checks.load(Ordering::SeqCst) >= before + 2,
            "periodic checks while control is pending"
        );
        request(&mut client, &[2]).await;
        assert_eq!(reply(&mut client).await, [2]);
        release.send(()).unwrap();
        let warning = reply(&mut client).await;
        assert_eq!(warning[0], 3);
        drop(client);
        assert!(running.await.unwrap().is_err());
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn control_and_heartbeat_make_progress_with_real_serialized_liveness() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let (observe, observed) = tokio::sync::oneshot::channel();
        let authority = TrackReal {
            authority: worker.session().unwrap(),
            session: Some(observe),
        };
        let (peer, mut client) = pair();
        let running = tokio::spawn(run(peer, authority));
        let mut ticket = vec![1];
        ticket.extend_from_slice(&[b'a'; 43]);
        request(&mut client, &ticket).await;
        assert_eq!(reply(&mut client).await, [1]);
        let session = observed.await.unwrap();
        let release = super::super::broker_database::tests::stall(&worker);
        request(&mut client, b"\x03http://example.invalid/login").await;
        timeout(Duration::from_millis(500), async {
            while !session.attempt_is_active() || session.live_requests_in_flight() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("creation holds liveness gate");
        request(&mut client, &[2]).await;
        timeout(Duration::from_millis(500), async {
            while session.live_requests_in_flight() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("heartbeat or periodic liveness waits behind creation");
        release.send(()).unwrap();
        let first = reply(&mut client).await;
        let second = reply(&mut client).await;
        let (warning, heartbeat) = if first == [2] { (second, first) } else { (first, second) };
        assert_eq!(heartbeat, [2]);
        assert_eq!(warning[0], 3);
        assert_eq!(&warning[18..], b"http://example.invalid/login");
        let mut confirm = vec![5];
        confirm.extend_from_slice(&warning[1..17]);
        confirm.extend_from_slice(&warning[18..]);
        request(&mut client, &confirm).await;
        assert_eq!(reply(&mut client).await, [5]);
        drop(client);
        assert!(running.await.unwrap().is_err());
        assert!(!session.attempt_is_active());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn control_revocation_disconnect_and_bad_frames_close_and_release_attempt() {
        for mode in 0..3 {
            let (worker, db, dir) = super::super::broker_database::tests::fixture();
            let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
            let (peer, mut client) = pair();
            let running = tokio::spawn(run(peer, Retained(Some(Arc::clone(&session)))));
            admit(&mut client).await;
            let id = create(&mut client).await;
            assert!(session.attempt_is_active());
            match mode {
                0 => {
                    db.execute("DELETE FROM sessions", []).unwrap();
                    closed(&mut client).await;
                }
                1 => {
                    drop(client);
                }
                _ => {
                    request(&mut client, &[4, 0]).await;
                    closed(&mut client).await;
                }
            }
            assert!(running.await.unwrap().is_err());
            assert!(!session.attempt_is_active());
            assert!(!session.live().await);
            assert!(
                session
                    .attempt("http://example.invalid/login", Duration::from_secs(1))
                    .await
                    .is_none()
            );
            assert_eq!(id.len(), 16);
            drop(session);
            drop(worker);
            drop(db);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn control_disconnect_during_pending_creation_cancels_the_attempt() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (peer, mut client) = pair();
        let running = tokio::spawn(run(peer, Retained(Some(Arc::clone(&session)))));
        admit(&mut client).await;
        let release = super::super::broker_database::tests::stall(&worker);
        request(&mut client, b"\x03http://example.invalid/login").await;
        timeout(Duration::from_millis(500), async {
            while !session.attempt_is_active() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("attempt started");
        request(&mut client, &[2]).await;
        timeout(Duration::from_millis(500), async {
            while session.live_requests_in_flight() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("heartbeat check queued");
        drop(client);
        assert!(timeout(Duration::from_secs(2), running).await.unwrap().unwrap().is_err());
        assert!(!session.attempt_is_active());
        assert!(!session.live().await);
        release.send(()).unwrap();
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn control_revocation_during_pending_creation_closes_without_warning() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let (peer, mut client) = pair();
        let running = tokio::spawn(run(peer, Retained(Some(Arc::clone(&session)))));
        admit(&mut client).await;
        let release = super::super::broker_database::tests::stall(&worker);
        request(&mut client, b"\x03http://example.invalid/login").await;
        timeout(Duration::from_millis(500), async {
            while !session.attempt_is_active() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("attempt started");
        request(&mut client, &[2]).await;
        timeout(Duration::from_millis(500), async {
            while session.live_requests_in_flight() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("heartbeat check queued");
        db.execute("DELETE FROM sessions", []).unwrap();
        release.send(()).unwrap();
        closed(&mut client).await;
        assert!(running.await.unwrap().is_err());
        assert!(!session.attempt_is_active());
        assert!(!session.live().await);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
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
