//! Opt-in Unix control transport. The executable remains disabled.
//!
//! The directory and peer must belong to one dedicated non-root service UID.
//! SO_PEERCRED authenticates that UID at connection time, not an executable or
//! a descriptor's later recipient. No browser assertion grants egress authority.

use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{net::UnixListener, time::timeout};

const DEADLINE: Duration = Duration::from_secs(2);
const MAX_CONNECTIONS: usize = 4;

/// A listener in a pre-provisioned 0700 directory owned by its dedicated UID.
/// The trusted proxy must use the same dedicated UID; no other process may.
pub struct Endpoint {
    listener: UnixListener,
    path: PathBuf,
    device: u64,
    inode: u64,
    origin: String,
    broker: PathBuf,
    broker_uid: u32,
    proxy_uid: u32,
}

/// Owns the listener task. Call `shutdown` and await it for joined cleanup.
pub struct Handle {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<io::Result<()>>,
}

impl Handle {
    pub async fn shutdown(mut self) -> io::Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        (&mut self.task)
            .await
            .map_err(|_| io::Error::other("private ingress task failed"))?
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Drop cannot await children. Aborting the owner drops its JoinSet,
        // which aborts children, but does not guarantee they have been joined.
        self.task.abort();
    }
}

struct SocketGuard {
    path: PathBuf,
    device: u64,
    inode: u64,
    armed: bool,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        if self.armed
            && fs::symlink_metadata(&self.path).is_ok_and(|m| m.file_type().is_socket() && m.dev() == self.device && m.ino() == self.inode)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn rejected() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "private ingress configuration rejected")
}

fn permitted(stream: &tokio::net::UnixStream, expected: u32) -> bool {
    expected != 0 && stream.peer_cred().is_ok_and(|cred| cred.uid() == expected)
}

impl Endpoint {
    /// Bind without replacing any existing path. The directory must already
    /// exist and every same-UID process and ancestor directory must be trusted.
    pub fn bind(directory: &Path, origin: &str, broker: PathBuf, broker_uid: u32, proxy_uid: u32) -> io::Result<Self> {
        let canonical_origin = super::login_attempt::canonical(&format!("{origin}/"));
        let (identity, _) = tokio::net::UnixStream::pair()?;
        let uid = identity.peer_cred()?.uid();
        if uid == 0
            || proxy_uid != uid
            || broker_uid == 0
            || broker_uid == proxy_uid
            || !broker.is_absolute()
            || !directory.is_absolute()
            || !origin.starts_with("https://")
            || canonical_origin.as_ref().map(|u| u.as_str()) != Some(format!("{origin}/").as_str())
            || canonical_origin
                .as_ref()
                .is_none_or(|u| u.path() != "/" || u.query().is_some() || u.fragment().is_some())
            || log::STATIC_MAX_LEVEL > log::LevelFilter::Info
        {
            return Err(rejected());
        }
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.file_type().is_dir()
            || metadata.uid() != uid
            || metadata.mode() & 0o7777 != 0o700
            || fs::canonicalize(directory)? != directory
        {
            return Err(rejected());
        }
        let path = directory.join("ingress.sock");
        // bind refuses existing paths, including sockets, symlinks and files.
        let listener = UnixListener::bind(&path)?;
        // If this lookup fails there is no trustworthy inode to compare with
        // a later pathname. Fail closed and leave possible cleanup to the
        // trusted operator rather than unlinking a replacement.
        let metadata = fs::symlink_metadata(&path)?;
        let mut guard = SocketGuard {
            path: path.clone(),
            device: metadata.dev(),
            inode: metadata.ino(),
            armed: true,
        };
        if !metadata.file_type().is_socket() || metadata.uid() != uid {
            return Err(rejected());
        }
        let device = metadata.dev();
        let inode = metadata.ino();
        let endpoint = Self {
            listener,
            path,
            device,
            inode,
            origin: origin.to_owned(),
            broker,
            broker_uid,
            proxy_uid,
        };
        fs::set_permissions(&endpoint.path, fs::Permissions::from_mode(0o600))?;
        guard.armed = false;
        Ok(endpoint)
    }

    /// Dropping the handle aborts as a fallback; await shutdown for joined cleanup.
    pub fn start(self) -> Handle {
        let (stop, stopped) = tokio::sync::oneshot::channel();
        Handle {
            stop: Some(stop),
            task: tokio::spawn(self.serve(stopped)),
        }
    }

