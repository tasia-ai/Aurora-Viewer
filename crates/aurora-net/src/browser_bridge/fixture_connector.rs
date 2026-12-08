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

/// Caller-supplied monotonic timestamps; rollback and expiry fail closed.
pub trait FixtureTime: Copy + Ord {
    fn elapsed_since(self, start: Self) -> Option<Duration>;
}

impl FixtureTime for Instant {
    fn elapsed_since(self, start: Self) -> Option<Duration> {
        self.checked_duration_since(start)
    }
}

impl FixtureTime for Duration {
    fn elapsed_since(self, start: Self) -> Option<Duration> {
        self.checked_sub(start)
    }
}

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
    InvalidLoginResponse,
}

/// Inspection result only: never a usable session or a viewer login event.
#[derive(Debug, Eq, PartialEq)]
pub enum SyntheticLogin {
    ParsedSuccess,
    Refused,
}

/// The pinned peer is a simulated identity, not permission to open a socket.
/// No URL or hostname is resolved or accepted by this API.
pub struct Connector<C, A, T = Instant> {
    context: C,
    authority: A,
    peer: SocketAddr,
    fixtures: &'static [Fixture],
    start: T,
    last_request: T,
    requests: usize,
    closed: bool,
}

impl<C, A: FixtureAuthority<C>, T: FixtureTime> Connector<C, A, T> {
    pub fn new(context: C, authority: A, peer: SocketAddr, fixtures: &'static [Fixture], now: T) -> Result<Self, Error> {
        if !peer.ip().is_loopback() || peer.port() == 0 || fixtures.len() > MAX_REQUESTS {
            return Err(Error::Denied);
        }
        for (index, fixture) in fixtures.iter().enumerate() {
            if fixture.request.len() > MAX_BODY
                || fixture.response.len() > MAX_RESPONSE
                || fixtures[..index]
                    .iter()
                    .any(|other| other.kind == fixture.kind && other.request == fixture.request)
            {
                return Err(Error::Limit);
            }
        }
        Ok(Self {
            context,
            authority,
            peer,
            fixtures,
            start: now,
            last_request: now,
            requests: 0,
            closed: false,
        })
    }

