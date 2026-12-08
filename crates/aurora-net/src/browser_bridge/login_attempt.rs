//! Account-bound, in-memory login authorization; this is not an egress permit.
//! The broker connection owns its database slot and opaque redeemed binding.
//! An attempt borrows that session, so it cannot outlive or migrate between
//! connections. Dropping either discards warning and consent. The caller must
//! still enforce revocation throughout any future network operation. Warning
//! and confirmation are caller assertions, not authenticated user actions.
//! `consume` returns only a point-in-time boolean, never egress authority.
//! The broker uses this handle for heartbeat liveness only; attempts must not
//! authorize transport until an authenticated UI/action path, egress policy
//! and in-flight revocation exist.

use super::broker_database::SessionAuthority;
use aurora_account_authority::Binding;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_URI: usize = 4096;
const MAX_LIFETIME: Duration = Duration::from_secs(30);

pub struct BoundSession {
    authority: SessionAuthority,
    binding: Arc<Binding>,
    deadline: Instant,
    correlation: uuid::Uuid,
    attempt_active: AtomicBool,
    closed: AtomicBool,
    live_active: AtomicBool,
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(super) struct Correlation {
    session: uuid::Uuid,
    attempt: uuid::Uuid,
}

pub(super) struct Attempt<'a> {
    session: &'a BoundSession,
    _slot: AttemptSlot<'a>,
    uri: reqwest::Url,
    expires: Instant,
    id: Correlation,
    state: ConsentState,
}

// One pending attempt per connection, including while its creation is awaiting
// the database. Dropping a cancelled future or attempt releases the slot.
struct AttemptSlot<'a>(&'a AtomicBool);

impl Drop for AttemptSlot<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct LiveCheck<'a> {
    session: &'a BoundSession,
    completed: bool,
}

impl Drop for LiveCheck<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.session.close();
        }
        self.session.live_active.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConsentState {
    Fresh,
    WarningPresented,
    Approved,
    Rejected,
}

fn canonical(input: &str) -> Option<reqwest::Url> {
    if input.len() > MAX_URI {
        return None;
    }
    let uri = reqwest::Url::parse(input).ok()?;
    if !matches!(uri.scheme(), "http" | "https")
        || uri.host_str().is_none()
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || uri.port() == Some(0)
        || uri.as_str().len() > MAX_URI
    {
        return None;
    }
    Some(uri)
}

impl BoundSession {
    pub(super) async fn from_redeemed(authority: SessionAuthority, binding: Arc<Binding>) -> Option<Self> {
        let deadline = Instant::now().checked_add(MAX_LIFETIME)?;
        if Instant::now() >= deadline || !authority.live_inner(&binding).await || Instant::now() >= deadline {
            return None;
        }
        Some(Self {
            authority,
            binding,
            deadline,
            correlation: uuid::Uuid::new_v4(),
            attempt_active: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            live_active: AtomicBool::new(false),
        })
    }

    pub(super) async fn live(&self) -> bool {
        if self
            .live_active
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.close();
            return false;
        }
        let mut check = LiveCheck {
            session: self,
            completed: false,
        };
        let live = !self.closed.load(Ordering::Acquire)
            && Instant::now() < self.deadline
            && self.authority.live_inner(&self.binding).await
            && Instant::now() < self.deadline
            && !self.closed.load(Ordering::Acquire);
        check.completed = live;
        live
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.authority.close();
    }

    pub(super) async fn attempt(&self, input: &str, lifetime: Duration) -> Option<Attempt<'_>> {
        if lifetime.is_zero() || lifetime > MAX_LIFETIME {
            return None;
        }
        let uri = canonical(input)?;
        self.attempt_active
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        let slot = AttemptSlot(&self.attempt_active);
        let expires = Instant::now().checked_add(lifetime)?.min(self.deadline);
        let id = Correlation {
            session: self.correlation,
            attempt: uuid::Uuid::new_v4(),
        };
        if !self.live().await || Instant::now() >= expires {
            return None;
        }
        Some(Attempt {
            session: self,
            _slot: slot,
            uri,
            expires,
            id,
            state: ConsentState::Fresh,
        })
    }
}

impl Attempt<'_> {
    /// Returns the canonical destination that must be displayed in the warning.
    pub(super) async fn warning(&mut self) -> Option<&str> {
        if self.state != ConsentState::Fresh {
            return None;
        }
        // Cancellation or failed liveness must not leave a reusable warning.
        self.state = ConsentState::Rejected;
        if self.uri.scheme() != "http" || Instant::now() >= self.expires || !self.session.live().await || Instant::now() >= self.expires {
            return None;
        }
        self.state = ConsentState::WarningPresented;
        Some(self.uri.as_str())
    }

    /// An assertion by the caller, not proof of an authenticated user action.
    pub(super) async fn confirm(&mut self, id: Correlation, displayed_uri: &str) -> bool {
        let prior = std::mem::replace(&mut self.state, ConsentState::Rejected);
        if prior != ConsentState::WarningPresented
            || id != self.id
            || displayed_uri != self.uri.as_str()
            || Instant::now() >= self.expires
            || !self.session.live().await
            || Instant::now() >= self.expires
        {
            return false;
        }
        self.state = ConsentState::Approved;
        true
    }

    pub(super) fn id(&self) -> Correlation {
        self.id
    }

    /// One-shot validation only, not permission to open a socket.
    pub(super) async fn consume(self, input: &str) -> bool {
        if self.state == ConsentState::Rejected
            || Instant::now() >= self.expires
            || canonical(input).as_ref() != Some(&self.uri)
            || (self.uri.scheme() == "http" && self.state != ConsentState::Approved)
        {
            return false;
        }
        self.session.live().await && Instant::now() < self.expires
    }
}

