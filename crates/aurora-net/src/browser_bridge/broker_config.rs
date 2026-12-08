//! Offline validation of explicit broker configuration, not service startup.
//!
//! A valid value does not prove socket provenance, filesystem isolation, or
//! that the UID is dedicated. Those must be established by a trusted supervisor.

use std::path::{Component, Path, PathBuf};

/// Non-secret operator inputs. Never infer a bridge identity or database path.
#[derive(Debug, PartialEq, Eq)]
pub struct BrokerConfig {
    pub bridge_uid: u32,
    pub database: PathBuf,
}

impl BrokerConfig {
    /// Validate syntactic prerequisites; `account_uid` is the actual effective
    /// service identity, not an operator-supplied claim.
    pub fn validate(bridge_uid: &str, database: &Path, account_uid: u32) -> Option<Self> {
        if bridge_uid.is_empty() || !bridge_uid.bytes().all(|b| b.is_ascii_digit()) || (bridge_uid.len() > 1 && bridge_uid.starts_with('0'))
        {
            return None;
        }
        let uid: u32 = bridge_uid.parse().ok()?;
        if uid == 0 || account_uid == 0 || uid == account_uid {
            return None;
        }
        if !database.is_absolute()
            || !database
                .components()
                .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
            || database.file_name().is_none()
        {
            return None;
        }
        Some(Self {
            bridge_uid: uid,
            database: database.to_owned(),
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn requires_distinct_explicit_non_root_identities() {
        let path = Path::new("/private/accounts.sqlite3");
        for uid in ["", "0", "00", "01", "+1", "-1", " 12", "12 ", "4294967296", "100"] {
            assert!(BrokerConfig::validate(uid, path, 100).is_none());
        }
        assert!(BrokerConfig::validate("101", path, 0).is_none());
        assert_eq!(BrokerConfig::validate("101", path, 100).map(|c| c.bridge_uid), Some(101));
    }

    #[test]
    fn rejects_relative_and_parent_paths() {
        for path in ["", "accounts.sqlite3", "../accounts.sqlite3", "/private/../accounts.sqlite3", "/"] {
            assert!(BrokerConfig::validate("101", Path::new(path), 100).is_none());
        }
        assert!(BrokerConfig::validate("101", Path::new("/private/accounts.sqlite3"), 100).is_some());
    }
}
