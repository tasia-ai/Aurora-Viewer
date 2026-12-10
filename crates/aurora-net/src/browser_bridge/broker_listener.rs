//! Private Linux broker listener over a trusted, already-open Unix socket.
//!
//! This module neither creates nor removes a pathname. The caller must receive
//! exclusive ownership of the listener from a trusted supervisor and ensure its
//! endpoint and all parent directories cannot be replaced by the bridge UID.
//! The supervisor must isolate the account database (including its journal,
//! WAL, backups and directory) from that UID and dedicate the UID to the
//! bridge. Peer credentials identify connection-time UID only, not the current
//! writer after descriptor passing. No provisioning or database isolation is
//! established or checked here. This is not a deployment-ready service.

use super::{broker_database::DatabaseWorker, broker_session, broker_transport::Peer};
use std::{future::Future, io};
use tokio::{net::UnixListener, task::JoinSet};

/// Serve a supervisor-provided private listener until shutdown or a fatal error.
///
/// Shutdown drops the listener, cancels and joins sessions, then joins the
/// database thread off the async executor. A stalled SQLite call can make that
/// join wait indefinitely; an in-flight call may still commit. Cancelling this
/// future instead of awaiting it is not a joined shutdown. Other descriptor
/// holders are controlled by the supervisor, not this function.
pub async fn serve(listener: UnixListener, worker: DatabaseWorker, bridge_uid: u32, shutdown: impl Future<Output = ()>) -> io::Result<()> {
    serve_inner(listener, worker, bridge_uid, shutdown, false).await
}

// Private and unwired: neither the binary nor the normal service can select
// this path. The listener still checks the UID and reserves an account slot;
// the session runner redeems and checks the account before accepting commands.
#[cfg(any(test, feature = "experimental-broker-credential-frames"))]
#[allow(dead_code)]
pub(super) async fn serve_credential_experiment(
    listener: UnixListener,
    worker: DatabaseWorker,
    bridge_uid: u32,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    serve_inner(listener, worker, bridge_uid, shutdown, true).await
}