    async fn serve(self, mut stop: tokio::sync::oneshot::Receiver<()>) -> io::Result<()> {
        let mut tasks = tokio::task::JoinSet::new();
        let result = loop {
            tokio::select! {
                biased;
                _ = &mut stop => break Ok(()),
                _ = tasks.join_next(), if !tasks.is_empty() => {},
                accepted = self.listener.accept() => {
                    let (stream, _) = match accepted { Ok(pair) => pair, Err(error) => break Err(error) };
                    if !permitted(&stream, self.proxy_uid) || tasks.len() >= MAX_CONNECTIONS {
                        continue;
                    }
                    let origin = self.origin.clone();
                    let broker = self.broker.clone();
                    let uid = self.broker_uid;
                    tasks.spawn(async move { super::private_websocket::connection(stream, &origin, broker, uid).await });
                }
            }
        };
        tasks.abort_all();
        if timeout(DEADLINE, async { while tasks.join_next().await.is_some() {} })
            .await
            .is_err()
        {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "private ingress shutdown"));
        }
        result
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // Do not unlink a replacement. The 0700 directory and its ancestors
        // must remain controlled by the dedicated UID throughout this check.
        if fs::symlink_metadata(&self.path).is_ok_and(|m| m.file_type().is_socket() && m.dev() == self.device && m.ino() == self.inode) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_bridge::{broker_database, broker_session, broker_transport::Peer};
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::UnixStream;
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    fn setup() -> (broker_database::DatabaseWorker, rusqlite::Connection, PathBuf, PathBuf, u32) {
        let (worker, db, root) = broker_database::tests::fixture();
        let dir = root.join("private");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0);
        (worker, db, root, dir, uid)
    }

    #[tokio::test]
    async fn filesystem_and_peer_checks_fail_closed() {
        let (_, db, root, dir, uid) = setup();
        let (one, _) = UnixStream::pair().unwrap();
        assert!(permitted(&one, uid));
        assert!(!permitted(&one, 0));
        assert!(!permitted(&one, uid.wrapping_add(1)));
        let broker = root.join("broker.sock");
        assert!(Endpoint::bind(&dir, "https://viewer.example", broker.clone(), uid, uid.wrapping_add(1)).is_err());
        assert!(Endpoint::bind(&dir, "https://viewer.example", broker.clone(), uid, uid).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Endpoint::bind(&dir, "https://viewer.example", broker.clone(), uid + 1, uid).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join("ingress.sock"), b"occupied").unwrap();
        assert!(Endpoint::bind(&dir, "https://viewer.example", broker.clone(), uid + 1, uid).is_err());
        assert_eq!(fs::read(dir.join("ingress.sock")).unwrap(), b"occupied");
        fs::remove_file(dir.join("ingress.sock")).unwrap();
        std::os::unix::fs::symlink(&dir, root.join("link")).unwrap();
        assert!(Endpoint::bind(&root.join("link"), "https://viewer.example", broker.clone(), uid + 1, uid).is_err());
        let endpoint = Endpoint::bind(&dir, "https://viewer.example", broker, uid + 1, uid).unwrap();
        assert_eq!(fs::symlink_metadata(dir.join("ingress.sock")).unwrap().mode() & 0o777, 0o600);
        drop(endpoint);
        assert!(!dir.join("ingress.sock").exists());
        drop(db);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn failed_setup_guard_removes_only_original_socket_inode() {
        let (_, db, root, dir, _) = setup();
        let path = dir.join("ingress.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let metadata = fs::symlink_metadata(&path).unwrap();
        let guard = SocketGuard {
            path: path.clone(),
            device: metadata.dev(),
            inode: metadata.ino(),
            armed: true,
        };
        drop(guard);
        assert!(!path.exists());
        drop(listener);
        let listener = UnixListener::bind(&path).unwrap();
        let metadata = fs::symlink_metadata(&path).unwrap();
        let guard = SocketGuard {
            path: path.clone(),
            device: metadata.dev(),
            inode: metadata.ino(),
            armed: true,
        };
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"replacement").unwrap();
        drop(guard);
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
        drop((listener, db));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn real_unix_websocket_redeems_ticket_and_closes_on_broker_loss() {
        let (worker, db, root, dir, uid) = setup();
        let broker_path = root.join("broker.sock");
        let broker_listener = UnixListener::bind(&broker_path).unwrap();
        let broker = tokio::spawn(async move {
            let (stream, _) = broker_listener.accept().await.unwrap();
            broker_session::run(Peer::authenticate(stream, uid).unwrap(), worker.session().unwrap()).await
        });
        let mut endpoint = Endpoint::bind(&dir, "https://viewer.example", broker_path, uid + 1, uid).unwrap();
        // The synthetic broker runs as this test process; production cannot
        // construct this same-UID configuration through the public API.
        endpoint.broker_uid = uid;
        let server = endpoint.start();
        let mut req = "ws://localhost/".into_client_request().unwrap();
        req.headers_mut().insert("origin", "https://viewer.example".parse().unwrap());
        let stream = UnixStream::connect(dir.join("ingress.sock")).await.unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async(req, stream).await.unwrap();
        // The wire representation may contain JSON escapes; the decoded
        // synthetic ticket is still the fixture's 43 ASCII bytes.
        let admission = format!(r#"{{"type":"Admit","ticket":"\u0061{}"}}"#, "a".repeat(42));
        socket.send(Message::Text(admission.into())).await.unwrap();
        let message = timeout(DEADLINE, socket.next()).await.unwrap().unwrap().unwrap();
        assert!(matches!(message, Message::Text(ref text) if &**text == r#"{"type":"Admitted"}"#));
        socket
            .send(Message::Text(r#"{"type":"Attempt","url":"http://example.invalid/login"}"#.into()))
            .await
            .unwrap();
        let message = timeout(DEADLINE, socket.next()).await.unwrap().unwrap().unwrap();
        assert!(matches!(message, Message::Text(ref text) if text.contains(r#""type":"Warning""#)));
        broker.abort();
        assert!(matches!(
            timeout(Duration::from_secs(3), socket.next()).await,
            Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_))))
        ));
        timeout(DEADLINE, server.shutdown()).await.unwrap().unwrap();
        assert!(!dir.join("ingress.sock").exists());
        drop(db);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn stalled_proxy_handshakes_expire_and_listener_recovers() {
        let (_, db, root, dir, uid) = setup();
        let endpoint = Endpoint::bind(&dir, "https://viewer.example", root.join("unused"), uid + 1, uid).unwrap();
        let server = endpoint.start();
        let mut stalled = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            stalled.push(UnixStream::connect(dir.join("ingress.sock")).await.unwrap());
        }
        tokio::time::sleep(DEADLINE + Duration::from_millis(200)).await;
        let mut req = "ws://localhost/".into_client_request().unwrap();
        req.headers_mut().insert("origin", "https://viewer.example".parse().unwrap());
        let stream = UnixStream::connect(dir.join("ingress.sock")).await.unwrap();
        let (socket, _) = timeout(DEADLINE, tokio_tungstenite::client_async(req, stream))
            .await
            .unwrap()
            .unwrap();
        drop(socket);
        timeout(DEADLINE, server.shutdown()).await.unwrap().unwrap();
        drop((stalled, db));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn shutdown_does_not_remove_replacement_socket() {
        let (_, db, root, dir, uid) = setup();
        let endpoint = Endpoint::bind(&dir, "https://viewer.example", root.join("unused"), uid + 1, uid).unwrap();
        let server = endpoint.start();
        let path = dir.join("ingress.sock");
        fs::remove_file(&path).unwrap();
        let replacement = UnixListener::bind(&path).unwrap();
        let before = fs::symlink_metadata(&path).unwrap();
        timeout(DEADLINE, server.shutdown()).await.unwrap().unwrap();
        let after = fs::symlink_metadata(&path).unwrap();
        assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
        drop((replacement, db));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn revocation_and_shutdown_close_admitted_unix_websockets() {
        for revoke in [true, false] {
            let (worker, db, root, dir, uid) = setup();
            let broker_path = root.join("broker.sock");
            let listener = UnixListener::bind(&broker_path).unwrap();
            let broker = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                broker_session::run(Peer::authenticate(stream, uid).unwrap(), worker.session().unwrap()).await
            });
            let mut endpoint = Endpoint::bind(&dir, "https://viewer.example", broker_path, uid + 1, uid).unwrap();
            // Offline fixture only; no same-UID production admission.
            endpoint.broker_uid = uid;
            let server = endpoint.start();
            let mut req = "ws://localhost/".into_client_request().unwrap();
            req.headers_mut().insert("origin", "https://viewer.example".parse().unwrap());
            let stream = UnixStream::connect(dir.join("ingress.sock")).await.unwrap();
            let (mut socket, _) = tokio_tungstenite::client_async(req, stream).await.unwrap();
            let admission = format!(r#"{{"type":"Admit","ticket":"{}"}}"#, "a".repeat(43));
            socket.send(Message::Text(admission.into())).await.unwrap();
            assert!(matches!(timeout(DEADLINE, socket.next()).await, Ok(Some(Ok(Message::Text(_))))));
            if revoke {
                db.execute("DELETE FROM sessions", []).unwrap();
            } else {
                timeout(DEADLINE, server.shutdown()).await.unwrap().unwrap();
                assert!(matches!(
                    timeout(Duration::from_secs(3), socket.next()).await,
                    Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_))))
                ));
                broker.abort();
                drop(db);
                let _ = fs::remove_dir_all(root);
                continue;
            }
            assert!(matches!(
                timeout(Duration::from_secs(3), socket.next()).await,
                Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_))))
            ));
            timeout(DEADLINE, server.shutdown()).await.unwrap().unwrap();
            broker.abort();
            drop(db);
            let _ = fs::remove_dir_all(root);
        }
    }
}
