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
    feedback_url: Option<String>,
    welcome: Option<String>,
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
        let feedback_url = document.pointer("/services/tasia_feedback_form").and_then(|service| {
            if service.get("enabled").and_then(Value::as_bool) != Some(true) {
                return None;
            }
            let url = service
                .get("base_url")
                .or_else(|| service.get("baseurl"))
                .or_else(|| service.get("url"))?
                .as_str()?;
            public_url(url).ok().map(|url| url.to_string())
        });
        let welcome = parse_welcome(document.get("welcome"));
        Ok(Self {
            marks,
            update_source,
            feedback_url,
            welcome,
        })
    }
}

const MAX_WELCOME_CHARS: usize = 1000;

fn parse_welcome(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let mut out = String::with_capacity(text.len().min(MAX_WELCOME_CHARS));
    let mut chars = 0;
    for c in text.chars() {
        let keep = c == '\n' || !c.is_control();
        if !keep {
            continue;
        }
        if chars >= MAX_WELCOME_CHARS {
            break;
        }
        out.push(c);
        chars += 1;
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

/// The only accepted remote configuration host. The public manifest itself
/// is validated separately by aurora-updater.
fn public_url(value: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("api.tasiaviewer.work")
            && url.port_or_known_default() == Some(443)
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
    let client = aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
    })?;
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
        // Demo-only injection: the same bounded parser as the public manifest,
        // with no network and no credentials, for screenshots of the login news.
        if let Ok(text) = std::env::var("AURORA_DEMO_TASIA_WELCOME")
            && let Some(welcome) = parse_welcome(Some(&Value::String(text)))
        {
            let _ = CONFIG.set(PublicConfig {
                marks: ProfileMarks::default(),
                update_source: None,
                feedback_url: None,
                welcome: Some(welcome),
            });
        }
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

pub fn profile_metadata(id: &Uuid) -> Option<&'static ProfileMark> {
    CONFIG.get()?.marks.get(id)
}

pub fn profile_mark(id: &Uuid) -> Option<&'static ProfileMark> {
    profile_metadata(id).filter(|mark| mark.label().is_some())
}

/// Authentication is supplied only at runtime, never in public JSON or compiled into the executable.
pub fn feedback_form_config() -> Option<(String, String)> {
    let url = std::env::var("TASIA_FEEDBACK_URL")
        .ok()
        .or_else(|| CONFIG.get()?.feedback_url.clone())?;
    let url = public_url(&url).ok()?;
    let token = std::env::var("TASIA_FEEDBACK_TOKEN").ok()?;
    if token.is_empty() || token.len() > 512 || token.chars().any(char::is_control) {
        return None;
    }
    Some((url.to_string(), token))
}

pub fn viewer_update_source() -> Option<Source> {
    CONFIG.get()?.update_source.clone()
}

pub fn welcome() -> Option<&'static str> {
    CONFIG.get()?.welcome.as_deref()
}

// At most two concurrent downloads and 32 cached images. Image decoding stays
// off the UI thread; texture creation stays on it. A failed image falls back
// to the native profile art, rather than retrying on every frame.
#[derive(Default)]
struct ImageCache {
    clock: u64,
    entries: std::collections::HashMap<String, ImageEntry>,
}
struct ImageEntry {
    used: u64,
    state: ImageState,
}
enum ImageState {
    Pending,
    Ready(egui::ColorImage),
    Loaded(egui::TextureHandle),
    Failed,
}

fn image_cache() -> &'static std::sync::Mutex<ImageCache> {
    static CACHE: OnceLock<std::sync::Mutex<ImageCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

