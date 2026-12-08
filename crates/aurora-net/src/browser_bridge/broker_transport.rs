//! Linux-only, disconnected broker transport foundation.
//!
//! This does not create or accept a listener, redeem tickets, or authorize a
//! viewer session. A future caller must provision and verify the private
//! socket path and restrict concurrency before handing over an accepted stream.
//! See Linux unix(7) SO_PEERCRED and Tokio UnixStream::peer_cred.

use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

/// Bound the complete frame, not just individual reads, to prevent slow peers.
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

/// An authenticated local process, not an authenticated account or session.
/// It intentionally does not implement Debug or expose its socket.
pub struct Peer {
    stream: UnixStream,
}

impl Peer {
    /// Only a configured non-root service UID may use this transport. Failure
    /// closes the supplied stream; no filesystem permissions are implied.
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
            let mut data = vec![0; len];
            self.stream.read_exact(&mut data).await?;
            Ok(data)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "frame timeout"))??;
        Ok((self, frame))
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

    fn pair() -> Option<(Peer, UnixStream)> {
        let (a, b) = UnixStream::pair().expect("local pair");
        let uid = a.peer_cred().expect("peer identity").uid();
        if uid == 0 {
            return None;
        }
        Some((Peer::authenticate(a, uid).expect("authorized peer"), b))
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
        let Some((peer, mut client)) = pair() else { return };
        client.write_all(&[0, 3, 1, 2, 3]).await.expect("write");
        let (peer, frame) = peer.receive().await.expect("receive");
        assert_eq!(frame, [1, 2, 3]);
        let _peer = peer.send(&[4, 5]).await.expect("send");
        let mut reply = [0; 4];
        client.read_exact(&mut reply).await.expect("reply");
        assert_eq!(reply, [0, 2, 4, 5]);
    }

    #[tokio::test]
    async fn refuses_oversized_empty_and_incomplete_frames() {
        for bytes in [&[0, 0][..], &[1, 1][..], &[0, 2, 1][..]] {
            let Some((peer, mut client)) = pair() else { return };
            client.write_all(bytes).await.expect("write");
            client.shutdown().await.expect("shutdown");
            assert!(peer.receive().await.is_err());
        }
    }

    #[tokio::test]
    async fn idle_peer_times_out() {
        let Some((peer, _client)) = pair() else { return };
        assert!(matches!(peer.receive().await, Err(e) if e.kind() == io::ErrorKind::TimedOut));
    }
}
