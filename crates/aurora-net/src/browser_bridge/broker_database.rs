//! Bounded account-side database worker; no listener or bridge access.
//! One long-lived worker is required per broker. Do not replace a stalled
//! worker: SQLite calls cannot be forcibly stopped, and doing so leaks threads.
//! Dropping a request may consume a ticket, but its binding is discarded.
use aurora_account_authority::{Authority, Binding};
use std::{
    io,
    sync::{
        Arc, Mutex,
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
}

/// Connection-specific authority. A binding is opaque and stays account-side.
pub struct SessionAuthority {
    sender: SyncSender<Request>,
    slot: Mutex<Option<OwnedSemaphorePermit>>,
}

impl DatabaseWorker {
    /// Move an already secured account database connection into one worker.
    /// Ownership and lifecycle enforcement are the caller's responsibility.
    pub fn start(mut db: Authority) -> io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(QUEUE_LIMIT);
        thread::Builder::new().name("account-db".into()).spawn(move || {
            while let Ok(request) = receiver.recv() {
                match request {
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
        })
    }

    /// Reject overload rather than queueing unlimited connection tasks.
    pub fn session(&self) -> Option<SessionAuthority> {
        let slot = self.slots.clone().try_acquire_owned().ok()?;
        Some(SessionAuthority {
            sender: self.sender.clone(),
            slot: Mutex::new(Some(slot)),
        })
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
