//! In-memory authorization for one login attempt, not network authorization.
//!
//! Only a trusted broker-side session may implement `Session`. In particular,
//! browser messages must never implement or construct this authority. There is
//! no production implementation, endpoint, transport, or deployment switch.
//! A future integration must also enforce DNS/address policy, pinned transport,
//! egress firewall rules, and session revocation while a request is in flight.

use std::time::{Duration, Instant};

const MAX_GRANT_LIFETIME: Duration = Duration::from_secs(30);

/// Broker-internal authority. HTTP confirmation must be consumed atomically
/// and must have been obtained for this attempt and the entire canonical URI.
/// `live` must recheck the same authenticated session, including revocation.
pub(super) trait Session {
    fn live(&self) -> bool;
    fn consume_http_confirmation(&self, canonical_uri: &str) -> bool;
}

/// The default broker authority admits nothing.
pub(super) struct DenyAll;

impl Session for DenyAll {
    fn live(&self) -> bool {
        false
    }

    fn consume_http_confirmation(&self, _: &str) -> bool {
        false
    }
}

/// Neither cloneable nor deserializable. Bound by reference to the session
/// that issued it; the private fields prevent constructing a forged grant.
pub(super) struct Grant<'a, S: Session> {
    session: &'a S,
    uri: reqwest::Url,
    expires: Instant,
}

fn canonical_uri(input: &str) -> Option<reqwest::Url> {
    let uri = reqwest::Url::parse(input).ok()?;
    if !matches!(uri.scheme(), "http" | "https")
        || uri.host_str().is_none()
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || uri.port() == Some(0)
    {
        return None;
    }
    Some(uri)
}

impl<'a, S: Session> Grant<'a, S> {
    /// Called only from the trusted broker side, after its session validation.
    /// The confirmation is consumed before granting and cannot be reused even
    /// if a later check fails.
    pub(super) fn issue(session: &'a S, input: &str, lifetime: Duration) -> Option<Self> {
        let uri = canonical_uri(input)?;
        if lifetime.is_zero() || lifetime > MAX_GRANT_LIFETIME || !session.live() {
            return None;
        }
        let expires = Instant::now().checked_add(lifetime)?;
        if uri.scheme() == "http" && !session.consume_http_confirmation(uri.as_str()) {
            return None;
        }
        if !session.live() {
            return None;
        }
        Some(Self { session, uri, expires })
    }

    /// Consumes the grant on every outcome. This is only an authorization
    /// precondition: the caller must still apply the outbound network policy.
    pub(super) fn consume(self, input: &str) -> bool {
        Instant::now() < self.expires && self.session.live() && canonical_uri(input).is_some_and(|uri| uri == self.uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct Synthetic {
        live: Cell<bool>,
        confirmation: RefCell<Option<String>>,
    }

    impl Session for Synthetic {
        fn live(&self) -> bool {
            self.live.get()
        }

        fn consume_http_confirmation(&self, uri: &str) -> bool {
            let confirmation = self.confirmation.borrow_mut().take();
            confirmation.as_deref() == Some(uri)
        }
    }

    fn session(confirmation: Option<&str>) -> Synthetic {
        Synthetic {
            live: Cell::new(true),
            confirmation: RefCell::new(confirmation.map(str::to_owned)),
        }
    }

    #[test]
    fn denied_by_default_and_rejects_bad_uris_and_lifetimes() {
        assert!(Grant::issue(&DenyAll, "https://example.invalid/", Duration::from_secs(1)).is_none());
        let s = session(None);
        for uri in [
            "https://user@example.invalid/",
            "https://example.invalid/#fragment",
            "https://example.invalid:0/",
            "file:///test",
        ] {
            assert!(Grant::issue(&s, uri, Duration::from_secs(1)).is_none());
        }
        assert!(Grant::issue(&s, "https://example.invalid/", Duration::ZERO).is_none());
        assert!(Grant::issue(&s, "https://example.invalid/", MAX_GRANT_LIFETIME + Duration::from_secs(1)).is_none());
    }

    #[test]
    fn exact_canonical_http_confirmation_is_consumed_per_attempt() {
        let s = session(Some("http://example.invalid/login?a=1"));
        let g = Grant::issue(&s, "http://EXAMPLE.invalid:80/login?a=1", Duration::from_secs(1)).expect("grant");
        assert!(g.consume("http://example.invalid/login?a=1"));
        assert!(Grant::issue(&s, "http://example.invalid/login?a=1", Duration::from_secs(1)).is_none());
        let s = session(Some("http://example.invalid/login?a=1"));
        assert!(Grant::issue(&s, "http://example.invalid/login?a=2", Duration::from_secs(1)).is_none());
        assert!(Grant::issue(&s, "http://example.invalid/login?a=1", Duration::from_secs(1)).is_none());
    }

    #[test]
    fn exact_operation_expiry_and_revocation_are_checked_at_use() {
        let s = session(None);
        let issue = || Grant::issue(&s, "https://example.invalid/login?a=1", Duration::from_secs(1)).expect("grant");
        assert!(!issue().consume("https://example.invalid/login?a=2"));
        assert!(!issue().consume("https://example.invalid/other?a=1"));
        let mut expired = issue();
        expired.expires = Instant::now();
        assert!(!expired.consume("https://example.invalid/login?a=1"));
        let grant = issue();
        s.live.set(false);
        assert!(!grant.consume("https://example.invalid/login?a=1"));
        assert!(Grant::issue(&s, "https://example.invalid/", Duration::from_secs(1)).is_none());
    }
}
