//! Bounded account-side database worker; no listener or bridge access.
//! One long-lived worker is required per broker. Do not replace a stalled
//! worker: SQLite calls cannot be forcibly stopped, and doing so leaks threads.
//! Dropping a request may consume a ticket, but its binding is discarded.
use aurora_account_authority::{Authority, Binding};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

const QUEUE_LIMIT: usize = 32;
const SESSION_LIMIT: usize = 32;
const REQUEST_LIMIT: Duration = Duration::from_secs(1);

enum Request {
    #[cfg(test)]
    Panic,
    #[cfg(test)]
    Stall {
        started: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    },
    Redeem {
        ticket: [u8; 43],
        until: Instant,
        reply: oneshot::Sender<Option<Arc<Binding>>>,
    },
    Live {
        binding: Arc<Binding>,
        until: Instant,
        reply: oneshot::Sender<bool>,
    },
}

/// One shared worker and a cap on all admitted or pending sessions.
pub struct DatabaseWorker {
    sender: SyncSender<Request>,
    slots: Arc<Semaphore>,
    stopping: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    #[cfg(target_os = "linux")]
    exited: Option<oneshot::Receiver<()>>,
}

/// Connection-specific authority. A binding is opaque and stays account-side.
pub struct SessionAuthority {
    sender: SyncSender<Request>,
    slot: Mutex<Option<OwnedSemaphorePermit>>,
}

impl DatabaseWorker {
    /// Move an already secured account database connection into one worker.
    /// The caller must explicitly call `shutdown` to prove that it has exited.
    /// This does not establish exclusive database or epoch ownership.
    pub fn start(mut db: Authority) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_LIMIT);
        let stopping = Arc::new(AtomicBool::new(false));
        let worker_stopping = stopping.clone();
        #[cfg(target_os = "linux")]
        let (exit_signal, exited) = oneshot::channel::<()>();
        let thread = thread::Builder::new().name("account-db".into()).spawn(move || {
            // Dropping the sender also notifies the listener during unwinding.
            #[cfg(target_os = "linux")]
            let _exit_signal = exit_signal;
            while !worker_stopping.load(Ordering::Acquire) {
                let request = match receiver.recv_timeout(Duration::from_millis(50)) {
                    Ok(request) => request,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if worker_stopping.load(Ordering::Acquire) {
                    break;
                }
                match request {
                    #[cfg(test)]
                    Request::Panic => panic!("synthetic worker failure"),
                    #[cfg(test)]
                    Request::Stall { started, release } => {
                        let _ = started.send(());
                        let _ = release.recv();
                    }
                    Request::Redeem { ticket, until, reply } => {
                        if reply.is_closed() || Instant::now() >= until {
                            continue;
                        }
                        let binding = db.redeem(&ticket).ok().flatten().map(Arc::new);
                        if Instant::now() < until {
                            let _ = reply.send(binding);
                        }
                    }
                    Request::Live { binding, until, reply } => {
                        if reply.is_closed() || Instant::now() >= until {
                            continue;
                        }
                        let live = db.live(&binding).unwrap_or(false);
                        if Instant::now() < until {
                            let _ = reply.send(live);
                        }
                    }
                }
            }
        })?;
        Ok(Self {
            sender,
            slots: Arc::new(Semaphore::new(SESSION_LIMIT)),
            stopping,
            thread: Some(thread),
            #[cfg(target_os = "linux")]
            exited: Some(exited),
        })
    }

    /// The listener takes this before admitting any sessions. Completion means
    /// the worker has exited or is unwinding, never that it is safe to replace.
    #[cfg(target_os = "linux")]
    pub(super) fn take_exit_notification(&mut self) -> Option<oneshot::Receiver<()>> {
        self.exited.take()
    }

    /// Reject overload rather than queueing unlimited connection tasks.
    pub fn session(&self) -> Option<SessionAuthority> {
        if self.stopping.load(Ordering::Acquire) {
            return None;
        }
        let slot = self.slots.clone().try_acquire_owned().ok()?;
        Some(SessionAuthority {
            sender: self.sender.clone(),
            slot: Mutex::new(Some(slot)),
        })
    }

    /// Request shutdown and join the database thread. Queued work is discarded
    /// once the worker observes shutdown; a request racing that observation
    /// may still run and commit. This blocks indefinitely if SQLite stalls; do
    /// not call it on an async runtime thread. Success proves the thread exited.
    pub fn shutdown(mut self) -> io::Result<()> {
        self.stopping.store(true, Ordering::Release);
        match self.thread.take() {
            Some(thread) => thread.join().map_err(|_| io::Error::other("database worker panicked")),
            None => Err(io::Error::other("database worker already joined")),
        }
    }
}

