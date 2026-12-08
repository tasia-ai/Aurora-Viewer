//! Disconnected synchronous account-side database operations, not a broker.
//! Never serialize, log or disclose bindings. Callers must avoid blocking an
//! async runtime and discard results after a deadline: a late commit can consume
//! a ticket, but does not itself create a grant. Busy waits are bounded and
//! late results are discarded, but SQLite execution and commit are not
//! interruptible deadlines; cancellation-safe broker integration is unfinished.
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
const IDLE_SECONDS: i64 = 604_800;
const BUSY_TIMEOUT: Duration = Duration::from_millis(200);
const OPERATION_DEADLINE: Duration = Duration::from_secs(1);

/// Opaque identity restricted to the account-side trust boundary.
pub struct Binding {
    session_hash: String,
    user_id: String,
}
/// Point-in-time database checks, not authorization leases.
pub struct Authority {
    db: Connection,
}
impl Authority {
    /// The caller owns database access and supplies a trusted connection.
    pub fn new(db: Connection) -> rusqlite::Result<Self> {
        require_autocommit(&db)?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Self { db })
    }
    /// Consume even an expired or revoked ticket, as the PHP helper does.
    pub fn redeem(&mut self, ticket: &[u8]) -> rusqlite::Result<Option<Binding>> {
        require_autocommit(&self.db)?;
        let started = Instant::now();
        if ticket.len() != 43 || !ticket.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-') {
            return Ok(None);
        }
        let hash = ticket_hash(ticket);
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let binding = tx.query_row("SELECT t.session_hash, s.user_id FROM bridge_tickets t JOIN sessions s ON s.token_hash = t.session_hash JOIN users u ON u.id = s.user_id WHERE t.ticket_hash = ?1 AND t.created_at <= unixepoch() AND t.expires_at > unixepoch() AND s.expires_at > unixepoch() AND s.seen_at > unixepoch() - ?2", params![hash, IDLE_SECONDS], |row| Ok(Binding { session_hash: row.get(0)?, user_id: row.get(1)? })).optional()?;
        check_deadline(started)?;
        tx.execute("DELETE FROM bridge_tickets WHERE ticket_hash = ?1", [&hash])?;
        check_deadline(started)?;
        tx.commit()?;
        check_deadline(started)?;
        Ok(binding)
    }
    /// Revalidate without refreshing the session; errors must close the caller.
    pub fn live(&self, binding: &Binding) -> rusqlite::Result<bool> {
        require_autocommit(&self.db)?;
        let started = Instant::now();
        if binding.session_hash.len() != 64
            || !binding
                .session_hash
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || binding.user_id.is_empty()
        {
            return Ok(false);
        }
        let live = self.db.query_row("SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ?1 AND s.user_id = ?2 AND s.expires_at > unixepoch() AND s.seen_at > unixepoch() - ?3", params![binding.session_hash, binding.user_id, IDLE_SECONDS], |_| Ok(())).optional()?.is_some();
        check_deadline(started)?;
        Ok(live)
    }
}
fn require_autocommit(db: &Connection) -> rusqlite::Result<()> {
    if db.is_autocommit() {
        Ok(())
    } else {
        Err(rusqlite::Error::InvalidQuery)
    }
}
fn check_deadline(started: Instant) -> rusqlite::Result<()> {
    if started.elapsed() < OPERATION_DEADLINE {
        Ok(())
    } else {
        Err(rusqlite::Error::InvalidQuery)
    }
}
fn ticket_hash(ticket: &[u8]) -> String {
    Sha256::digest(ticket).iter().map(|byte| format!("{byte:02x}")).collect()
}
#[cfg(test)]
mod authority_tests {
    use super::*;
    use std::{
        sync::{Arc, Barrier},
        thread,
    };
    const TICKET: &[u8] = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    fn setup(db: &Connection) {
        // Same columns and constraints as account/store.php schema 3; synthetic
        // values only. PHP migration and cross-process interoperability remain untested.
        db.execute_batch("CREATE TABLE users (id TEXT PRIMARY KEY, username TEXT NOT NULL UNIQUE, display_name TEXT NOT NULL, password_hash TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, profile TEXT NOT NULL DEFAULT '{}', settings TEXT NOT NULL DEFAULT '{}', grids TEXT NOT NULL DEFAULT '[]'); CREATE TABLE sessions (token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, csrf TEXT NOT NULL, created_at INTEGER NOT NULL, seen_at INTEGER NOT NULL, expires_at INTEGER NOT NULL); CREATE TABLE bridge_tickets (ticket_hash TEXT PRIMARY KEY, session_hash TEXT NOT NULL REFERENCES sessions(token_hash) ON DELETE CASCADE, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL); INSERT INTO users (id, username, display_name, password_hash, created_at, updated_at) VALUES ('synthetic', 'synthetic', 'synthetic', 'synthetic', 0, 0);").expect("schema");
        let now: i64 = db.query_row("SELECT unixepoch()", [], |r| r.get(0)).expect("clock");
        db.execute(
            "INSERT INTO sessions (token_hash, user_id, csrf, created_at, expires_at, seen_at) VALUES (?1, 'synthetic', 'synthetic', 0, ?2, ?3)",
            params!["a".repeat(64), now + 100, now],
        )
        .expect("session");
        db.execute(
            "INSERT INTO bridge_tickets VALUES (?1, ?2, ?3, ?4)",
            params![ticket_hash(TICKET), "a".repeat(64), now, now + 30],
        )
        .expect("ticket");
    }
    #[test]
    fn redemption_and_revocation() {
        let db = Connection::open_in_memory().expect("db");
        setup(&db);
        let mut a = Authority::new(db).expect("authority");
        assert!(a.redeem(b"invalid").expect("invalid").is_none());
        let binding = a.redeem(TICKET).expect("redeem").expect("binding");
        assert!(a.live(&binding).expect("live"));
        assert!(a.redeem(TICKET).expect("replay").is_none());
        a.db.execute("DELETE FROM users", []).expect("revoke");
        assert!(!a.live(&binding).expect("revoked"));
    }
    #[test]
    fn binding_revalidation_checks_all_session_fields() {
        for update in [
            "UPDATE sessions SET expires_at = 0",
            "UPDATE sessions SET seen_at = 0",
            "UPDATE sessions SET user_id = 'other'",
            "DELETE FROM sessions",
        ] {
            let db = Connection::open_in_memory().expect("db");
            setup(&db);
            let mut authority = Authority::new(db).expect("authority");
            let binding = authority.redeem(TICKET).expect("redeem").expect("binding");
            authority.db.execute("INSERT INTO users (id, username, display_name, password_hash, created_at, updated_at) VALUES ('other', 'other', 'other', 'synthetic', 0, 0)", []).expect("second synthetic user");
            authority.db.execute(update, []).expect("mutation");
            assert!(!authority.live(&binding).expect("revocation"));
        }
    }
    #[test]
    fn expired_idle_and_future_tickets_are_consumed() {
        for update in [
            "UPDATE sessions SET expires_at = 0",
            "UPDATE sessions SET seen_at = 0",
            "DELETE FROM users",
            "UPDATE bridge_tickets SET expires_at = 0",
            "UPDATE bridge_tickets SET created_at = 9223372036854775807",
        ] {
            let db = Connection::open_in_memory().expect("db");
            setup(&db);
            db.execute(update, []).expect("mutation");
            let mut a = Authority::new(db).expect("authority");
            assert!(a.redeem(TICKET).expect("redeem").is_none());
            let count: i64 =
                a.db.query_row("SELECT count(*) FROM bridge_tickets", [], |r| r.get(0))
                    .expect("count");
            assert_eq!(count, 0);
        }
    }
    #[test]
    fn concurrent_redemption_has_one_winner() {
        let dir = temp_dir();
        let path = dir.join("synthetic.sqlite");
        let db = Connection::open(&path).expect("db");
        setup(&db);
        drop(db);
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                thread::spawn(move || {
                    let db = Connection::open(path).expect("db");
                    barrier.wait();
                    Authority::new(db).expect("authority").redeem(TICKET).expect("redeem").is_some()
                })
            })
            .collect();
        let winners = threads.into_iter().map(|t| t.join().expect("thread")).filter(|v| *v).count();
        assert_eq!(winners, 1);
        std::fs::remove_file(path).expect("cleanup");
        std::fs::remove_dir(dir).expect("cleanup directory");
    }
    fn temp_dir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "aurora-authority-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("temporary directory: {e}"),
            }
        }
    }

    #[test]
    fn rejects_open_transactions_even_for_invalid_inputs() {
        let db = Connection::open_in_memory().expect("db");
        db.execute_batch("BEGIN").expect("begin");
        assert!(Authority::new(db).is_err());
        let db = Connection::open_in_memory().expect("db");
        setup(&db);
        let mut a = Authority::new(db).expect("authority");
        let binding = a.redeem(TICKET).expect("redeem").expect("binding");
        a.db.execute_batch("BEGIN").expect("begin");
        assert!(a.live(&binding).is_err());
        assert!(a.redeem(b"invalid").is_err());
    }

    #[test]
    fn wal_revocation_is_not_hidden_by_a_stale_snapshot() {
        let dir = temp_dir();
        let path = dir.join("synthetic.sqlite");
        let db = Connection::open(&path).expect("db");
        db.execute_batch("PRAGMA journal_mode=WAL").expect("wal");
        setup(&db);
        let mut a = Authority::new(db).expect("authority");
        let binding = a.redeem(TICKET).expect("redeem").expect("binding");
        assert!(a.live(&binding).expect("live"));
        let other = Connection::open(&path).expect("other");
        other.execute("DELETE FROM sessions", []).expect("revoke");
        assert!(!a.live(&binding).expect("revalidation"));
        drop(other);
        drop(a);
        std::fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn lock_contention_fails_closed_with_bounded_busy_wait() {
        let dir = temp_dir();
        let path = dir.join("synthetic.sqlite");
        let db = Connection::open(&path).expect("db");
        setup(&db);
        db.execute_batch("BEGIN IMMEDIATE").expect("lock");
        let other = Connection::open(&path).expect("other");
        other.busy_timeout(Duration::from_secs(30)).expect("previous timeout");
        let mut a = Authority::new(other).expect("authority");
        let start = Instant::now();
        assert!(a.redeem(TICKET).is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
        db.execute_batch("ROLLBACK").expect("unlock");
        assert!(a.redeem(TICKET).expect("retry").is_some());
        drop(a);
        drop(db);
        std::fs::remove_dir_all(dir).expect("cleanup");
    }
}
