//! Private, connection-scoped client for the broker control protocol.
//!
//! Confirmation is only an assertion by this process, not authenticated user
//! consent. This client grants no network or grid authority. The configured
//! non-root broker UID must be dedicated: peer credentials identify the socket
//! peer at connection time, not an executable or a later descriptor recipient.

use std::{io, path::Path, time::Duration};
use tokio::{net::UnixStream, time::timeout};

use super::broker_transport::{Peer, ReaderTask, Writer};

const DEADLINE: Duration = Duration::from_secs(2);
const HEARTBEAT: Duration = Duration::from_millis(500);

/// Sole owner of the connection and its one attempt. Dropping this value, or
/// cancelling any consuming operation, closes the connection and its authority.
pub struct Client {
    writer: Writer,
    frames: tokio::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    _reader: ReaderTask,
    attempt: Option<Attempt>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_bridge::{broker_database, broker_session};
    use tokio::net::UnixListener;

    struct Authority(Option<broker_session::BoundSession>);

    impl broker_session::Authority for Authority {
        type Session = broker_session::BoundSession;

        async fn redeem(&mut self, _: &[u8]) -> Option<Self::Session> {
            self.0.take()
        }

        async fn live(&mut self, session: &Self::Session) -> bool {
            session.live().await
        }
    }

    #[tokio::test]
    async fn real_broker_control_replay_and_shutdown() {
        let (worker, db, dir) = broker_database::tests::fixture();
        let session = worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let (worker2, db2, dir2) = broker_database::tests::fixture();
        let session2 = worker2.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
        let socket = dir.join("client-test.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let uid = UnixStream::pair().unwrap().0.peer_cred().unwrap().uid();
        assert_ne!(uid, 0, "run as non-root");
        let server = tokio::spawn(async move {
            let (s1, _) = listener.accept().await.unwrap();
            let first = tokio::spawn(broker_session::run(Peer::authenticate(s1, uid).unwrap(), Authority(Some(session))));
            let (s2, _) = listener.accept().await.unwrap();
            let second = tokio::spawn(broker_session::run(Peer::authenticate(s2, uid).unwrap(), Authority(Some(session2))));
            (first.await.unwrap(), second.await.unwrap())
        });
        let one = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let two = Client::connect(&socket, uid, &[b'x'; 43]).await.unwrap();
        let one = one.create("http://example.invalid/login").await.unwrap();
        let mut two = two.create("http://example.invalid/login").await.unwrap();
        let mut replay = vec![4];
        replay.extend_from_slice(&one.attempt.as_ref().unwrap().id);
        assert!(two.exchange(&replay, 4).await.is_err());
        drop(two);
        let warning = one.warning().unwrap().to_owned();
        let one = one.heartbeat().await.unwrap().confirm_untrusted(&warning).await.unwrap();
        let one = one.cancel().await.unwrap();
        assert!(one.warning().is_none());
        drop(one);
        let (a, b) = timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
        assert!(a.is_err() && b.is_err());
        drop((worker, db, worker2, db2));
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }
}

struct Attempt {
    id: [u8; 16],
    warning: String,
    confirmed: bool,
}

fn rejected() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "broker control rejected")
}

impl Client {
    /// Connect only to a trusted operator-provisioned private socket. A ticket
    /// is redeemed once, on this connection, and is never retained or logged.
    pub async fn connect(path: &Path, broker_uid: u32, ticket: &[u8]) -> io::Result<Self> {
        if broker_uid == 0 || ticket.len() != 43 || !ticket.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-') {
            return Err(rejected());
        }
        let stream = timeout(DEADLINE, UnixStream::connect(path)).await.map_err(|_| rejected())??;
        let peer = Peer::authenticate(stream, broker_uid)?;
        let peer = peer.send(&[&[1][..], ticket].concat()).await?;
        let (peer, reply) = peer.receive().await?;
        if reply != [1] {
            return Err(rejected());
        }
        let (writer, frames, reader) = peer.split();
        Ok(Self {
            writer,
            frames,
            _reader: reader,
            attempt: None,
        })
    }

    /// Request a warning. The returned text is untrusted broker data, not a
    /// user confirmation; it must not be logged.
    pub async fn create(mut self, url: &str) -> io::Result<Self> {
        if self.attempt.is_some() || !super::broker_frame::allowed(1 + url.len()) {
            return Err(rejected());
        }
        let mut frame = vec![3];
        frame.extend_from_slice(url.as_bytes());
        let reply = self.exchange(&frame, 3).await?;
        if reply.len() <= 18 || reply[17] != 1 {
            return Err(rejected());
        }
        let id = reply[1..17].try_into().map_err(|_| rejected())?;
        let warning = std::str::from_utf8(&reply[18..]).map_err(|_| rejected())?.to_owned();
        self.attempt = Some(Attempt {
            id,
            warning,
            confirmed: false,
        });
        Ok(self)
    }

    pub fn warning(&self) -> Option<&str> {
        self.attempt.as_ref().map(|a| a.warning.as_str())
    }

    /// Sends an assertion only. Until authenticated UI is integrated, a
    /// successful response must never be treated as proof of user consent.
    pub async fn confirm_untrusted(mut self, displayed: &str) -> io::Result<Self> {
        let attempt = self.attempt.as_ref().ok_or_else(rejected)?;
        if attempt.confirmed || displayed != attempt.warning || !super::broker_frame::allowed(17 + displayed.len()) {
            return Err(rejected());
        }
        let mut frame = vec![5];
        frame.extend_from_slice(&attempt.id);
        frame.extend_from_slice(displayed.as_bytes());
        if self.exchange(&frame, 5).await? != [5] {
            return Err(rejected());
        }
        self.attempt.as_mut().ok_or_else(rejected)?.confirmed = true;
        Ok(self)
    }

    pub async fn cancel(mut self) -> io::Result<Self> {
        let attempt = self.attempt.as_ref().ok_or_else(rejected)?;
        let mut frame = vec![4];
        frame.extend_from_slice(&attempt.id);
        if self.exchange(&frame, 4).await? != [4] {
            return Err(rejected());
        }
        self.attempt = None;
        Ok(self)
    }

    /// Call at least once per second while idle. Missing the broker's deadline
    /// closes the connection; a disconnected client is never reusable.
    pub async fn heartbeat(mut self) -> io::Result<Self> {
        if self.exchange(&[2], 2).await? != [2] {
            return Err(rejected());
        }
        Ok(self)
    }

    async fn exchange(&mut self, frame: &[u8], expected: u8) -> io::Result<Vec<u8>> {
        self.writer.send(frame).await?;
        let mut outstanding = 0usize;
        let mut response = None;
        let mut interval = tokio::time::interval(HEARTBEAT);
        interval.tick().await;
        timeout(DEADLINE, async {
            loop {
                tokio::select! {
                    reply = self.frames.recv() => {
                        let reply = reply.ok_or_else(rejected)??;
                        if reply == [2] && expected != 2 && outstanding > 0 {
                            outstanding -= 1;
                            if let Some(response) = response.take() {
                                return Ok(response);
                            }
                        } else if reply.first() == Some(&expected) && response.is_none() {
                            if outstanding == 0 {
                                return Ok(reply);
                            }
                            response = Some(reply);
                        } else {
                            return Err(rejected());
                        }
                    }
                    _ = interval.tick(), if expected != 2 && outstanding == 0 => {
                        self.writer.send(&[2]).await?;
                        outstanding += 1;
                    }
                }
            }
        })
        .await
        .map_err(|_| rejected())?
    }
}