impl Drop for DatabaseWorker {
    fn drop(&mut self) {
        // Drop is deliberately nonblocking. The thread retains its connection
        // until any in-flight call finishes; dropping is not proof of exit.
        self.stopping.store(true, Ordering::Release);
    }
}

impl SessionAuthority {
    /// Transfer the slot and redeemed binding together to the connection.
    pub(super) async fn redeem_bound(&mut self, ticket: &[u8]) -> Option<super::login_attempt::BoundSession> {
        let binding = self.redeem_inner(ticket).await?;
        let authority = Self {
            sender: self.sender.clone(),
            slot: Mutex::new(Some(self.slot.get_mut().ok()?.take()?)),
        };
        super::login_attempt::BoundSession::from_redeemed(authority, binding).await
    }

    pub(super) async fn redeem_inner(&mut self, ticket: &[u8]) -> Option<Arc<Binding>> {
        if self.slot.lock().ok()?.is_none() {
            return None;
        }
        let ticket: [u8; 43] = ticket.try_into().ok()?;
        let (reply, result) = oneshot::channel();
        let until = Instant::now().checked_add(REQUEST_LIMIT)?;
        self.sender.try_send(Request::Redeem { ticket, until, reply }).ok()?;
        match tokio::time::timeout_at(tokio::time::Instant::from_std(until), result).await {
            Ok(Ok(value)) if Instant::now() < until => value,
            _ => None,
        }
    }
    pub(super) async fn live_inner(&self, binding: &Arc<Binding>) -> bool {
        if !self.slot.lock().is_ok_and(|slot| slot.is_some()) {
            return false;
        }
        let (reply, result) = oneshot::channel();
        let Some(until) = Instant::now().checked_add(REQUEST_LIMIT) else {
            return false;
        };
        if self
            .sender
            .try_send(Request::Live {
                binding: binding.clone(),
                until,
                reply,
            })
            .is_err()
        {
            return false;
        }
        matches!(tokio::time::timeout_at(tokio::time::Instant::from_std(until), result).await, Ok(Ok(true)) if Instant::now() < until)
    }

    pub(super) fn close(&self) {
        match self.slot.lock() {
            Ok(mut slot) => drop(slot.take()),
            Err(poisoned) => drop(poisoned.into_inner().take()),
        }
    }
}