pub fn profile_image(ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
    if !crate::tasia_gallery::trusted_image_url(url) {
        return None;
    }
    let mut cache = image_cache().lock().ok()?;
    cache.clock = cache.clock.wrapping_add(1);
    let used = cache.clock;
    if let Some(entry) = cache.entries.get_mut(url) {
        entry.used = used;
        match &entry.state {
            ImageState::Loaded(texture) => return Some(texture.clone()),
            ImageState::Ready(image) => {
                let texture = ctx.load_texture("tasia-profile-art", image.clone(), egui::TextureOptions::LINEAR);
                entry.state = ImageState::Loaded(texture.clone());
                return Some(texture);
            }
            ImageState::Pending | ImageState::Failed => return None,
        }
    }
    if cache
        .entries
        .values()
        .filter(|entry| matches!(&entry.state, ImageState::Pending))
        .count()
        >= 2
    {
        ctx.request_repaint_after(Duration::from_millis(250));
        return None;
    }
    if cache.entries.len() >= 32 {
        let victim = cache
            .entries
            .iter()
            .filter(|(_, entry)| !matches!(&entry.state, ImageState::Pending))
            .min_by_key(|(_, entry)| entry.used)
            .map(|(key, _)| key.clone())?;
        cache.entries.remove(&victim);
    }
    cache.entries.insert(
        url.to_owned(),
        ImageEntry {
            used,
            state: ImageState::Pending,
        },
    );
    drop(cache);
    let key = url.to_owned();
    let request_key = key.clone();
    let repaint = ctx.clone();
    let thread = std::thread::Builder::new().name("tasia-profile-art".into()).spawn(move || {
        let image = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .and_then(|runtime| runtime.block_on(crate::tasia_gallery::fetch_profile_image(&request_key)));
        if let Ok(mut cache) = image_cache().lock()
            && let Some(entry) = cache.entries.get_mut(&request_key)
        {
            entry.state = image.map_or(ImageState::Failed, ImageState::Ready);
        }
        repaint.request_repaint();
    });
    if thread.is_err()
        && let Ok(mut cache) = image_cache().lock()
        && let Some(entry) = cache.entries.get_mut(&key)
    {
        entry.state = ImageState::Failed;
    }
    None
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
    fn public_feedback_config_only_accepts_explicit_trusted_service() {
        let good = PublicConfig::from_json(
            br#"{"services":{"tasia_feedback_form":{"enabled":true,"base_url":"https://api.tasiaviewer.work/feedback/"}}}"#,
        )
        .unwrap();
        assert_eq!(good.feedback_url.as_deref(), Some("https://api.tasiaviewer.work/feedback/"));
        for bytes in [
            br#"{"services":{"tasia_feedback_form":{"enabled":false,"base_url":"https://api.tasiaviewer.work/feedback/"}}}"#.as_slice(),
            br#"{"services":{"tasia_feedback_form":{"enabled":true,"base_url":"https://api.tasiaviewer.work:8443/feedback/"}}}"#.as_slice(),
            br#"{"services":{"tasia_feedback_form":{"enabled":true,"base_url":"https://api.tasiaviewer.work.example.invalid/feedback/"}}}"#
                .as_slice(),
        ] {
            assert!(PublicConfig::from_json(bytes).unwrap().feedback_url.is_none());
        }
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

    #[test]
    fn welcome_text_is_bounded_and_filtered() {
        let bytes = serde_json::to_vec(&json!({
            "welcome": "  Hello \u{0007}Aurora\nViewer\t\u{0000}  "
        }))
        .unwrap();
        let config = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(config.welcome.as_deref(), Some("Hello Aurora\nViewer"));

        let too_long = "x".repeat(MAX_WELCOME_CHARS + 20);
        let bytes = serde_json::to_vec(&json!({ "welcome": too_long })).unwrap();
        let config = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(config.welcome.as_deref().unwrap().chars().count(), MAX_WELCOME_CHARS);
    }

    #[test]
    fn public_config_parses_welcome_without_affecting_services() {
        let id = Uuid::from_u128(6);
        let bytes = serde_json::to_vec(&json!({
            "welcome": "Welcome to Aurora",
            "users": [{"uuid": id.to_string(), "account_type": "I-Grid", "custom_title": "Builder"}],
            "services": {"viewer_update": {"enabled": true, "base_url": "https://api.tasiaviewer.work/update.json"}}
        }))
        .unwrap();
        let config = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(config.welcome.as_deref(), Some("Welcome to Aurora"));
        assert_eq!(config.marks.get(&id).unwrap().label(), Some("Builder"));
        assert!(config.update_source.is_some());
    }

    #[test]
    fn missing_or_invalid_welcome_is_ignored() {
        for bytes in [
            br#"{}"#.as_slice(),
            br#"{"welcome":""}"#.as_slice(),
            br#"{"welcome":"   \n\t  "}"#.as_slice(),
            br#"{"welcome":42}"#.as_slice(),
            br#"{"welcome":["hello"]}"#.as_slice(),
            br#"{"welcome":{"text":"hello"}}"#.as_slice(),
        ] {
            assert!(PublicConfig::from_json(bytes).unwrap().welcome.is_none());
        }
    }
}