#[cfg(test)]
mod tests {
    use super::super::broker_database::tests::fixture;
    use super::*;

    #[tokio::test]
    async fn redeemed_connection_owns_slot_and_attempts_without_redeeming_again() {
        let (worker, db, dir) = fixture();
        let mut authority = worker.session().unwrap();
        let connection = authority.redeem_bound(&[b'a'; 43]).await.unwrap();
        // The transferred authority no longer owns a slot and cannot redeem.
        assert!(authority.redeem_bound(&[b'a'; 43]).await.is_none());
        let mut retry = worker.session().unwrap();
        assert!(retry.redeem_bound(&[b'a'; 43]).await.is_none());
        drop(retry);

        let uri = "http://example.invalid/login";
        {
            let mut attempt = connection.attempt(uri, Duration::from_secs(2)).await.unwrap();
            assert!(attempt.warning().await.is_some());
            // A shared borrow permits heartbeat checks, but cannot outlive
            // the connection or transfer to a different connection.
        }
        let mut next = connection.attempt(uri, Duration::from_secs(2)).await.unwrap();
        let id = next.id();
        assert!(next.warning().await.is_some());
        assert!(next.confirm(id, uri).await);
        assert!(next.consume(uri).await);

        let slots: Vec<_> = (0..31).map(|_| worker.session().unwrap()).collect();
        assert!(worker.session().is_none());
        drop(connection);
        assert!(worker.session().is_some());
        drop(slots);
        drop(authority);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn bound_attempts_require_matching_warning_and_explicit_consent() {
        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let mut a = session
            .attempt("http://EXAMPLE.invalid:80/login?q=1", Duration::from_secs(2))
            .await
            .unwrap();
        let id = a.id();
        assert_eq!(a.warning().await, Some("http://example.invalid/login?q=1"));
        assert!(a.confirm(id, "http://example.invalid/login?q=1").await);
        assert!(a.warning().await.is_none());
        assert!(a.consume("http://example.invalid/login?q=1").await);
        let mut a = session
            .attempt("http://example.invalid/login?q=1", Duration::from_secs(2))
            .await
            .unwrap();
        let a_id = a.id();
        assert!(a.warning().await.is_some());
        assert!(
            !a.confirm(
                Correlation {
                    session: a_id.session,
                    attempt: uuid::Uuid::new_v4()
                },
                "http://example.invalid/login?q=1"
            )
            .await
        );
        assert!(a.warning().await.is_none());
        assert!(!a.confirm(a_id, "http://example.invalid/login?q=1").await);
        assert!(!a.consume("http://example.invalid/login?q=1").await);
        let b = session
            .attempt("http://example.invalid/login?q=1", Duration::from_secs(2))
            .await
            .unwrap();
        assert_ne!(id, b.id());
        assert!(!b.consume("http://example.invalid/login?q=1").await);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn cross_session_and_stale_confirmations_do_not_transfer() {
        let (worker1, db1, dir1) = fixture();
        let (worker2, db2, dir2) = fixture();
        let s1 = worker1.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let s2 = worker2.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "http://example.invalid/login";
        let mut a = s1.attempt(uri, Duration::from_secs(2)).await.unwrap();
        let old = a.id();
        assert!(a.warning().await.is_some());
        let mut b = s2.attempt(uri, Duration::from_secs(2)).await.unwrap();
        let other = b.id();
        assert_ne!(old.session, other.session);
        assert!(b.warning().await.is_some());
        assert!(!b.confirm(old, uri).await);
        assert!(!b.confirm(other, uri).await);
        assert!(!b.consume(uri).await);
        assert!(a.confirm(old, uri).await);
        assert!(a.consume(uri).await);
        let mut next = s1.attempt(uri, Duration::from_secs(2)).await.unwrap();
        assert_eq!(next.id().session, old.session);
        assert_ne!(next.id().attempt, old.attempt);
        assert!(next.warning().await.is_some());
        assert!(!next.confirm(old, uri).await);
        let current = next.id();
        assert!(!next.confirm(current, uri).await);
        assert!(!next.consume(uri).await);
        let mut replay = s1.attempt(uri, Duration::from_secs(2)).await.unwrap();
        let current = replay.id();
        assert!(replay.warning().await.is_some());
        assert!(replay.confirm(current, uri).await);
        assert!(replay.warning().await.is_none());
        assert!(!replay.confirm(current, uri).await);
        assert!(!replay.consume(uri).await);
        drop(s1);
        drop(s2);
        drop(worker1);
        drop(worker2);
        drop(db1);
        drop(db2);
        let _ = std::fs::remove_dir_all(dir1);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[tokio::test]
    async fn cancelled_confirmation_consumes_the_warning() {
        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "http://example.invalid/login";
        let mut attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert!(attempt.warning().await.is_some());
        let release = super::super::broker_database::tests::stall(&worker);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), attempt.confirm(id, uri))
                .await
                .is_err()
        );
        release.send(()).unwrap();
        assert!(attempt.warning().await.is_none());
        assert!(!attempt.confirm(id, uri).await);
        assert!(!attempt.consume(uri).await);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn rejected_https_attempt_is_terminal() {
        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "https://example.invalid/login";
        let mut attempt = session.attempt(uri, Duration::from_secs(2)).await.unwrap();
        assert!(attempt.warning().await.is_none());
        assert!(!attempt.consume(uri).await);
        let attempt = session.attempt(uri, Duration::from_secs(2)).await.unwrap();
        assert!(attempt.consume(uri).await);
        let mut attempt = session.attempt(uri, Duration::from_secs(2)).await.unwrap();
        let id = attempt.id();
        assert!(!attempt.confirm(id, uri).await);
        assert!(!attempt.consume(uri).await);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn exact_uri_expiry_limits_and_revocation_fail_closed() {
        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        assert!(
            session
                .attempt("https://user@example.invalid/", Duration::from_secs(1))
                .await
                .is_none()
        );
        assert!(
            session
                .attempt(&format!("https://example.invalid/{}", "a".repeat(MAX_URI)), Duration::from_secs(1))
                .await
                .is_none()
        );
        assert!(session.attempt("https://example.invalid/", Duration::ZERO).await.is_none());
        let a = session
            .attempt("https://example.invalid/a?x=1", Duration::from_secs(1))
            .await
            .unwrap();
        assert!(!a.consume("https://example.invalid/a?x=2").await);
        let mut a = session.attempt("https://example.invalid/", Duration::from_secs(1)).await.unwrap();
        a.expires = Instant::now();
        assert!(!a.consume("https://example.invalid/").await);
        let a = session.attempt("https://example.invalid/", Duration::from_secs(1)).await.unwrap();
        db.execute("DELETE FROM sessions", []).unwrap();
        assert!(!a.consume("https://example.invalid/").await);
        assert!(session.attempt("https://example.invalid/", Duration::from_secs(1)).await.is_none());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn pending_warning_allows_liveness_checks_and_revocation_fails_closed() {
        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "http://example.invalid/login";
        let mut attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert_eq!(attempt.warning().await, Some(uri));
        assert!(session.live().await);
        assert!(session.attempt(uri, Duration::from_secs(1)).await.is_none());
        db.execute("DELETE FROM sessions", []).unwrap();
        assert!(!session.live().await);
        assert!(!attempt.confirm(id, uri).await);
        assert!(!attempt.consume(uri).await);
        assert!(session.attempt(uri, Duration::from_secs(1)).await.is_none());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn cancelled_liveness_check_permanently_closes_pending_warning() {
        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "http://example.invalid/login";
        let mut attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert_eq!(attempt.warning().await, Some(uri));
        let release = super::super::broker_database::tests::stall(&worker);
        assert!(tokio::time::timeout(Duration::from_millis(30), session.live()).await.is_err());
        release.send(()).unwrap();
        assert!(!session.live().await);
        assert!(!attempt.confirm(id, uri).await);
        assert!(!attempt.consume(uri).await);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn concurrent_liveness_checks_fail_closed_without_queueing_more_work() {
        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let release = super::super::broker_database::tests::stall(&worker);
        let first = session.live();
        let second = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(!session.live().await);
            release.send(()).unwrap();
        };
        let (live, ()) = tokio::join!(first, second);
        assert!(!live);
        assert!(!session.live().await);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn connection_cancellation_drops_pending_warning_and_releases_slot() {
        use tokio::{io::AsyncReadExt, net::UnixStream};

        let (worker, db, dir) = fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "http://example.invalid/login";
        let (mut connection, remote) = UnixStream::pair().unwrap();
        let (ready, waiting) = tokio::sync::oneshot::channel();
        let pending = async {
            let mut attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
            let id = attempt.id();
            assert_eq!(attempt.warning().await, Some(uri));
            ready.send(id).unwrap();
            let mut byte = [0];
            // No UI action arrives; EOF cancels the owning attempt.
            assert_eq!(connection.read(&mut byte).await.unwrap(), 0);
        };
        let cancel = async {
            let id = waiting.await.unwrap();
            assert!(session.live().await);
            assert!(session.attempt(uri, Duration::from_secs(1)).await.is_none());
            drop(remote);
            id
        };
        let ((), stale) = tokio::join!(pending, cancel);
        let mut next = session.attempt(uri, Duration::from_secs(1)).await.unwrap();
        assert!(next.warning().await.is_some());
        assert!(!next.confirm(stale, uri).await);
        assert!(!next.consume(uri).await);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