async fn serve_inner(
    listener: UnixListener,
    mut worker: DatabaseWorker,
    bridge_uid: u32,
    shutdown: impl Future<Output = ()>,
    _experimental: bool,
) -> io::Result<()> {
    let exited = worker.take_exit_notification();
    tokio::pin!(shutdown);
    let mut tasks = JoinSet::new();
    let result = if bridge_uid == 0 {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "root bridge UID"))
    } else if let Some(mut exited) = exited {
        loop {
            tokio::select! {
                biased;
                () = &mut shutdown => break Ok(()),
                _ = &mut exited => break Err(io::Error::other("database worker exited")),
                completed = tasks.join_next(), if !tasks.is_empty() => {
                    if matches!(completed, Some(Err(_))) {
                        break Err(io::Error::other("broker session task failed"));
                    }
                }
                accepted = listener.accept() => {
                    let (stream, _) = match accepted {
                        Ok(pair) => pair,
                        Err(error) => break Err(error),
                    };
                    let Ok(peer) = Peer::authenticate(stream, bridge_uid) else {
                        continue;
                    };
                    // Acquire before spawning: both pending and active sessions
                    // count against the worker's fixed limit.
                    let Some(authority) = worker.session() else {
                        continue;
                    };
                    tasks.spawn(async move {
                        #[cfg(any(test, feature = "experimental-broker-credential-frames"))]
                        if _experimental {
                            let _ = broker_session::run_credential_experiment(peer, authority).await;
                            return;
                        }
                        let _ = broker_session::run(peer, authority).await;
                    });
                }
            }
        }
    } else {
        Err(io::Error::other("database worker notification unavailable"))
    };
    drop(listener);
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    let joined = tokio::task::spawn_blocking(move || worker.shutdown())
        .await
        .map_err(|_| io::Error::other("database shutdown task failed"))?;
    result.and(joined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::DirBuilderExt, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
        sync::oneshot,
        time::timeout,
    };

    fn listener() -> (UnixListener, std::path::PathBuf, u32) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "broker-listener-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).expect("private fixture directory");
        let socket = dir.join("socket");
        let listener = UnixListener::bind(&socket).expect("fixture listener");
        let (a, _) = UnixStream::pair().expect("identity pair");
        let uid = a.peer_cred().expect("identity").uid();
        assert_ne!(uid, 0, "run as non-root");
        (listener, dir, uid)
    }

    async fn closed(client: &mut UnixStream) {
        let mut b = [0];
        assert_eq!(
            timeout(Duration::from_secs(3), client.read(&mut b))
                .await
                .expect("close deadline")
                .expect("read"),
            0
        );
    }

    #[cfg(feature = "experimental-broker-credential-frames")]
    async fn frame(client: &mut UnixStream, data: &[u8]) {
        client.write_all(&(data.len() as u16).to_be_bytes()).await.expect("length");
        client.write_all(data).await.expect("synthetic frame");
    }

    #[cfg(feature = "experimental-broker-credential-frames")]
    async fn response(client: &mut UnixStream) -> Vec<u8> {
        let mut length = [0; 2];
        timeout(Duration::from_secs(3), client.read_exact(&mut length))
            .await
            .expect("deadline")
            .expect("length");
        let mut value = vec![0; usize::from(u16::from_be_bytes(length))];
        client.read_exact(&mut value).await.expect("response");
        value
    }

    #[cfg(feature = "experimental-broker-credential-frames")]
    #[tokio::test]
    async fn private_listener_requires_admission_binds_attempt_and_cancels_on_revocation() {
        use sha2::{Digest, Sha256};

        let (listener, dir, uid) = listener();
        let (worker, db, dbdir) = super::super::broker_database::tests::fixture();
        for value in [b'b', b'c'] {
            let hash: String = Sha256::digest([value; 43]).iter().map(|b| format!("{b:02x}")).collect();
            db.execute(
                "INSERT INTO bridge_tickets VALUES (?1,?2,unixepoch(),unixepoch()+30)",
                rusqlite::params![hash, "a".repeat(64)],
            )
            .expect("synthetic ticket");
        }
        let (stop, shutdown) = oneshot::channel();
        let server = tokio::spawn(serve_credential_experiment(listener, worker, uid, async {
            let _ = shutdown.await;
        }));
        let mut unadmitted = UnixStream::connect(dir.join("socket")).await.expect("connect");
        frame(&mut unadmitted, &[9]).await;
        closed(&mut unadmitted).await;

        let mut first = UnixStream::connect(dir.join("socket")).await.expect("connect");
        let mut second = UnixStream::connect(dir.join("socket")).await.expect("connect");
        for (client, value) in [(&mut first, b'a'), (&mut second, b'b')] {
            let mut admission = [value; 44];
            admission[0] = 1;
            frame(client, &admission).await;
            assert_eq!(response(client).await, [1]);
            frame(client, &[9]).await;
        }
        let first_challenge = response(&mut first).await;
        let second_challenge = response(&mut second).await;
        assert_eq!(first_challenge.len(), 17);
        assert_eq!(second_challenge.len(), 17);
        assert_eq!(first_challenge[0], 9);
        assert_eq!(second_challenge[0], 9);
        assert_ne!(first_challenge, second_challenge);

        let mut begin = [0u8; 19];
        begin[0] = 6;
        begin[1..17].copy_from_slice(&first_challenge[1..]);
        begin[17..].copy_from_slice(&300u16.to_be_bytes());
        frame(&mut second, &begin).await;
        closed(&mut second).await;
        frame(&mut first, &begin).await;
        assert_eq!(response(&mut first).await, [6]);
        let mut chunk = [42u8; 256];
        chunk[..3].copy_from_slice(&[7, 0, 0]);
        frame(&mut first, &chunk).await;
        assert_eq!(response(&mut first).await, [7]);
        let mut third = UnixStream::connect(dir.join("socket")).await.expect("connect");
        let mut admission = [b'c'; 44];
        admission[0] = 1;
        frame(&mut third, &admission).await;
        assert_eq!(response(&mut third).await, [1]);
        frame(&mut third, &[9]).await;
        let challenge = response(&mut third).await;
        let mut final_begin = [0u8; 19];
        final_begin[0] = 6;
        final_begin[1..17].copy_from_slice(&challenge[1..]);
        final_begin[18] = 3;
        frame(&mut third, &final_begin).await;
        assert_eq!(response(&mut third).await, [6]);
        frame(&mut third, &[7, 0, 0, 42, 42, 42]).await;
        assert_eq!(response(&mut third).await, [7]);
        frame(&mut third, &[8]).await;
        assert_eq!(response(&mut third).await, [8]);
        db.execute("DELETE FROM sessions", []).expect("synthetic revocation");
        closed(&mut first).await;
        stop.send(()).expect("shutdown");
        assert!(server.await.expect("join").is_ok());
        drop(db);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dbdir);
    }

    #[cfg(feature = "experimental-broker-credential-frames")]
    #[tokio::test]
    async fn normal_listener_rejects_experimental_command_with_feature_enabled() {
        let (listener, dir, uid) = listener();
        let (worker, db, dbdir) = super::super::broker_database::tests::fixture();
        let (stop, shutdown) = oneshot::channel();
        let server = tokio::spawn(serve(listener, worker, uid, async {
            let _ = shutdown.await;
        }));
        let mut client = UnixStream::connect(dir.join("socket")).await.expect("connect");
        let mut admission = [b'a'; 44];
        admission[0] = 1;
        frame(&mut client, &admission).await;
        assert_eq!(response(&mut client).await, [1]);
        frame(&mut client, &[9]).await;
        closed(&mut client).await;
        stop.send(()).expect("shutdown");
        assert!(server.await.expect("join").is_ok());
        drop(db);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dbdir);
    }

    #[tokio::test]
    async fn worker_failure_stops_listener_and_reports_error() {
        let (listener, dir, uid) = listener();
        let (worker, db, dbdir) = super::super::broker_database::tests::fixture();
        super::super::broker_database::tests::panic_worker(&worker);
        let result = timeout(Duration::from_secs(3), serve(listener, worker, uid, std::future::pending()))
            .await
            .expect("worker failure deadline");
        assert!(result.is_err());
        assert!(UnixStream::connect(dir.join("socket")).await.is_err());
        drop(db);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dbdir);
    }

    #[tokio::test]
    async fn shutdown_waits_for_stalled_database_without_blocking_executor() {
        let (listener, dir, uid) = listener();
        let (worker, db, dbdir) = super::super::broker_database::tests::fixture();
        let release = super::super::broker_database::tests::stall(&worker);
        let (stop, shutdown) = oneshot::channel();
        let mut server = tokio::spawn(serve(listener, worker, uid, async {
            let _ = shutdown.await;
        }));
        stop.send(()).expect("shutdown");
        assert!(timeout(Duration::from_millis(100), &mut server).await.is_err());
        release.send(()).expect("release worker");
        assert!(
            timeout(Duration::from_secs(3), server)
                .await
                .expect("join deadline")
                .expect("task")
                .is_ok()
        );
        drop(db);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dbdir);
    }

    #[tokio::test]
    async fn listener_redeems_and_shutdown_closes_live_session() {
        let (listener, dir, uid) = listener();
        let (worker, db, dbdir) = super::super::broker_database::tests::fixture();
        let (stop, shutdown) = oneshot::channel();
        let server = tokio::spawn(serve(listener, worker, uid, async {
            let _ = shutdown.await;
        }));
        let mut client = UnixStream::connect(dir.join("socket")).await.expect("connect");
        let mut frame = vec![0, 44, 1];
        frame.extend_from_slice(&[b'a'; 43]);
        client.write_all(&frame).await.expect("send synthetic ticket");
        let mut reply = [0; 3];
        timeout(Duration::from_secs(3), client.read_exact(&mut reply))
            .await
            .expect("deadline")
            .expect("admission");
        assert_eq!(reply, [0, 1, 1]);
        stop.send(()).expect("shutdown");
        assert!(server.await.expect("join").is_ok());
        closed(&mut client).await;
        drop(db);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dbdir);
    }

    #[tokio::test]
    async fn listener_rejects_wrong_uid_and_root_configuration() {
        let (bound, dir, uid) = listener();
        let (worker, db, dbdir) = super::super::broker_database::tests::fixture();
        let (stop, shutdown) = oneshot::channel();
        let server = tokio::spawn(serve(bound, worker, uid.wrapping_add(1), async {
            let _ = shutdown.await;
        }));
        let mut client = UnixStream::connect(dir.join("socket")).await.expect("connect");
        closed(&mut client).await;
        stop.send(()).expect("shutdown");
        assert!(server.await.expect("join").is_ok());
        let (listener, dir2, _) = listener();
        let (worker, db2, dbdir2) = super::super::broker_database::tests::fixture();
        assert!(serve(listener, worker, 0, std::future::pending()).await.is_err());
        drop((db, db2));
        for path in [dir, dir2, dbdir, dbdir2] {
            let _ = fs::remove_dir_all(path);
        }
    }

    #[tokio::test]
    async fn listener_bounds_idle_connections_and_cancels_them() {
        let (listener, dir, uid) = listener();
        let (worker, db, dbdir) = super::super::broker_database::tests::fixture();
        // Reserve every worker slot before accepting to deterministically
        // exercise admission without relying on scheduling of idle peers.
        let slots: Vec<_> = (0..32).map(|_| worker.session().expect("slot")).collect();
        let (stop, shutdown) = oneshot::channel();
        let server = tokio::spawn(serve(listener, worker, uid, async {
            let _ = shutdown.await;
        }));
        let mut client = UnixStream::connect(dir.join("socket")).await.expect("connect");
        closed(&mut client).await;
        drop(slots);
        let mut idle = UnixStream::connect(dir.join("socket")).await.expect("connect");
        stop.send(()).expect("shutdown");
        assert!(server.await.expect("join").is_ok());
        // A queued connection may be reset rather than EOF when the listener closes.
        let mut b = [0];
        assert!(matches!(
            timeout(Duration::from_secs(3), idle.read(&mut b)).await.expect("shutdown deadline"),
            Ok(0) | Err(_)
        ));
        drop(db);
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dbdir);
    }
}