    /// Matching the pinned peer and a fixed payload is not authorization.
    /// Every failure permanently closes the connector.
    pub fn request(&mut self, peer: SocketAddr, kind: Kind, body: &[u8], now: T) -> Result<&'static [u8], Error> {
        let result = self.check(peer, kind, body, now);
        if result.is_err() {
            self.closed = true;
        }
        result
    }

    /// Exercise the native XML-RPC/login parser using only a configured
    /// in-memory fixture. No session or server-provided URL is exposed.
    pub fn inspect_login(&mut self, peer: SocketAddr, body: &[u8], now: T) -> Result<SyntheticLogin, Error> {
        let response = self.request(peer, Kind::Login, body, now)?;
        match crate::login::inspect_synthetic_login(response, self.peer) {
            Ok(true) => Ok(SyntheticLogin::ParsedSuccess),
            Ok(false) => Ok(SyntheticLogin::Refused),
            Err(()) => {
                self.closed = true;
                Err(Error::InvalidLoginResponse)
            }
        }
    }

    fn check(&mut self, peer: SocketAddr, kind: Kind, body: &[u8], now: T) -> Result<&'static [u8], Error> {
        if self.closed || peer != self.peer || !self.authority.permits(&self.context, kind, self.peer) {
            return Err(Error::Denied);
        }
        if now < self.last_request || now.elapsed_since(self.start).is_none_or(|age| age >= LIFETIME) {
            return Err(Error::Expired);
        }
        self.last_request = now;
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
    fn injected_duration_clock_enforces_expiry_and_rollback() {
        let peer = "127.0.0.1:1234".parse().unwrap();
        let flag = Arc::new(AtomicBool::new(true));
        let start = Duration::from_secs(10);
        let mut c = Connector::new(1, Authority(Arc::clone(&flag)), peer, FIXTURES, start).unwrap();
        assert_eq!(
            c.request(peer, Kind::Login, b"synthetic-login", start),
            Ok(&b"synthetic-session"[..])
        );
        assert_eq!(
            c.request(peer, Kind::Login, b"synthetic-login", start - Duration::from_secs(1)),
            Err(Error::Expired)
        );
        assert_eq!(c.request(peer, Kind::Login, b"synthetic-login", start), Err(Error::Denied));
        let mut c = Connector::new(1, Authority(flag), peer, FIXTURES, start).unwrap();
        assert_eq!(
            c.request(peer, Kind::Login, b"synthetic-login", start + LIFETIME),
            Err(Error::Expired)
        );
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

    #[test]
    fn authorities_and_failures_are_isolated_between_connectors() {
        let now = Instant::now();
        let peer = "127.0.0.1:1234".parse().unwrap();
        let first = Arc::new(AtomicBool::new(true));
        let second = Arc::new(AtomicBool::new(true));
        let mut a = connector(&first, now);
        let mut b = connector(&second, now);
        first.store(false, Ordering::Relaxed);
        assert_eq!(a.request(peer, Kind::Login, b"synthetic-login", now), Err(Error::Denied));
        assert_eq!(
            b.request(peer, Kind::Login, b"synthetic-login", now),
            Ok(b"synthetic-session".as_slice())
        );
        assert_eq!(b.request(peer, Kind::Capability, b"redirect", now), Err(Error::Redirect));
        assert_eq!(b.request(peer, Kind::Login, b"synthetic-login", now), Err(Error::Denied));
        let mut wrong_context = Connector::new(2, Authority(second), peer, FIXTURES, now).unwrap();
        assert_eq!(
            wrong_context.request(peer, Kind::Login, b"synthetic-login", now),
            Err(Error::Denied)
        );
    }

    #[test]
    fn time_rollback_and_expiry_close_the_session_permanently() {
        let now = Instant::now();
        let peer = "127.0.0.1:1234".parse().unwrap();
        let live = Arc::new(AtomicBool::new(true));
        let mut c = connector(&live, now);
        assert!(
            c.request(peer, Kind::Login, b"synthetic-login", now + Duration::from_secs(2))
                .is_ok()
        );
        assert_eq!(
            c.request(peer, Kind::Login, b"synthetic-login", now + Duration::from_secs(1)),
            Err(Error::Expired)
        );
        assert_eq!(
            c.request(peer, Kind::Login, b"synthetic-login", now + Duration::from_secs(3)),
            Err(Error::Denied)
        );
        let mut c = connector(&live, now);
        assert!(
            c.request(peer, Kind::Login, b"synthetic-login", now + LIFETIME - Duration::from_nanos(1))
                .is_ok()
        );
        assert_eq!(
            c.request(peer, Kind::Login, b"synthetic-login", now + LIFETIME),
            Err(Error::Expired)
        );
        assert_eq!(c.request(peer, Kind::Login, b"synthetic-login", now), Err(Error::Denied));
    }

    #[test]
    fn fixture_configuration_rejects_ambiguous_or_oversized_entries() {
        static DUPLICATE: &[Fixture] = &[
            Fixture {
                kind: Kind::Login,
                request: b"same",
                status: 200,
                response: b"first",
            },
            Fixture {
                kind: Kind::Login,
                request: b"same",
                status: 302,
                response: b"second",
            },
        ];
        static LARGE_REQUEST: &[Fixture] = &[Fixture {
            kind: Kind::Login,
            request: &[0; MAX_BODY + 1],
            status: 200,
            response: b"",
        }];
        static LARGE_RESPONSE: &[Fixture] = &[Fixture {
            kind: Kind::Login,
            request: b"",
            status: 200,
            response: &[0; MAX_RESPONSE + 1],
        }];
        static MAXIMUM: &[Fixture] = &[Fixture {
            kind: Kind::Login,
            request: &[0; MAX_BODY],
            status: 200,
            response: &[0; MAX_RESPONSE],
        }];
        let now = Instant::now();
        let peer = "127.0.0.1:1234".parse().unwrap();
        let live = Arc::new(AtomicBool::new(true));
        for fixtures in [DUPLICATE, LARGE_REQUEST, LARGE_RESPONSE] {
            assert!(matches!(
                Connector::new(1, Authority(Arc::clone(&live)), peer, fixtures, now),
                Err(Error::Limit)
            ));
        }
        let mut c = Connector::new(1, Authority(live), peer, MAXIMUM, now).unwrap();
        assert_eq!(c.request(peer, Kind::Login, &[0; MAX_BODY], now).unwrap().len(), MAX_RESPONSE);
    }

    #[test]
    fn synthetic_login_uses_real_xmlrpc_and_login_parsing_without_returning_a_session() {
        static LOGIN_FIXTURES: &[Fixture] = &[
            Fixture {
                kind: Kind::Login,
                request: b"success",
                status: 200,
                response: b"<methodResponse><params><param><value><struct>\
                    <member><name>login</name><value><string>true</string></value></member>\
                    <member><name>agent_id</name><value><string>00000000-0000-0000-0000-000000000001</string></value></member>\
                    <member><name>sim_ip</name><value><string>127.0.0.1</string></value></member>\
                    <member><name>sim_port</name><value><int>1234</int></value></member>\
                    <member><name>seed_capability</name><value><string>https://invalid.example/never-fetched</string></value></member>\
                    </struct></value></param></params></methodResponse>",
            },
            Fixture {
                kind: Kind::Login,
                request: b"refused",
                status: 200,
                response: b"<methodResponse><params><param><value><struct>\
                    <member><name>login</name><value><string>false</string></value></member>\
                    <member><name>reason</name><value><string>presence</string></value></member>\
                    </struct></value></param></params></methodResponse>",
            },
            Fixture {
                kind: Kind::Login,
                request: b"redirect",
                status: 200,
                response: b"<methodResponse><params><param><value><struct>\
                    <member><name>login</name><value><string>indeterminate</string></value></member>\
                    <member><name>next_url</name><value><string>https://invalid.example/never-followed</string></value></member>\
                    </struct></value></param></params></methodResponse>",
            },
            Fixture {
                kind: Kind::Login,
                request: b"malformed",
                status: 200,
                response: b"not xml",
            },
        ];
        let now = Instant::now();
        let peer = "127.0.0.1:1234".parse().unwrap();
        let live = Arc::new(AtomicBool::new(true));
        let make = |peer| Connector::new(1, Authority(Arc::clone(&live)), peer, LOGIN_FIXTURES, now).unwrap();
        let mut c = make(peer);
        assert_eq!(c.inspect_login(peer, b"success", now), Ok(SyntheticLogin::ParsedSuccess));
        assert_eq!(c.inspect_login(peer, b"refused", now), Ok(SyntheticLogin::Refused));
        assert_eq!(c.inspect_login(peer, b"redirect", now), Err(Error::InvalidLoginResponse));
        assert_eq!(c.inspect_login(peer, b"success", now), Err(Error::Denied));
        assert_eq!(make(peer).inspect_login(peer, b"malformed", now), Err(Error::InvalidLoginResponse));
        let wrong_peer = "127.0.0.1:1235".parse().unwrap();
        assert_eq!(
            make(wrong_peer).inspect_login(wrong_peer, b"success", now),
            Err(Error::InvalidLoginResponse)
        );
        live.store(false, Ordering::Relaxed);
        assert_eq!(make(peer).inspect_login(peer, b"success", now), Err(Error::Denied));
    }
}
