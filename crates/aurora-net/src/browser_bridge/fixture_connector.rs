//! In-memory login/capability fixtures only. This module has no socket or DNS
//! integration and is not an HTTP proxy or a production grid connector.

use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

const MAX_BODY: usize = 4096;
const MAX_RESPONSE: usize = 8192;
const MAX_REQUESTS: usize = 16;
const LIFETIME: Duration = Duration::from_secs(30);

/// Routes and payloads are fixed by trusted local fixture code, not a browser.
/// Only synthetic request bodies may be supplied here; never use credentials.
pub struct Fixture {
    pub kind: Kind,
    pub request: &'static [u8],
    pub status: u16,
    pub response: &'static [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Login,
    Capability,
}

/// Authority is independent of route matching and is checked on every request.
pub trait FixtureAuthority<C> {
    fn permits(&self, context: &C, kind: Kind, pinned_peer: SocketAddr) -> bool;
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Denied,
    Expired,
    Limit,
    NoFixture,
    Redirect,
}

/// The pinned peer is a simulated identity, not permission to open a socket.
/// No URL or hostname is resolved or accepted by this API.
pub struct Connector<C, A> {
    context: C,
    authority: A,
    peer: SocketAddr,
    fixtures: &'static [Fixture],
    start: Instant,
    requests: usize,
    closed: bool,
}

impl<C, A: FixtureAuthority<C>> Connector<C, A> {
    pub fn new(context: C, authority: A, peer: SocketAddr, fixtures: &'static [Fixture], now: Instant) -> Result<Self, Error> {
        if !peer.ip().is_loopback() || peer.port() == 0 || fixtures.len() > MAX_REQUESTS {
            return Err(Error::Denied);
        }
        Ok(Self {
            context,
            authority,
            peer,
            fixtures,
            start: now,
            requests: 0,
            closed: false,
        })
    }

    /// Matching the pinned peer and a fixed payload is not authorization.
    /// Every failure permanently closes the connector.
    pub fn request(&mut self, peer: SocketAddr, kind: Kind, body: &[u8], now: Instant) -> Result<&'static [u8], Error> {
        let result = self.check(peer, kind, body, now);
        if result.is_err() {
            self.closed = true;
        }
        result
    }

    fn check(&mut self, peer: SocketAddr, kind: Kind, body: &[u8], now: Instant) -> Result<&'static [u8], Error> {
        if self.closed || peer != self.peer || !self.authority.permits(&self.context, kind, self.peer) {
            return Err(Error::Denied);
        }
        if now.checked_duration_since(self.start).is_none_or(|age| age >= LIFETIME) {
            return Err(Error::Expired);
        }
        if self.requests >= MAX_REQUESTS || body.len() > MAX_BODY {
            return Err(Error::Limit);
        }
        self.requests += 1;
        let fixture = self
            .fixtures
            .iter()
            .find(|f| f.kind == kind && f.request == body)
            .ok_or(Error::NoFixture)?;
        if (300..400).contains(&fixture.status) {
            return Err(Error::Redirect);
        }
        if !(200..300).contains(&fixture.status) || fixture.response.len() > MAX_RESPONSE {
            return Err(Error::Limit);
        }
        Ok(fixture.response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct Authority(Arc<AtomicBool>);
    impl FixtureAuthority<u8> for Authority {
        fn permits(&self, context: &u8, _: Kind, _: SocketAddr) -> bool {
            *context == 1 && self.0.load(Ordering::Relaxed)
        }
    }
    static FIXTURES: &[Fixture] = &[
        Fixture {
            kind: Kind::Login,
            request: b"synthetic-login",
            status: 200,
            response: b"synthetic-session",
        },
        Fixture {
            kind: Kind::Capability,
            request: b"synthetic-cap",
            status: 200,
            response: b"synthetic-response",
        },
        Fixture {
            kind: Kind::Capability,
            request: b"redirect",
            status: 302,
            response: b"",
        },
    ];
    fn connector(flag: &Arc<AtomicBool>, now: Instant) -> Connector<u8, Authority> {
        Connector::new(1, Authority(Arc::clone(flag)), "127.0.0.1:1234".parse().unwrap(), FIXTURES, now).unwrap()
    }
    #[test]
    fn synthetic_requests_are_pinned_authorized_and_revocable() {
        let now = Instant::now();
        let peer = "127.0.0.1:1234".parse().unwrap();
        let live = Arc::new(AtomicBool::new(true));
        let mut c = connector(&live, now);
        assert_eq!(
            c.request(peer, Kind::Login, b"synthetic-login", now),
            Ok(b"synthetic-session".as_slice())
        );
        assert_eq!(
            c.request(peer, Kind::Capability, b"synthetic-cap", now),
            Ok(b"synthetic-response".as_slice())
        );
        live.store(false, Ordering::Relaxed);
        assert_eq!(c.request(peer, Kind::Login, b"synthetic-login", now), Err(Error::Denied));
        live.store(true, Ordering::Relaxed);
        assert_eq!(c.request(peer, Kind::Login, b"synthetic-login", now), Err(Error::Denied));
        let mut c = connector(&live, now);
        assert_eq!(
            c.request("127.0.0.1:1235".parse().unwrap(), Kind::Login, b"synthetic-login", now),
            Err(Error::Denied)
        );
        assert!(Connector::new(1, Authority(live), "192.0.2.1:1234".parse().unwrap(), FIXTURES, now).is_err());
    }
    #[test]
    fn redirects_unknowns_limits_and_expiry_fail_closed() {
        let now = Instant::now();
        let peer = "127.0.0.1:1234".parse().unwrap();
        let live = Arc::new(AtomicBool::new(true));
        assert_eq!(
            connector(&live, now).request(peer, Kind::Capability, b"redirect", now),
            Err(Error::Redirect)
        );
        assert_eq!(
            connector(&live, now).request(peer, Kind::Login, b"unknown", now),
            Err(Error::NoFixture)
        );
        assert_eq!(
            connector(&live, now).request(peer, Kind::Login, &vec![0; MAX_BODY + 1], now),
            Err(Error::Limit)
        );
        assert_eq!(
            connector(&live, now).request(peer, Kind::Login, b"synthetic-login", now + LIFETIME),
            Err(Error::Expired)
        );
        let mut c = connector(&live, now);
        for _ in 0..MAX_REQUESTS {
            assert!(c.request(peer, Kind::Login, b"synthetic-login", now).is_ok());
        }
        assert_eq!(c.request(peer, Kind::Login, b"synthetic-login", now), Err(Error::Limit));
    }
}
