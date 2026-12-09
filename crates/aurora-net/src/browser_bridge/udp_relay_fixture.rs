//! Test-only one-way relay. Framing is not authentication or body validation.
//! A send already started when cancellation occurs cannot be retracted.
//! Neither socket addresses nor this fixture are exposed by production code.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

use super::{lludp_validation::parse_datagram, login_attempt::BoundSession};

const MAX_DATAGRAM: usize = 1200;
const MAX_PACKETS: usize = 32;
const MAX_BYTES: usize = 4096;
const MAX_DURATION: Duration = Duration::from_secs(2);
// Large enough to observe any IPv4 UDP payload without silent truncation.
const RECEIVE_BUFFER: usize = 65_536;

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Cancelled,
    Deadline,
    Limit,
    Io,
    InvalidEndpoint,
}

fn local(socket: &UdpSocket) -> Option<SocketAddr> {
    let address = socket.local_addr().ok()?;
    (address.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST) && address.port() != 0).then_some(address)
}

// Both endpoints must be already-bound synthetic sockets, not addresses supplied
// by network input. All received datagrams, including rejected ones, consume
// packet and byte budgets. No queue or destination switching is present.
async fn relay(session: &BoundSession, ingress: &UdpSocket, source: &UdpSocket, destination: &UdpSocket, lifetime: Duration) -> Stop {
    let (Some(ingress_addr), Some(source_addr), Some(destination_addr)) = (local(ingress), local(source), local(destination)) else {
        return Stop::InvalidEndpoint;
    };
    if ingress_addr == source_addr || ingress_addr == destination_addr || source_addr == destination_addr {
        return Stop::InvalidEndpoint;
    }
    let deadline = Instant::now() + lifetime.min(MAX_DURATION);
    let mut buffer = vec![0; RECEIVE_BUFFER];
    let mut packets = 0usize;
    let mut bytes = 0usize;
    loop {
        if session.is_closed() {
            return Stop::Cancelled;
        }
        if Instant::now() >= deadline {
            return Stop::Deadline;
        }
        let received = tokio::select! {
            biased;
            _ = session.cancelled() => return Stop::Cancelled,
            result = tokio::time::timeout_at(deadline.into(), ingress.recv_from(&mut buffer)) => {
                match result {
                    Err(_) => return Stop::Deadline,
                    Ok(Err(_)) => return Stop::Io,
                    Ok(Ok(value)) => value,
                }
            }
        };
        let (len, from) = received;
        packets += 1;
        bytes = bytes.saturating_add(len);
        if packets > MAX_PACKETS || bytes > MAX_BYTES || len > MAX_DATAGRAM {
            return Stop::Limit;
        }
        if from != source_addr || parse_datagram(&buffer[..len]).is_err() {
            continue;
        }
        loop {
            tokio::select! {
                biased;
                _ = session.cancelled() => return Stop::Cancelled,
                result = tokio::time::timeout_at(deadline.into(), ingress.writable()) => {
                    match result {
                        Err(_) => return Stop::Deadline,
                        Ok(Err(_)) => return Stop::Io,
                        Ok(Ok(())) => {}
                    }
                }
            }
            // An in-flight OS send is not revocable.
            if session.is_closed() {
                return Stop::Cancelled;
            }
            if Instant::now() >= deadline {
                return Stop::Deadline;
            }
            match ingress.try_send_to(&buffer[..len], destination_addr) {
                Ok(n) if n == len => break,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                _ => return Stop::Io,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurora_msg::{msgs::UseCircuitCode, packet::build_packet};
    use std::sync::Arc;

    async fn socket() -> UdpSocket {
        let socket = UdpSocket::bind("127.0.0.1:0").await.expect("loopback socket");
        socket.writable().await.expect("writable socket");
        socket
    }

    fn packet() -> Vec<u8> {
        let mut bytes = Vec::new();
        build_packet(&UseCircuitCode::default(), 1, false, false, &[], &mut bytes);
        bytes
    }

    #[tokio::test]
    async fn udp_relay_fixture_pins_source_and_cancels_with_session() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let ingress = Arc::new(socket().await);
        let source = Arc::new(socket().await);
        let target = Arc::new(socket().await);
        let intruder = socket().await;
        let addr = ingress.local_addr().unwrap();
        let wire = packet();
        let task_session = Arc::clone(&session);
        let (i, s, t) = (Arc::clone(&ingress), Arc::clone(&source), Arc::clone(&target));
        let task = tokio::spawn(async move { relay(&task_session, &i, &s, &t, MAX_DURATION).await });
        source.try_send_to(&wire, addr).unwrap();
        let mut buffer = [0; MAX_DATAGRAM];
        tokio::time::timeout(Duration::from_secs(1), target.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        session.close();
        intruder.try_send_to(&wire, addr).unwrap();
        source.try_send_to(&wire, addr).unwrap();
        assert_eq!(task.await.unwrap(), Stop::Cancelled);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), target.recv_from(&mut buffer))
                .await
                .is_err()
        );
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn udp_relay_fixture_forwards_only_pinned_source_and_bounds_oversize() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let ingress = Arc::new(socket().await);
        let source = Arc::new(socket().await);
        let target = Arc::new(socket().await);
        let intruder = socket().await;
        let addr = ingress.local_addr().unwrap();
        let task_session = Arc::clone(&session);
        let (i, s, t) = (Arc::clone(&ingress), Arc::clone(&source), Arc::clone(&target));
        let task = tokio::spawn(async move { relay(&task_session, &i, &s, &t, MAX_DURATION).await });
        let wire = packet();
        intruder.try_send_to(&wire, addr).unwrap();
        let mut buffer = [0; MAX_DATAGRAM];
        assert!(
            tokio::time::timeout(Duration::from_millis(50), target.recv_from(&mut buffer))
                .await
                .is_err()
        );
        source.try_send_to(&wire, addr).unwrap();
        let (len, from) = tokio::time::timeout(Duration::from_secs(1), target.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(from, addr);
        assert_eq!(&buffer[..len], wire);
        source.try_send_to(&vec![1; MAX_DATAGRAM + 1], addr).unwrap();
        assert_eq!(task.await.unwrap(), Stop::Limit);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn udp_relay_fixture_stops_at_deadline_and_packet_budget() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let ingress = socket().await;
        let source = socket().await;
        let target = socket().await;
        assert_eq!(
            relay(&session, &ingress, &source, &target, Duration::from_millis(10)).await,
            Stop::Deadline
        );
        let addr = ingress.local_addr().unwrap();
        for _ in 0..=MAX_PACKETS {
            source.try_send_to(&[0; 6], addr).unwrap();
        }
        assert_eq!(relay(&session, &ingress, &source, &target, MAX_DURATION).await, Stop::Limit);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn udp_relay_fixture_counts_rejected_source_bytes() {
        let (worker, db, dir) = super::super::broker_database::tests::fixture();
        let session = Arc::new(worker.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap());
        let ingress = socket().await;
        let source = socket().await;
        let target = socket().await;
        let intruder = socket().await;
        let addr = ingress.local_addr().unwrap();
        for _ in 0..5 {
            intruder.try_send_to(&[0; MAX_DATAGRAM], addr).unwrap();
        }
        assert_eq!(relay(&session, &ingress, &source, &target, MAX_DURATION).await, Stop::Limit);
        drop(session);
        drop(worker);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
