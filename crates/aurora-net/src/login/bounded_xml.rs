//! Disconnected login serializer; never connected to a transport.
//!
//! The hash state and its block buffer zeroize on drop. Temporary copies inside
//! compression, caller input, compiler/register copies and process abort are
//! outside the wipe guarantee. Security review remains required before use.
//! Unlike the native encoder, this rejects XML 1.0-invalid characters rather
//! than emitting a malformed document.

use browser_md5::{Digest, Md5};
use zeroize::{Zeroize, Zeroizing};

use super::{LOGIN_OPTIONS, LoginRequest, StartLocation};

const LIMIT: usize = 16 * 1024;

// Allocate once at the full limit: growing a Vec could abandon an unwiped
// allocation. Keep the initialized length at LIMIT so Drop wipes every byte.
pub(super) struct Writer {
    bytes: Zeroizing<Vec<u8>>,
    len: usize,
    failed: bool,
}

impl Writer {
    pub(super) fn new() -> Self {
        Self {
            bytes: Zeroizing::new(vec![0; LIMIT]),
            len: 0,
            failed: false,
        }
    }

    fn fail(&mut self) -> Result<(), ()> {
        self.bytes.as_mut_slice().zeroize();
        self.len = 0;
        self.failed = true;
        Err(())
    }

    pub(super) fn write(&mut self, value: &str) -> Result<(), ()> {
        if self.failed || value.len() > LIMIT - self.len {
            return self.fail();
        }
        let end = self.len + value.len();
        self.bytes[self.len..end].copy_from_slice(value.as_bytes());
        self.len = end;
        Ok(())
    }

    /// Escape like the native XML-RPC codec, but reject invalid XML 1.0.
    pub(super) fn escaped(&mut self, value: &str) -> Result<(), ()> {
        for (index, ch) in value.char_indices() {
            match ch {
                '&' => self.write("&amp;")?,
                '<' => self.write("&lt;")?,
                '>' => self.write("&gt;")?,
                '"' => self.write("&quot;")?,
                '\'' => self.write("&apos;")?,
                '\u{9}' | '\u{a}' | '\u{d}' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}' => {
                    self.write(&value[index..index + ch.len_utf8()])?
                }
                _ => return self.fail(),
            }
        }
        Ok(())
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn member(&mut self, name: &str, value: &str) -> Result<(), ()> {
        self.write("<member><name>")?;
        self.escaped(name)?;
        self.write("</name><value><string>")?;
        self.escaped(value)?;
        self.write("</string></value></member>")
    }

    fn typed(&mut self, name: &str, tag: &str, value: &str) -> Result<(), ()> {
        self.write("<member><name>")?;
        self.escaped(name)?;
        self.write("</name><value><")?;
        self.write(tag)?;
        self.write(">")?;
        self.write(value)?;
        self.write("</")?;
        self.write(tag)?;
        self.write("></value></member>")
    }
}

// Compression can leave temporary stack copies despite zeroize-on-drop.
fn digest_hex(context: Md5) -> Zeroizing<String> {
    let mut digest = context.finalize();
    let mut result = Zeroizing::new(String::with_capacity(32));
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in &digest {
        result.push(HEX[(byte >> 4) as usize] as char);
        result.push(HEX[(byte & 15) as usize] as char);
    }
    digest.as_mut_slice().zeroize();
    result
}

fn password(password: &str, truncate: bool) -> Zeroizing<String> {
    if password.len() == 35 && password.starts_with("$1$") {
        return Zeroizing::new(password.to_owned());
    }
    let end = if truncate {
        password.char_indices().nth(16).map_or(password.len(), |(i, _)| i)
    } else {
        password.len()
    };
    let mut context = Md5::new();
    context.update(&password.as_bytes()[..end]);
    let hex = digest_hex(context);
    let mut result = Zeroizing::new(String::with_capacity(35));
    result.push_str("$1$");
    result.push_str(&hex);
    result
}

fn device(uri: &str, id: &str) -> Zeroizing<String> {
    if id.is_empty() || super::is_linden_login(uri) {
        return Zeroizing::new(id.to_owned());
    }
    let authority = super::login_authority(uri).unwrap_or_default();
    let mut context = Md5::new();
    context.update(id.as_bytes());
    context.update(b"\n");
    context.update(authority.as_bytes());
    digest_hex(context)
}

