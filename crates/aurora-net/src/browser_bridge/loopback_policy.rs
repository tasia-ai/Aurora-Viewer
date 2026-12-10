//! Offline-only upgrade policy. This is not a listener or an authorization.
//!
//! Comparing the serialized Origin exactly avoids permissive URL normalization.
//! The caller must pass every Origin header, including duplicates.

#[cfg(test)]
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Only an IPv4 loopback listener may be created by the future endpoint.
#[cfg(test)]
pub(super) fn listener_address(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
}

/// A browser upgrade must have exactly one Origin matching trusted configuration.
pub(super) fn origin_matches<'a>(expected: &str, values: impl IntoIterator<Item = &'a [u8]>) -> bool {
    let mut values = values.into_iter();
    !expected.is_empty() && matches!((values.next(), values.next()), (Some(value), None) if value == expected.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_never_uses_a_wildcard_or_non_loopback_address() {
        for port in [0, 1, u16::MAX] {
            let address = listener_address(port);
            assert_eq!(address.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
            assert_eq!(address.port(), port);
        }
    }

    #[test]
    fn exactly_one_byte_identical_origin_is_required() {
        let expected = "https://viewer.example";
        assert!(origin_matches(expected, [expected.as_bytes()]));
        assert!(!origin_matches(expected, []));
        assert!(!origin_matches(expected, [expected.as_bytes(), expected.as_bytes()]));
        for origin in [
            "https://viewer.example/",
            "https://viewer.example:443",
            "https://viewer.example.evil",
            "http://viewer.example",
            "null",
            "",
        ] {
            assert!(!origin_matches(expected, [origin.as_bytes()]));
        }
        assert!(!origin_matches("", [b"".as_slice()]));
        assert!(!origin_matches(expected, [&[0xff][..]]));
    }
}
