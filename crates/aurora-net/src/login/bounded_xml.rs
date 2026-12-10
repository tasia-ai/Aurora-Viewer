//! Disconnected XML writing primitive; not a login serializer or transport.
//!
//! The native login builder still creates unwiped LLSD and password/device-ID
//! intermediates. This primitive does not make that path safe for browser use.
//! It cannot wipe its caller's input or compiler/register copies, and Drop is
//! not guaranteed on process abort. It is not connected to any login path.

use zeroize::{Zeroize, Zeroizing};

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

    pub(super) fn write(&mut self, value: &str) -> Result<(), ()> {
        if self.failed || value.len() > LIMIT - self.len {
            self.bytes.as_mut_slice().zeroize();
            self.len = 0;
            self.failed = true;
            return Err(());
        }
        let end = self.len + value.len();
        self.bytes[self.len..end].copy_from_slice(value.as_bytes());
        self.len = end;
        Ok(())
    }

    /// Escape exactly as the native XML-RPC codec does.
    pub(super) fn escaped(&mut self, value: &str) -> Result<(), ()> {
        for (index, ch) in value.char_indices() {
            match ch {
                '&' => self.write("&amp;")?,
                '<' => self.write("&lt;")?,
                '>' => self.write("&gt;")?,
                '"' => self.write("&quot;")?,
                '\'' => self.write("&apos;")?,
                _ => self.write(&value[index..index + ch.len_utf8()])?,
            }
        }
        Ok(())
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aurora_llsd::{Llsd, xmlrpc};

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