/// Serialize only; bounded, borrowed input, and no transport side effects.
pub(super) fn request(req: &LoginRequest, uri: &str, method: &str) -> Result<Writer, ()> {
    let region = match &req.start {
        StartLocation::Region { name, .. } => name.as_str(),
        _ => "",
    };
    if [
        uri,
        method,
        &req.login_uri,
        &req.username,
        &req.password,
        &req.mac,
        &req.id0,
        &req.mfa_token,
        &req.mfa_hash,
        &req.platform.name,
        &req.platform.version,
        region,
    ]
    .iter()
    .any(|value| value.len() > LIMIT)
    {
        return Err(());
    }
    let mut out = Writer::new();
    let mut parts = req.username.trim().split([' ', '.']).filter(|s| !s.is_empty());
    let first = parts.next().unwrap_or("");
    let last = parts.next().unwrap_or("Resident");
    let pass = password(&req.password, super::is_linden_grid(&req.login_uri));
    let mac = device(uri, &req.mac);
    let id0 = device(uri, &req.id0);
    out.write("<?xml version=\"1.0\"?><methodCall><methodName>")?;
    out.escaped(method)?;
    out.write("</methodName><params><param><value><struct>")?;
    // Native Map is a BTreeMap: preserve its sorted order, including optional fields.
    out.typed("address_size", "int", "64")?;
    out.typed("agree_to_tos", "boolean", if req.agree_to_tos { "1" } else { "0" })?;
    out.member("channel", super::CHANNEL)?;
    out.typed("extended_errors", "boolean", "1")?;
    out.member("first", first)?;
    out.member("host_id", "")?;
    out.member("id0", &id0)?;
    out.member("last", last)?;
    out.typed("last_exec_duration", "int", &req.last_exec.duration.to_string())?;
    out.typed("last_exec_event", "int", &req.last_exec.event.to_string())?;
    out.member("last_exec_session_id", &req.last_exec.session_id.to_string())?;
    out.member("mac", &mac)?;
    out.member("mfa_hash", &req.mfa_hash)?;
    out.write("<member><name>options</name><value><array><data>")?;
    for option in LOGIN_OPTIONS {
        out.write("<value><string>")?;
        out.escaped(option)?;
        out.write("</string></value>")?;
    }
    out.write("</data></array></value></member>")?;
    out.member("passwd", &pass)?;
    out.member(
        "platform",
        if cfg!(windows) {
            "win"
        } else if cfg!(target_os = "macos") {
            "mac"
        } else {
            "lnx"
        },
    )?;
    out.member(
        "platform_string",
        if req.platform.name.is_empty() {
            std::env::consts::OS
        } else {
            &req.platform.name
        },
    )?;
    if !req.platform.version.is_empty() {
        out.member("platform_version", &req.platform.version)?;
    }
    out.typed("quic_enabled", "boolean", if req.quic_enabled { "1" } else { "0" })?;
    out.typed("read_critical", "boolean", if req.read_critical { "1" } else { "0" })?;
    out.write("<member><name>start</name><value><string>")?;
    match &req.start {
        StartLocation::Last => out.write("last")?,
        StartLocation::Home => out.write("home")?,
        StartLocation::Region { name, x, y, z } => {
            out.write("uri:")?;
            out.escaped(name)?;
            for coordinate in [x, y, z] {
                out.write("&amp;")?;
                out.write(&coordinate.to_string())?;
            }
        }
    }
    out.write("</string></value></member>")?;
    out.member("token", &req.mfa_token)?;
    out.member("version", aurora_version::login_version())?;
    out.write("</struct></value></param></params></methodCall>")?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurora_llsd::{Llsd, xmlrpc};

    #[test]
    fn hash_state_has_zeroize_on_drop() {
        fn require_zeroize_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        require_zeroize_on_drop::<Md5>();
    }

    #[test]
    fn synthetic_hashes_match_native_at_block_boundaries() {
        for size in [0, 1, 15, 16, 17, 55, 56, 63, 64, 65, 119, 120, 127, 128, 129] {
            let input = "x".repeat(size);
            for truncate in [false, true] {
                assert_eq!(&*password(&input, truncate), &super::super::hash_password(&input, truncate));
            }
            for uri in ["https://synthetic.invalid:1234/", "https://login.lindenlab.com/", "invalid"] {
                assert_eq!(&*device(uri, &input), &super::super::device_id_for(uri, &input));
            }
        }
        for input in ["éééééééééééééééé🦀", "$1$0123456789abcdef0123456789abcdef"] {
            for truncate in [false, true] {
                assert_eq!(&*password(input, truncate), &super::super::hash_password(input, truncate));
            }
        }
    }

    fn fixture() -> LoginRequest {
        LoginRequest {
            login_uri: "https://synthetic.invalid/".into(),
            username: "  A<&.B'\" extra ".into(),
            password: "synthetic-🦀-&<>password".into(),
            start: StartLocation::Region {
                name: "A<&\"'".into(),
                x: 1,
                y: 2,
                z: 3,
            },
            agree_to_tos: true,
            read_critical: false,
            mfa_token: "synthetic<&\"'".into(),
            mfa_hash: "synthetic>&".into(),
            mac: "synthetic-device<&".into(),
            id0: "synthetic-disk>&".into(),
            last_exec: super::super::LastExec {
                event: 9,
                duration: -1,
                session_id: uuid::Uuid::from_u128(42),
            },
            platform: super::super::Platform {
                version: "1<&".into(),
                name: "synthetic<&".into(),
            },
            accepted_next_servers: vec![],
            accepted_unencrypted: vec![],
            quic_enabled: true,
        }
    }

    #[test]
    fn complete_synthetic_requests_match_native_bytes() {
        let mut req = fixture();
        for uri in ["https://synthetic.invalid:1234/", "https://login.lindenlab.com/"] {
            for login_uri in ["https://synthetic.invalid/", "https://login.lindenlab.com/"] {
                req.login_uri = login_uri.into();
                for prehashed in [false, true] {
                    req.password = if prehashed {
                        "$1$0123456789abcdef0123456789abcdef"
                    } else {
                        "ééééééééééééééééX"
                    }
                    .into();
                    let method = "synthetic<&\"'";
                    let actual = request(&req, uri, method).unwrap();
                    let expected = xmlrpc::build_call(method, &super::super::build_params(&req, uri));
                    assert_eq!(actual.bytes(), expected.as_bytes());
                }
            }
        }
        req.username = "single".into();
        req.platform = Default::default();
        req.start = StartLocation::Home;
        req.mac.clear();
        req.id0.clear();
        req.quic_enabled = false;
        req.read_critical = true;
        req.agree_to_tos = false;
        let actual = request(&req, "bad uri", "login_to_simulator").unwrap();
        let expected = xmlrpc::build_call("login_to_simulator", &super::super::build_params(&req, "bad uri"));
        assert_eq!(actual.bytes(), expected.as_bytes());
    }

    #[test]
    fn complete_request_rejects_input_and_output_overflow() {
        let mut req = fixture();
        req.mfa_token = "&".repeat(LIMIT);
        assert!(request(&req, "https://synthetic.invalid/", "synthetic").is_err());
        req.mfa_token = "x".repeat(LIMIT + 1);
        assert!(request(&req, "https://synthetic.invalid/", "synthetic").is_err());
    }

    #[test]
    fn invalid_xml_characters_poison_and_wipe_the_writer() {
        for ch in ['\0', '\u{1}', '\u{b}', '\u{c}', '\u{1f}', '\u{fffe}', '\u{ffff}'] {
            let mut writer = Writer::new();
            writer.write("synthetic").unwrap();
            assert!(writer.escaped(&format!("prefix{ch}suffix")).is_err());
            assert_eq!(writer.len, 0);
            assert!(writer.bytes.iter().all(|byte| *byte == 0));
            assert!(writer.write("again").is_err());
        }
        let mut writer = Writer::new();
        let allowed = "\t\n\r\u{20}\u{d7ff}\u{e000}\u{fffd}\u{10000}\u{10ffff}";
        writer.escaped(allowed).unwrap();
        assert_eq!(writer.bytes(), allowed.as_bytes());
    }

    #[test]
    fn invalid_xml_in_method_fields_and_region_is_rejected() {
        let mut req = fixture();
        assert!(request(&req, "https://synthetic.invalid/", "bad\0method").is_err());
        req.mfa_token = "synthetic\u{b}".into();
        assert!(request(&req, "https://synthetic.invalid/", "synthetic").is_err());
        req.mfa_token.clear();
        req.start = StartLocation::Region {
            name: "synthetic\u{fffe}".into(),
            x: 1,
            y: 2,
            z: 3,
        };
        assert!(request(&req, "https://synthetic.invalid/", "synthetic").is_err());
    }

    #[test]
    fn synthetic_string_call_matches_native_xmlrpc_bytes() {
        let value = "synthetic & < > \" ' café 🦀";
        let mut writer = Writer::new();
        writer.write("<?xml version=\"1.0\"?><methodCall><methodName>").unwrap();
        writer.escaped("synthetic<&").unwrap();
        writer.write("</methodName><params><param><value><string>").unwrap();
        writer.escaped(value).unwrap();
        writer.write("</string></value></param></params></methodCall>").unwrap();
        let native = xmlrpc::build_call("synthetic<&", &Llsd::String(value.into()));
        assert_eq!(writer.bytes(), native.as_bytes());
    }

    #[test]
    fn overflow_wipes_the_entire_allocation_and_poisoning_is_permanent() {
        let mut writer = Writer::new();
        writer.write("synthetic").unwrap();
        assert!(writer.escaped(&"&".repeat(LIMIT)).is_err());
        assert_eq!(writer.len, 0);
        assert!(writer.bytes.iter().all(|byte| *byte == 0));
        assert!(writer.write("again").is_err());
        assert!(writer.bytes.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn exact_limit_succeeds_and_next_byte_fails_closed() {
        let mut writer = Writer::new();
        writer.write(&"x".repeat(LIMIT)).unwrap();
        assert_eq!(writer.bytes().len(), LIMIT);
        assert!(writer.write("x").is_err());
        assert!(writer.bytes.iter().all(|byte| *byte == 0));
    }
}
