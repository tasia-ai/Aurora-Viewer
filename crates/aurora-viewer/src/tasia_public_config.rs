//! Explicit, credential-free Tasia configuration at viewer startup.
//!
//! Nothing is contacted unless the deployment configures a local public JSON
//! file or an HTTPS endpoint on our own host. Never use this for private
//! service credentials, grid authentication, or avatar permissions.

use crate::world::staff::profile_marks::{MAX_DOCUMENT_BYTES, ProfileMark, ProfileMarks};
use anyhow::{Context, Result, ensure};
use aurora_updater::feed::Source;
use serde_json::Value;
use std::{io::Read, sync::OnceLock, time::Duration};
use uuid::Uuid;

static CONFIG: OnceLock<PublicConfig> = OnceLock::new();

struct PublicConfig {
    marks: ProfileMarks,
    update_source: Option<Source>,
}

impl PublicConfig {
    fn from_json(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_DOCUMENT_BYTES, "Tasia public configuration is too large");
        let document: Value = serde_json::from_slice(bytes)?;
        ensure!(document.is_object(), "Tasia public configuration must be an object");
        let marks = if document.get("users").is_some() {
            ProfileMarks::from_json(bytes)?
        } else {
            ProfileMarks::default()
        };
        let update_source = document.pointer("/services/viewer_update").and_then(|service| {
            if service.get("enabled").and_then(Value::as_bool) != Some(true) {
                return None;
            }
            let url = service
                .get("base_url")
                .or_else(|| service.get("baseurl"))
                .or_else(|| service.get("url"))?
                .as_str()?;
            Source::manifest(url).ok()
        });
        Ok(Self { marks, update_source })
    }
}

/// The only accepted remote configuration host. The public manifest itself
/// is validated separately by aurora-updater.
fn public_url(value: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("api.tasiaviewer.work")
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.as_str().len() <= 2048,
        "untrusted Tasia public configuration URL"
    );
    Ok(url)
}

async fn fetch_public(url: reqwest::Url) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= MAX_DOCUMENT_BYTES,
            "Tasia public configuration is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn read_public() -> Result<Option<Vec<u8>>> {
    if let Some(path) = std::env::var_os("TASIA_PUBLIC_CONFIG_PATH") {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_DOCUMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= MAX_DOCUMENT_BYTES, "Tasia public configuration is too large");
        return Ok(Some(bytes));
    }
    let runtime = std::env::var("TASIA_PUBLIC_CONFIG_URL").ok();
    let Some(url) = runtime.as_deref().or(option_env!("TASIA_PUBLIC_CONFIG_URL")) else {
        return Ok(None);
    };
    if url.is_empty() {
        return Ok(None);
    }
    let url = public_url(url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("create public configuration runtime")?;
    runtime.block_on(fetch_public(url)).map(Some)
}

/// Called before constructing App, so the updater and profile views receive
/// the same immutable startup snapshot. No polling or implicit network access.
pub fn load() {
    if std::env::var_os("AURORA_DEMO").is_some() || aurora_updater::test_environment().is_some() {
        return;
    }
    match read_public().and_then(|bytes| bytes.as_deref().map(PublicConfig::from_json).transpose()) {
        Ok(Some(config)) => {
            let _ = CONFIG.set(config);
        }
        Ok(None) => {}
        Err(_) => log::warn!("Tasia public configuration unavailable; continuing without it"),
    }
}

pub fn profile_mark(id: &Uuid) -> Option<&'static ProfileMark> {
    CONFIG.get()?.marks.get(id).filter(|mark| mark.label().is_some())
}

pub fn viewer_update_source() -> Option<Source> {
    CONFIG.get()?.update_source.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn public_config_restores_profile_data_and_update_source() {
        let id = Uuid::from_u128(5);
        let bytes = serde_json::to_vec(&json!({
            "users": [{"uuid": id.to_string(), "account_type": "I-Grid", "custom_title": "Builder"}],
            "services": {"viewer_update": {"enabled": true, "base_url": "https://api.tasiaviewer.work/update.json"}}
        }))
        .unwrap();
        let config = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(config.marks.get(&id).unwrap().label(), Some("Builder"));
        assert!(config.update_source.is_some());
    }

    #[test]
    fn missing_disabled_and_untrusted_update_services_do_not_create_sources() {
        for bytes in [
            br#"{}"#.as_slice(),
            br#"{"services":{"viewer_update":{"enabled":false,"base_url":"https://api.tasiaviewer.work/update.json"}}}"#.as_slice(),
            br#"{"services":{"viewer_update":{"enabled":true,"base_url":"https://example.invalid/update.json"}}}"#.as_slice(),
        ] {
            assert!(PublicConfig::from_json(bytes).unwrap().update_source.is_none());
        }
        assert!(PublicConfig::from_json(b"[]").is_err());
        assert!(PublicConfig::from_json(br#"{"users":{}}"#).is_err());
    }

    #[test]
    fn public_config_remote_host_is_explicit() {
        assert!(public_url("https://api.tasiaviewer.work/config.json").is_ok());
        for url in [
            "http://api.tasiaviewer.work/config.json",
            "https://api.tasiaviewer.work.example.invalid/config.json",
            "https://tasiaviewer.work/config.json",
            "https://api.tasiaviewer.work/config.json?unexpected=value",
        ] {
            assert!(public_url(url).is_err());
        }
    }
}
