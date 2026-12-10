//! Linux-only, disconnected broker transport foundation.
//!
//! This does not create or accept a listener, redeem tickets, or authorize a
//! viewer session. A future caller must provision and verify the private
//! socket path and restrict concurrency before handing over an accepted stream.
//! SO_PEERCRED identifies the connection-time UID, not an executable or the
//! current writer after descriptor passing. The UID must be dedicated to the
//! bridge and inaccessible to other workloads. See Linux unix(7) and Tokio
//! UnixStream::peer_cred.

use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};
use zeroize::Zeroizing;

type Frame = Zeroizing<Vec<u8>>;

/// Bound the complete frame, not just individual reads, to prevent slow peers.
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

/// A stream with a checked connection-time UID, not an authenticated executable,
/// current writer, account or session.
/// It intentionally does not implement Debug or expose its socket.
pub struct Peer {
    stream: UnixStream,
}

pub(super) struct Writer(tokio::net::unix::OwnedWriteHalf);

/// Aborting the reader on every exit prevents a detached socket or task.
pub(super) struct ReaderTask {
    task: tokio::task::JoinHandle<()>,
    revoked: tokio::sync::watch::Sender<bool>,
}

struct ReaderExit(tokio::sync::watch::Sender<bool>);

impl Drop for ReaderExit {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

impl ReaderTask {
    pub(super) fn revocation(&self) -> tokio::sync::watch::Receiver<bool> {
        self.revoked.subscribe()
    }
}

impl Drop for ReaderTask {
    fn drop(&mut self) {
        self.revoked.send_replace(true);
        self.task.abort();
    }
}

impl Writer {
    pub(super) async fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if !super::broker_frame::allowed(data.len()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid frame length"));
        }
        timeout(FRAME_TIMEOUT, async {
            self.0.write_all(&(data.len() as u16).to_be_bytes()).await?;
            self.0.write_all(data).await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "frame timeout"))?
    }
}