#[cfg(target_os = "linux")]
impl super::broker_session::Authority for SessionAuthority {
    type Session = super::login_attempt::BoundSession;
    async fn redeem(&mut self, ticket: &[u8]) -> Option<Self::Session> {
        self.redeem_bound(ticket).await
    }
    async fn live(&mut self, session: &Self::Session) -> bool {
        session.live().await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rusqlite::{Connection, params};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub(crate) fn fixture() -> (DatabaseWorker, Connection, std::path::PathBuf) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = loop {
            let p = std::env::temp_dir().join(format!("broker-db-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match std::fs::create_dir(&p) {
                Ok(()) => break p,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture: {e}"),
            }
        };
        let path = dir.join("test.sqlite");
        let db = Connection::open(&path).expect("database");
        db.execute_batch("CREATE TABLE users(id TEXT PRIMARY KEY); CREATE TABLE sessions(token_hash TEXT PRIMARY KEY,user_id TEXT,expires_at INTEGER,seen_at INTEGER); CREATE TABLE bridge_tickets(ticket_hash TEXT PRIMARY KEY,session_hash TEXT,created_at INTEGER,expires_at INTEGER); INSERT INTO users VALUES('synthetic');").expect("schema");
        // SHA-256 of exactly 43 ASCII 'a' bytes, generated by SQLite fixture setup.
        use sha2::{Digest, Sha256};
        let hash: String = Sha256::digest([b'a'; 43]).iter().map(|b| format!("{b:02x}")).collect();
        db.execute(
            "INSERT INTO sessions VALUES (?1,'synthetic',unixepoch()+60,unixepoch())",
            ["a".repeat(64)],
        )
        .expect("session");
        db.execute(
            "INSERT INTO bridge_tickets VALUES (?1,?2,unixepoch(),unixepoch()+30)",
            params![hash, "a".repeat(64)],
        )
        .expect("ticket");
        let other = Connection::open(&path).expect("second connection");
        (
            DatabaseWorker::start(Authority::new(db).expect("authority")).expect("worker"),
            other,
            dir,
        )
    }

    pub(crate) fn stall(worker: &DatabaseWorker) -> mpsc::Sender<()> {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(
            worker
                .sender
                .try_send(Request::Stall {
                    started: started_tx,
                    release: release_rx
                })
                .is_ok()
        );
        started_rx.recv_timeout(Duration::from_secs(2)).expect("worker stalled");
        release_tx
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn panic_worker(worker: &DatabaseWorker) {
        assert!(worker.sender.try_send(Request::Panic).is_ok());
    }

    #[test]
    fn shutdown_waits_for_stalled_worker_and_discards_queued_work() {
        let (worker, db, dir) = fixture();
        let release = stall(&worker);
        let (reply, result) = oneshot::channel();
        assert!(
            worker
                .sender
                .try_send(Request::Redeem {
                    ticket: [b'a'; 43],
                    until: Instant::now() + Duration::from_secs(30),
                    reply,
                })
                .is_ok()
        );
        let stopping = worker.stopping.clone();
        let (done, finished) = mpsc::channel();
        let joiner = thread::spawn(move || {
            let _ = done.send(worker.shutdown());
        });
        while !stopping.load(Ordering::Acquire) {
            thread::yield_now();
        }
        assert!(finished.recv_timeout(Duration::from_millis(100)).is_err());
        release.send(()).expect("release stalled worker");
        assert!(finished.recv_timeout(Duration::from_secs(2)).expect("shutdown finished").is_ok());
        joiner.join().expect("join shutdown");
        assert!(result.blocking_recv().is_err());
        let count: i64 = db
            .query_row("SELECT count(*) FROM bridge_tickets", [], |row| row.get(0))
            .expect("ticket count");
        assert_eq!(count, 1);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn drop_requests_stop_even_with_live_session_sender() {
        let (worker, db, dir) = fixture();
        let release = stall(&worker);
        let session = worker.session().expect("session");
        let stopping = worker.stopping.clone();
        let thread = worker.thread.as_ref().expect("thread").thread().id();
        drop(worker);
        assert!(stopping.load(Ordering::Acquire));
        release.send(()).expect("release stalled worker");
        // The outstanding session sender cannot keep the worker alive.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let (reply, _result) = oneshot::channel();
            match session.sender.try_send(Request::Redeem {
                ticket: [b'a'; 43],
                until: deadline,
                reply,
            }) {
                Err(mpsc::TrySendError::Disconnected(_)) => break,
                _ if Instant::now() < deadline => thread::yield_now(),
                _ => panic!("worker {thread:?} did not stop"),
            }
        }
        drop(session);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shutdown_reports_worker_panic() {
        let (worker, db, dir) = fixture();
        assert!(worker.sender.try_send(Request::Panic).is_ok());
        // Wait for the worker to fail before requesting shutdown.
        while !worker.thread.as_ref().expect("thread").is_finished() {
            thread::yield_now();
        }
        assert!(worker.shutdown().is_err());
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn database_worker_redeems_once_and_observes_revocation() {
        let (worker, db, dir) = fixture();
        let mut a = worker.session().expect("slot");
        let binding = a.redeem_inner(&[b'a'; 43]).await.expect("binding");
        assert!(a.live_inner(&binding).await);
        assert!(a.redeem_inner(&[b'a'; 43]).await.is_none());
        db.execute("DELETE FROM sessions", []).expect("revoke");
        assert!(!a.live_inner(&binding).await);
        drop(a);
        drop(worker);
        drop(db);
        // The worker may still be dropping its connection on Windows.
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn database_worker_cancels_queued_requests_and_caps_sessions() {
        let (worker, db, dir) = fixture();
        let mut sessions = Vec::new();
        for _ in 0..SESSION_LIMIT {
            sessions.push(worker.session().expect("slot"));
        }
        assert!(worker.session().is_none());
        drop(sessions.pop());
        assert!(worker.session().is_some());
        let (reply, result) = oneshot::channel();
        drop(result);
        assert!(
            worker
                .sender
                .try_send(Request::Redeem {
                    ticket: [b'a'; 43],
                    until: Instant::now() + REQUEST_LIMIT,
                    reply
                })
                .is_ok()
        );
        let mut a = sessions.pop().expect("slot");
        assert!(a.redeem_inner(&[b'a'; 43]).await.is_some());
        drop(sessions);
        drop(a);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
