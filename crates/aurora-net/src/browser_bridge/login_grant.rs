//! Test-only authorization model, not an authority or network authorization.
//!
//! The trait is not sealed and cannot prove that a session or confirmation is
//! genuine. It must not be enabled in production. Integration requires a
//! broker-owned session and generation-bound, attempt-bound confirmation,
//! coupled to revocation for the entire request, plus network policy and an
//! egress firewall. There is no production implementation or endpoint.

use std::time::{Duration, Instant};

const MAX_GRANT_LIFETIME: Duration = Duration::from_secs(30);
const MAX_URI_BYTES: usize = 4096;

/// Synthetic contract only. This trait does not enforce the authenticity,
/// generation, attempt scope, or atomicity of an implementation's answers.
pub(super) trait Session {
    fn live(&self) -> bool;
    fn consume_http_confirmation(&self, canonical_uri: &str) -> bool;
}

/// The synthetic deny-by-default implementation.
pub(super) struct DenyAll;

impl Session for DenyAll {
    fn live(&self) -> bool {
        false
    }

    fn consume_http_confirmation(&self, _: &str) -> bool {
        false
    }
}

/// Neither cloneable nor deserializable, but not proof of broker authority.
pub(super) struct Grant<'a, S: Session> {
    session: &'a S,
    uri: reqwest::Url,
    expires: Instant,
}

fn canonical_uri(input: &str) -> Option<reqwest::Url> {
    if input.len() > MAX_URI_BYTES {
        return None;
    }
    let uri = reqwest::Url::parse(input).ok()?;
    if !matches!(uri.scheme(), "http" | "https")
        || uri.host_str().is_none()
        || !uri.username().is_empty()
        || uri.password().is_some()
        || uri.fragment().is_some()
        || uri.port() == Some(0)
        || uri.as_str().len() > MAX_URI_BYTES
    {
        return None;
    }
    Some(uri)
}

impl<'a, S: Session> Grant<'a, S> {
    /// Models issuance only; confirmation one-use semantics depend entirely
    /// on the synthetic session implementation.
    pub(super) fn issue(session: &'a S, input: &str, lifetime: Duration) -> Option<Self> {
        if lifetime.is_zero() || lifetime > MAX_GRANT_LIFETIME {
            return None;
        }
        let expires = Instant::now().checked_add(lifetime)?;
        let uri = canonical_uri(input)?;
        if !session.live() || Instant::now() >= expires {
            return None;
        }
        if uri.scheme() == "http" && !session.consume_http_confirmation(uri.as_str()) {
            return None;
        }
        if !session.live() {
            return None;
        }
        (Instant::now() < expires).then_some(Self { session, uri, expires })
    }

    /// Consumes the model on every outcome. A Boolean cannot enforce a single
    /// network operation or keep a request coupled to session revocation.
    pub(super) fn consume(self, input: &str) -> bool {
        if Instant::now() >= self.expires || !self.session.live() {
            return false;
        }
        let matches = canonical_uri(input).is_some_and(|uri| uri == self.uri);
        matches && Instant::now() < self.expires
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

    #[test]
    fn oversized_uri_is_refused_before_parsing() {
        let s = session(None);
        let too_long = format!("https://example.invalid/{}", "a".repeat(MAX_URI_BYTES));
        assert!(Grant::issue(&s, &too_long, Duration::from_secs(1)).is_none());
        let grant = Grant::issue(&s, "https://example.invalid/", Duration::from_secs(1)).expect("grant");
        assert!(!grant.consume(&too_long));
    }

    #[test]
    fn deadline_is_checked_after_slow_liveness_and_revocation_is_refused() {
        struct Slow {
            live: Cell<bool>,
            delay: Cell<bool>,
        }
        impl Session for Slow {
            fn live(&self) -> bool {
                if self.delay.get() {
                    std::thread::sleep(Duration::from_millis(40));
                }
                self.live.get()
            }
            fn consume_http_confirmation(&self, _: &str) -> bool {
                false
            }
        }
        let s = Slow {
            live: Cell::new(true),
            delay: Cell::new(false),
        };
        let grant = Grant::issue(&s, "https://example.invalid/", Duration::from_millis(10)).expect("grant");
        s.delay.set(true);
        assert!(!grant.consume("https://example.invalid/"));
        s.delay.set(false);
        let grant = Grant::issue(&s, "https://example.invalid/", Duration::from_secs(1)).expect("grant");
        s.live.set(false);
        assert!(!grant.consume("https://example.invalid/"));
        s.live.set(true);
        s.delay.set(true);
        assert!(Grant::issue(&s, "https://example.invalid/", Duration::from_millis(10)).is_none());
    }
}
