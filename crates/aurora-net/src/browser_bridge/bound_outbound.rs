//! Disconnected session-bound seam. It does not authenticate HTTP consent.
//!
//! The transport still denies production dispatch independently. A successful
//! liveness check is a snapshot: revocation may race dispatch or delivery.
//! Dropping a request cannot undo bytes already sent or server-side effects.

use super::login_attempt::TransportDescriptor;
use aurora_proxy::pinned_outbound::{self, Failure};
use std::{
    future::Future,
    time::{Duration, Instant},
};

const REVALIDATE_INTERVAL: Duration = Duration::from_secs(1);

// Keep debug-capable builds closed even if a runtime filter happens to be low.
// This only checks the log facade; it is not proof about tracing subscribers.
fn logging_safe() -> bool {
    log::STATIC_MAX_LEVEL < log::LevelFilter::Debug
}

pub(super) async fn post<F>(descriptor: TransportDescriptor<'_>, body: Vec<u8>, cancel: F) -> Result<Vec<u8>, Failure>
where
    F: Future<Output = ()>,
{
    if !logging_safe() {
        return Err(Failure::Denied);
    }
    run(descriptor, body, cancel, |url, body| async move {
        pinned_outbound::post(url.as_str(), None, body, std::future::pending()).await
    })
    .await
}

// Injection is private and used by tests only; the production caller above
// always selects pinned_outbound. Moving the descriptor retains its sole slot.
async fn run<F, T, Fut>(descriptor: TransportDescriptor<'_>, body: Vec<u8>, cancel: F, transport: T) -> Result<Vec<u8>, Failure>
where
    F: Future<Output = ()>,
    T: FnOnce(reqwest::Url, Vec<u8>) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, Failure>>,
{
    let (url, guard) = descriptor.split();
    if url.scheme() != "https" || guard.session.is_closed() || Instant::now() >= guard.expires {
        return Err(Failure::Denied);
    }
    let work = async {
        if !guard.session.live().await || Instant::now() >= guard.expires {
            return Err(Failure::Denied);
        }
        let request = transport(url, body);
        tokio::pin!(request);
        let mut revalidate = tokio::time::interval(REVALIDATE_INTERVAL);
        revalidate.tick().await;
        let response = loop {
            tokio::select! {
                biased;
                _ = revalidate.tick() => {
                    if !guard.session.live().await {
                        guard.session.close();
                        return Err(Failure::Cancelled);
                    }
                }
                result = &mut request => break result?,
            }
        };
        if !guard.session.live().await || guard.session.is_closed() || Instant::now() >= guard.expires {
            return Err(Failure::Cancelled);
        }
        Ok(response)
    };
    tokio::select! {
        biased;
        _ = cancel => Err(Failure::Cancelled),
        _ = guard.session.cancelled() => Err(Failure::Cancelled),
        result = tokio::time::timeout_at(guard.expires.into(), work) =>
            if Instant::now() >= guard.expires {
                guard.session.close();
                Err(Failure::Cancelled)
            } else if guard.session.is_closed() {
                Err(Failure::Cancelled)
            } else {
                result.unwrap_or(Err(Failure::Cancelled))
            },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    #[tokio::test]
    async fn publicly_unconnected_transport_is_denied_even_for_a_live_session() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let descriptor = session
            .attempt("https://fixture.invalid./login", Duration::from_secs(5))
            .await
            .unwrap()
            .into_transport()
            .unwrap();
        assert_eq!(post(descriptor, Vec::new(), std::future::pending()).await, Err(Failure::Denied));
        assert!(!session.attempt_is_active());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn session_close_cancels_an_in_flight_injected_transport() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let descriptor = session
            .attempt("https://fixture.invalid/", Duration::from_secs(5))
            .await
            .unwrap()
            .into_transport()
            .unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let request = run(descriptor, Vec::new(), std::future::pending(), |_, _| async {
            let _ = started.send(());
            std::future::pending().await
        });
        let close = async {
            ready.await.unwrap();
            session.close();
        };
        let (result, ()) = tokio::join!(request, close);
        assert_eq!(result, Err(Failure::Cancelled));
        assert!(!session.attempt_is_active());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn started_request_cancellation_and_expiry_release_attempt_slots() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "https://fixture.invalid/";
        for expire in [false, true] {
            let lifetime = if expire {
                Duration::from_millis(200)
            } else {
                Duration::from_secs(5)
            };
            let descriptor = session.attempt(uri, lifetime).await.unwrap().into_transport().unwrap();
            let (started, ready) = tokio::sync::oneshot::channel();
            let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
            let request = run(
                descriptor,
                Vec::new(),
                async {
                    let _ = cancelled.await;
                },
                |_, _| async {
                    let _ = started.send(());
                    std::future::pending().await
                },
            );
            let control = async {
                ready.await.unwrap();
                if expire {
                    std::future::pending::<()>().await;
                } else {
                    cancel.send(()).unwrap();
                    std::future::pending::<()>().await;
                }
            };
            tokio::pin!(control);
            let result = tokio::select! {
                result = request => result,
                () = &mut control => unreachable!(),
            };
            assert_eq!(result, Err(Failure::Cancelled));
            assert!(!session.attempt_is_active());
        }
        assert!(session.is_closed());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn periodic_check_detects_database_revocation_while_request_is_pending() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let descriptor = session
            .attempt("https://fixture.invalid/", Duration::from_secs(5))
            .await
            .unwrap()
            .into_transport()
            .unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let request = run(descriptor, Vec::new(), std::future::pending(), |_, _| async {
            let _ = started.send(());
            std::future::pending().await
        });
        let revoke = async {
            ready.await.unwrap();
            db.execute("DELETE FROM sessions", []).unwrap();
        };
        let (result, ()) = tokio::join!(request, revoke);
        assert_eq!(result, Err(Failure::Cancelled));
        assert!(session.is_closed());
        assert!(!session.attempt_is_active());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn stalled_final_liveness_check_is_cancelled_at_deadline() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let descriptor = session
            .attempt("https://fixture.invalid/", Duration::from_millis(250))
            .await
            .unwrap()
            .into_transport()
            .unwrap();
        let (notice, waiting) = tokio::sync::oneshot::channel();
        let request = run(descriptor, Vec::new(), std::future::pending(), |_, _| async {
            let release = super::super::broker_database::tests::stall(&worker);
            notice.send(release).unwrap();
            Ok(b"discard".to_vec())
        });
        let (result, release) = tokio::join!(request, waiting);
        assert_eq!(result, Err(Failure::Cancelled));
        assert!(session.is_closed());
        assert!(!session.attempt_is_active());
        release.unwrap().send(()).unwrap();
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn pinned_transport_independently_denies_dispatch() {
        assert_eq!(
            pinned_outbound::post("https://fixture.invalid./login", None, Vec::new(), std::future::pending()).await,
            Err(Failure::Denied)
        );
    }

    #[tokio::test]
    async fn exact_https_attempt_is_consumed_and_final_revocation_discards_reply() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "https://fixture.invalid/login?opaque=synthetic";
        let attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
        let descriptor = attempt.into_transport().unwrap();
        let result = run(descriptor, b"synthetic".to_vec(), std::future::pending(), |url, body| async move {
            assert_eq!(url.as_str(), uri);
            assert_eq!(body, b"synthetic");
            Ok(b"reply".to_vec())
        })
        .await;
        assert_eq!(result, Ok(b"reply".to_vec()));
        assert!(!session.attempt_is_active());
        let descriptor = session
            .attempt(uri, Duration::from_secs(5))
            .await
            .unwrap()
            .into_transport()
            .unwrap();
        let result = run(descriptor, Vec::new(), std::future::pending(), |_, _| async {
            db.execute("DELETE FROM sessions", []).unwrap();
            Ok(b"discard".to_vec())
        })
        .await;
        assert_eq!(result, Err(Failure::Cancelled));
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn http_assertion_never_dispatches_and_cancellation_drops_transport() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let uri = "http://fixture.invalid/login";
        let mut attempt = session.attempt(uri, Duration::from_secs(5)).await.unwrap();
        let id = attempt.id();
        assert_eq!(attempt.warning().await, Some(uri));
        assert!(attempt.confirm(id, uri).await);
        let called = AtomicBool::new(false);
        let result = run(
            attempt.into_transport().unwrap(),
            Vec::new(),
            std::future::pending(),
            |_, _| async {
                called.store(true, Ordering::SeqCst);
                Ok(Vec::new())
            },
        )
        .await;
        assert_eq!(result, Err(Failure::Denied));
        assert!(!called.load(Ordering::SeqCst));
        let descriptor = session
            .attempt("https://fixture.invalid/", Duration::from_secs(5))
            .await
            .unwrap()
            .into_transport()
            .unwrap();
        let result = run(descriptor, Vec::new(), async {}, |_, _| std::future::pending()).await;
        assert_eq!(result, Err(Failure::Cancelled));
        assert!(!session.attempt_is_active());
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