impl Peer {
    pub(super) fn split(self) -> (Writer, tokio::sync::mpsc::Receiver<io::Result<Frame>>, ReaderTask) {
        let (mut reader, writer) = self.stream.into_split();
        // A bounded queue tolerates a control reply and its concurrent
        // heartbeat. Never wait for capacity: EOF or a flooding peer must
        // revoke the connection even when its owner is idle.
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let (revoked, _) = tokio::sync::watch::channel(false);
        let exit = ReaderExit(revoked.clone());
        let task = tokio::spawn(async move {
            let _exit = exit;
            loop {
                let result = timeout(FRAME_TIMEOUT, async {
                    let mut prefix = [0u8; 2];
                    reader.read_exact(&mut prefix).await?;
                    let len = usize::from(u16::from_be_bytes(prefix));
                    if !super::broker_frame::allowed(len) {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid frame length"));
                    }
                    let mut data = Zeroizing::new(vec![0; len]);
                    reader.read_exact(&mut data).await?;
                    Ok(data)
                })
                .await
                .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "frame timeout")));
                let finished = result.is_err();
                if tx.try_send(result).is_err() || finished {
                    break;
                }
            }
        });
        (Writer(writer), rx, ReaderTask { task, revoked })
    }

    /// Only a configured, dedicated non-root service UID may use this
    /// transport. Failure closes the stream; no filesystem permissions or
    /// executable identity are implied.
    pub fn authenticate(stream: UnixStream, expected_uid: u32) -> io::Result<Self> {
        if expected_uid == 0 || stream.peer_cred()?.uid() != expected_uid {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "peer rejected"));
        }
        Ok(Self { stream })
    }

    /// Read one non-empty frame. Consuming self makes every error terminal.
    pub async fn receive(mut self) -> io::Result<(Self, Vec<u8>)> {
        let frame = timeout(FRAME_TIMEOUT, async {
            let mut prefix = [0u8; 2];
            self.stream.read_exact(&mut prefix).await?;
            let len = usize::from(u16::from_be_bytes(prefix));
            if !super::broker_frame::allowed(len) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid frame length"));
            }
            let mut data = Zeroizing::new(vec![0; len]);
            self.stream.read_exact(&mut data).await?;
            Ok(data)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "frame timeout"))??;
        // The public API transfers ownership to its caller. The temporary
        // transport allocation is still scrubbed on success and every error.
        Ok((self, frame.to_vec()))
    }

    /// Send one bounded frame. No frame contents are logged or formatted.
    pub async fn send(mut self, data: &[u8]) -> io::Result<Self> {
        if !super::broker_frame::allowed(data.len()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid frame length"));
        }
        timeout(FRAME_TIMEOUT, async {
            self.stream.write_all(&(data.len() as u16).to_be_bytes()).await?;
            self.stream.write_all(data).await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "frame timeout"))??;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Peer, UnixStream) {
        let (a, b) = UnixStream::pair().expect("local pair");
        let uid = a.peer_cred().expect("peer identity").uid();
        assert_ne!(uid, 0, "run broker transport tests as a dedicated non-root test user");
        (Peer::authenticate(a, uid).expect("authorized peer"), b)
    }

    #[tokio::test]
    async fn rejects_wrong_and_root_identity() {
        let (a, b) = UnixStream::pair().expect("local pair");
        let uid = a.peer_cred().expect("identity").uid();
        assert!(Peer::authenticate(a, uid.wrapping_add(1)).is_err());
        assert!(Peer::authenticate(b, 0).is_err());
    }

    #[tokio::test]
    async fn exchanges_bounded_synthetic_frames() {
        let (peer, mut client) = pair();
        client.write_all(&[0, 3, 1, 2, 3]).await.expect("write");
        let (peer, frame) = peer.receive().await.expect("receive");
        assert_eq!(frame, [1, 2, 3]);
        let _peer = peer.send(&[4, 5]).await.expect("send");
        let mut reply = [0; 4];
        client.read_exact(&mut reply).await.expect("reply");
        assert_eq!(reply, [0, 2, 4, 5]);
    }

    #[tokio::test]
    async fn split_queue_keeps_frame_boundaries_and_borrowed_send_intact() {
        let (peer, mut client) = pair();
        let (mut writer, mut frames, _reader) = peer.split();
        client.write_all(&[0, 3, 10]).await.expect("partial");
        client.write_all(&[11, 12, 0, 1, 13]).await.expect("remaining");
        let first = frames.recv().await.expect("first").expect("frame");
        let second = frames.recv().await.expect("second").expect("frame");
        assert_eq!(first.as_slice(), [10, 11, 12]);
        assert_eq!(second.as_slice(), [13]);
        let outgoing = [20, 21];
        writer.send(&outgoing).await.expect("send");
        assert_eq!(outgoing, [20, 21]);
        let mut wire = [0; 4];
        client.read_exact(&mut wire).await.expect("wire");
        assert_eq!(wire, [0, 2, 20, 21]);
    }

    #[tokio::test]
    async fn dropped_receiver_and_cancelled_partial_body_close_cleanly() {
        let (peer, mut client) = pair();
        let (writer, frames, reader) = peer.split();
        drop(frames);
        client.write_all(&[0, 2, 9]).await.expect("partial");
        drop(reader);
        drop(writer);
        let mut byte = [0];
        assert!(matches!(client.read(&mut byte).await, Ok(0) | Err(_)));
    }

    #[tokio::test]
    async fn refuses_oversized_empty_and_incomplete_frames() {
        for bytes in [&[0, 0][..], &[1, 1][..], &[0, 2, 1][..]] {
            let (peer, mut client) = pair();
            client.write_all(bytes).await.expect("write");
            client.shutdown().await.expect("shutdown");
            assert!(peer.receive().await.is_err());
        }
    }

    #[tokio::test]
    async fn idle_peer_times_out() {
        let (peer, _client) = pair();
        assert!(matches!(peer.receive().await, Err(e) if e.kind() == io::ErrorKind::TimedOut));
    }

    #[tokio::test]
    async fn partial_frame_deadline_closes_the_stream() {
        let (peer, mut client) = pair();
        client.write_all(&[0, 3, 1]).await.expect("partial frame");
        assert!(matches!(peer.receive().await, Err(e) if e.kind() == io::ErrorKind::TimedOut));
        let mut byte = [0];
        assert_eq!(client.read(&mut byte).await.expect("closed stream"), 0);
    }

    #[tokio::test]
    async fn split_reader_signals_partial_frame_eof_and_drop() {
        let (peer, mut client) = pair();
        let (writer, mut frames, reader) = peer.split();
        let mut revoked = reader.revocation();
        client.write_all(&[0, 3, 1]).await.expect("partial frame");
        client.shutdown().await.expect("close writer");
        timeout(Duration::from_secs(3), revoked.changed())
            .await
            .expect("notice")
            .expect("watch");
        assert!(*revoked.borrow());
        assert!(frames.recv().await.expect("failure").is_err());
        drop(writer);
        drop(reader);
    }

    #[tokio::test]
    async fn split_reader_drop_notifies_even_without_a_peer_reply() {
        let (peer, _client) = pair();
        let (_writer, _frames, reader) = peer.split();
        let mut revoked = reader.revocation();
        drop(reader);
        timeout(Duration::from_secs(1), revoked.changed())
            .await
            .expect("notice")
            .expect("watch");
        assert!(*revoked.borrow());
    }

    #[tokio::test]
    async fn overflowing_idle_frame_queue_signals_loss_and_closes_on_drop() {
        let (peer, mut client) = pair();
        let (writer, _frames, reader) = peer.split();
        let mut revoked = reader.revocation();
        for _ in 0..17 {
            client.write_all(&[0, 1, 9]).await.expect("bounded frame");
        }
        timeout(Duration::from_secs(3), revoked.changed())
            .await
            .expect("overflow notice")
            .expect("watch");
        assert!(*revoked.borrow());
        drop(reader);
        drop(writer);
        let mut byte = [0];
        assert_eq!(
            timeout(Duration::from_secs(3), client.read(&mut byte))
                .await
                .expect("closed")
                .expect("read"),
            0
        );
    }

    #[tokio::test]
    async fn cancelled_read_closes_the_stream() {
        let (peer, mut client) = pair();
        client.write_all(&[0]).await.expect("partial prefix");
        assert!(timeout(Duration::from_millis(30), peer.receive()).await.is_err());
        let mut byte = [0];
        assert_eq!(client.read(&mut byte).await.expect("closed stream"), 0);
    }

    #[tokio::test]
    async fn complete_boundary_frames_pass_and_bad_sends_close() {
        let (peer, mut client) = pair();
        client.write_all(&[0, 1, 7]).await.expect("minimum frame");
        let (peer, data) = peer.receive().await.expect("minimum");
        assert_eq!(data, [7]);
        let mut maximum = vec![1, 0];
        maximum.extend_from_slice(&[42; 256]);
        client.write_all(&maximum).await.expect("maximum frame");
        let (peer, data) = peer.receive().await.expect("maximum");
        assert_eq!(data, [42; 256]);
        assert!(peer.send(&[0; 257]).await.is_err());
        let mut byte = [0];
        assert_eq!(client.read(&mut byte).await.expect("closed stream"), 0);
    }

    #[tokio::test]
    async fn pathname_listener_authenticates_the_connecting_uid() {
        use std::{fs, os::unix::fs::DirBuilderExt, time::SystemTime};
        use tokio::net::UnixListener;

        let unique = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).expect("clock").as_nanos();
        let dir = std::env::temp_dir().join(format!("aurora-broker-test-{}-{unique}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).expect("private temporary directory");
        let socket = dir.join("s");
        let listener = UnixListener::bind(&socket).expect("local pathname listener");
        let (client, accepted) = tokio::join!(UnixStream::connect(&socket), listener.accept());
        let mut client = client.expect("connect");
        let (stream, _) = accepted.expect("accept");
        let uid = stream.peer_cred().expect("peer identity").uid();
        assert_ne!(uid, 0, "run broker transport tests as a dedicated non-root test user");
        let peer = Peer::authenticate(stream, uid).expect("authorized peer");
        client.write_all(&[0, 1, 9]).await.expect("write");
        let (_peer, data) = peer.receive().await.expect("receive");
        assert_eq!(data, [9]);
        drop(listener);
        fs::remove_file(socket).expect("remove socket");
        fs::remove_dir(dir).expect("remove temporary directory");
    }
}
