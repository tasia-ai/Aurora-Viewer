//! Credential-free Tasia autoconfiguration at viewer startup.
//!
//! Public endpoints on `api.tasiaviewer.work` are fetched once, bounded and
//! optional: offline startup keeps working. Rotatable client identifiers may
//! be supplied at runtime (`TASIA_VIEWER_API_TOKEN`) to read `apikeys.php`;
//! they are never embedded in the executable or written to a settings/cache
//! file. Private service credentials, grid authentication and avatar
//! permissions never come from these endpoints.

use crate::gif_search::Provider;
use crate::grids::Grid;
use crate::world::staff::profile_marks::{MAX_DOCUMENT_BYTES, ProfileMark, ProfileMarks};
use anyhow::{Context, Result, ensure};
use aurora_updater::feed::Source;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, io::Read, sync::OnceLock, time::Duration};
use uuid::Uuid;

static CONFIG: OnceLock<PublicConfig> = OnceLock::new();

const CONFIG_URL: &str = "https://api.tasiaviewer.work/viewer/config/config.json";
const GRID_URL: &str = "https://api.tasiaviewer.work/viewer/config/grid.xml";
const WELCOME_URL: &str = "https://api.tasiaviewer.work/viewer/welcome.php";
const NEWS_URL: &str = "https://api.tasiaviewer.work/viewer/config/news.txt";
const CLIENT_CONFIG_URL: &str = "https://api.tasiaviewer.work/viewer/config/apikeys.php";
const MAX_GRID: usize = 256 * 1024;
const MAX_NEWS: usize = 16 * 1024;
const MAX_CLIENT_CONFIG: usize = 64 * 1024;
const API_TOKEN_ENV: &str = "TASIA_VIEWER_API_TOKEN";

struct PublicConfig {
    marks: ProfileMarks,
    grids: Vec<Grid>,
    welcome: Option<String>,
    news: Option<String>,
    update_source: Option<Source>,
    feedback_url: Option<String>,
    /// Only from `apikeys.php` at runtime, never from a file or the binary.
    feedback_token: Option<String>,
    client: Option<ClientConfig>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct ClientConfig {
    schema_version: u32,
    features: HashMap<String, bool>,
    services: ClientServices,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct ClientServices {
    giphy: Option<ServiceConfig>,
    giphy_sdk: Option<ServiceConfig>,
    klipy: Option<ServiceConfig>,
    tasia_feedback_form: Option<ServiceConfig>,
    tasia_feed: Option<ServiceConfig>,
    flickr: Option<ServiceConfig>,
    viewer_update: Option<SourceConfig>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct ServiceConfig {
    enabled: bool,
    api_key: String,
    #[serde(alias = "url", alias = "baseurl")]
    base_url: String,
    client_token: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct SourceConfig {
    enabled: bool,
    #[serde(alias = "url", alias = "baseurl")]
    base_url: String,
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
        let client = parse_client_config(&document);
        let update_source = client
            .as_ref()
            .and_then(|client| client.services.viewer_update.as_ref())
            .filter(|service| service.enabled)
            .and_then(|service| manifest(&service.base_url))
            .or_else(|| {
                document.pointer("/services/viewer_update").and_then(|service| {
                    if service.get("enabled").and_then(Value::as_bool) != Some(true) {
                        return None;
                    }
                    service
                        .get("base_url")
                        .or_else(|| service.get("baseurl"))
                        .or_else(|| service.get("url"))?
                        .as_str()
                        .and_then(manifest)
                })
            });
        let feedback_url = client
            .as_ref()
            .and_then(|client| client.services.tasia_feedback_form.as_ref())
            .filter(|service| service.enabled && public_url(&service.base_url).is_ok())
            .map(|service| service.base_url.clone())
            .or_else(|| {
                document.pointer("/services/tasia_feedback_form").and_then(|service| {
                    if service.get("enabled").and_then(Value::as_bool) != Some(true) {
                        return None;
                    }
                    service
                        .get("base_url")
                        .or_else(|| service.get("baseurl"))
                        .or_else(|| service.get("url"))?
                        .as_str()
                        .and_then(|url| public_url(url).ok())
                        .map(|url| url.to_string())
                })
            });
        let welcome = parse_welcome(document.get("welcome"));
        Ok(Self {
            marks,
            grids: Vec::new(),
            welcome,
            news: None,
            update_source,
            feedback_url,
            feedback_token: None,
            client,
        })
    }

    /// `apikeys.php` is read only with a token supplied by the runner/user.
    /// Its rotatable values stay in memory and are never saved to disk.
    fn merge_client(&mut self, bytes: &[u8]) {
        if !client_limit_ok(bytes) {
            return;
        }
        let Ok(document) = serde_json::from_slice::<Value>(bytes) else {
            return;
        };
        let Some(mut client) = parse_client_config(&document) else {
            return;
        };
        if client.schema_version != 1 {
            return;
        }
        let token = client.services.tasia_feedback_form.as_mut().and_then(|service| {
            if service.enabled && !service.client_token.is_empty() {
                Some(std::mem::take(&mut service.client_token))
            } else {
                None
            }
        });
        if let Some(source) = client.services.viewer_update.as_ref().filter(|s| s.enabled) {
            self.update_source = manifest(&source.base_url);
        }
        if let Some(service) = client
            .services
            .tasia_feedback_form
            .as_ref()
            .filter(|s| s.enabled && public_url(&s.base_url).is_ok())
        {
            self.feedback_url = Some(service.base_url.clone());
        }
        self.feedback_token = token;
        self.client = Some(client);
    }

    fn from_parts(
        config: Option<Vec<u8>>,
        grids: Option<Vec<u8>>,
        welcome: Option<Vec<u8>>,
        news: Option<Vec<u8>>,
        client: Option<Vec<u8>>,
    ) -> Result<Self> {
        let mut this = match config {
            Some(bytes) => Self::from_json(&bytes)?,
            None => Self::from_json(b"{}")?,
        };
        if let Some(bytes) = grids {
            this.grids = crate::grids::parse_catalog(&bytes).unwrap_or_else(|error| {
                log::warn!("Tasia grid catalogue could not be parsed: {error:?}");
                Vec::new()
            });
        }
        if let Some(bytes) = welcome {
            this.welcome = parse_bounded(&bytes, MAX_WELCOME_CHARS);
        }
        if let Some(bytes) = news {
            this.news = parse_bounded(&bytes, MAX_NEWS_CHARS);
        }
        if let Some(bytes) = client {
            this.merge_client(&bytes);
        }
        Ok(this)
    }
}

fn manifest(url: &str) -> Option<Source> {
    let url = public_url(url).ok()?;
    Source::manifest(url.as_str()).ok()
}

fn parse_client_config(document: &Value) -> Option<ClientConfig> {
    let mut client: ClientConfig = serde_json::from_value(document.clone()).ok()?;
    client.validate();
    Some(client)
}

impl ClientConfig {
    fn validate(&mut self) {
        self.features.retain(|name, _| {
            !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        });
        for service in [
            self.services.giphy.as_mut(),
            self.services.giphy_sdk.as_mut(),
            self.services.klipy.as_mut(),
            self.services.tasia_feedback_form.as_mut(),
            self.services.tasia_feed.as_mut(),
            self.services.flickr.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            service.api_key = bounded_api_key(&service.api_key);
            service.client_token = bounded_bearer_token(&service.client_token);
            service.base_url = https_url(&service.base_url);
            if !service.enabled {
                service.api_key.clear();
                service.client_token.clear();
                service.base_url.clear();
            }
        }
        if let Some(source) = &mut self.services.viewer_update {
            source.base_url = https_url(&source.base_url);
            if !source.enabled || source.base_url.is_empty() {
                source.base_url.clear();
            }
        }
    }
}

fn bounded_api_key(value: &str) -> String {
    let value = value.trim();
    if !value.is_empty() && value.len() <= 256 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._~-".contains(&byte)) {
        value.to_owned()
    } else {
        String::new()
    }
}

fn bounded_bearer_token(value: &str) -> String {
    let value = value.trim();
    if !value.is_empty() && value.len() <= 512 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte)) {
        value.to_owned()
    } else {
        String::new()
    }
}

fn https_url(value: &str) -> String {
    let value = value.trim();
    if value.len() > 2048 {
        return String::new();
    }
    reqwest::Url::parse(value)
        .ok()
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
        .map_or_else(String::new, |url| url.to_string())
}

fn client_limit_ok(bytes: &[u8]) -> bool {
    if bytes.len() > MAX_CLIENT_CONFIG {
        log::warn!("Tasia client configuration exceeds {MAX_CLIENT_CONFIG} bytes; ignoring it");
        return false;
    }
    true
}

const MAX_WELCOME_CHARS: usize = 1000;
const MAX_NEWS_CHARS: usize = 600;

fn parse_bounded(bytes: &[u8], max: usize) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut out = String::with_capacity(text.len().min(max));
    for c in text.chars() {
        if c != '\n' && c.is_control() {
            continue;
        }
        if out.chars().count() >= max {
            break;
        }
        out.push(c);
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn parse_welcome(value: Option<&Value>) -> Option<String> {
    parse_bounded(value?.as_str()?.as_bytes(), MAX_WELCOME_CHARS)
}

/// The only accepted remote configuration host. Service links found in the
/// documents are checked again before being used.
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

fn runtime_token() -> Option<String> {
    let token = std::env::var(API_TOKEN_ENV).ok()?;
    let valid =
        !token.is_empty() && token.len() <= 512 && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte));
    valid.then_some(token)
}

fn http_client() -> Result<reqwest::Client> {
    Ok(aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
    })?)
}

async fn fetch_public(client: &reqwest::Client, url: reqwest::Url, token: Option<&str>, limit: usize) -> Result<Vec<u8>> {
    let mut request = client.get(url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let mut response = request.send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= limit,
            "Tasia public configuration is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn read_public() -> Result<Option<PublicConfig>> {
    if let Some(path) = std::env::var_os("TASIA_PUBLIC_CONFIG_PATH") {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_DOCUMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= MAX_DOCUMENT_BYTES, "Tasia public configuration is too large");
        return PublicConfig::from_json(&bytes).map(Some);
    }
    if std::env::var_os("TASIA_PUBLIC_CONFIG_DISABLE").is_some() {
        return Ok(None);
    }
    let configured = std::env::var("TASIA_PUBLIC_CONFIG_URL").ok();
    let config_url = public_url(configured.as_deref().unwrap_or(CONFIG_URL))?;
    let grid_url = public_url(GRID_URL)?;
    let welcome_url = public_url(WELCOME_URL)?;
    let news_url = public_url(NEWS_URL)?;
    let client_url = public_url(CLIENT_CONFIG_URL)?;
    let token = runtime_token();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("create public configuration runtime")?;
    runtime.block_on(async {
        let client = http_client()?;
        let token = token.as_deref();
        let (config, grids, welcome, news, client_config) = tokio::join!(
            fetch_public(&client, config_url, None, MAX_DOCUMENT_BYTES),
            fetch_public(&client, grid_url, None, MAX_GRID),
            fetch_public(&client, welcome_url, None, MAX_WELCOME_CHARS),
            fetch_public(&client, news_url, None, MAX_NEWS),
            async {
                let Some(token) = token else { return Ok(None) };
                fetch_public(&client, client_url, Some(token), MAX_CLIENT_CONFIG).await.map(Some)
            },
        );
        for (name, result) in [
            ("profile config", config.as_ref()),
            ("grid catalogue", grids.as_ref()),
            ("welcome", welcome.as_ref()),
            ("news", news.as_ref()),
        ] {
            if let Err(error) = result {
                log::warn!("Tasia {name} unavailable; continuing without it: {error:#}");
            }
        }
        if let Err(error) = &client_config {
            log::warn!("Tasia client config unavailable; continuing without it: {error:#}");
        }
        PublicConfig::from_parts(
            config.ok(),
            grids.ok(),
            welcome.ok(),
            news.ok(),
            client_config.ok().flatten().filter(|bytes| client_limit_ok(bytes)),
        )
        .map(Some)
    })
}

/// Called before constructing App, so every panel reads the same bounded
/// snapshot. The public endpoints are optional and never hold credentials.
pub fn load() {
    if std::env::var_os("AURORA_DEMO").is_some() || aurora_updater::test_environment().is_some() {
        // Demo-only injection: the same bounded parser as the public manifest,
        // with no network and no credentials, for screenshots of the login news.
        let welcome = std::env::var("AURORA_DEMO_TASIA_WELCOME")
            .ok()
            .and_then(|text| parse_bounded(text.as_bytes(), MAX_WELCOME_CHARS));
        let news = std::env::var("AURORA_DEMO_TASIA_NEWS")
            .ok()
            .and_then(|text| parse_bounded(text.as_bytes(), MAX_NEWS_CHARS));
        if welcome.is_some() || news.is_some() {
            let _ = CONFIG.set(PublicConfig {
                marks: ProfileMarks::default(),
                grids: Vec::new(),
                welcome,
                news,
                update_source: None,
                feedback_url: None,
                feedback_token: None,
                client: None,
            });
        }
        return;
    }
    match read_public() {
        Ok(Some(config)) => {
            let _ = CONFIG.set(config);
        }
        Ok(None) => {}
        Err(error) => log::warn!("Tasia public configuration unavailable; continuing without it: {error:#}"),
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
    let config = CONFIG.get()?;
    let url = std::env::var("TASIA_FEEDBACK_URL").ok().or_else(|| config.feedback_url.clone())?;
    let url = public_url(&url).ok()?;
    let token = std::env::var("TASIA_FEEDBACK_TOKEN")
        .ok()
        .or_else(|| config.feedback_token.clone())?;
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

pub fn news() -> Option<&'static str> {
    CONFIG.get()?.news.as_deref()
}

pub fn grids() -> &'static [Grid] {
    CONFIG.get().map_or(&[], |config| config.grids.as_slice())
}

/// A provider key supplied by the public client config. The user's own key
/// always wins; disabling `gif_picker` remotely turns the fallback off.
pub fn remote_gif_key(provider: Provider) -> Option<String> {
    let client = CONFIG.get()?.client.as_ref()?;
    let config = &client.services;
    if client.features.get("gif_picker") == Some(&false) {
        return None;
    }
    let service = match provider {
        Provider::Giphy => config
            .giphy
            .as_ref()
            .filter(|s| s.enabled && !s.api_key.is_empty())
            .or_else(|| config.giphy_sdk.as_ref().filter(|s| s.enabled && !s.api_key.is_empty())),
        Provider::Klipy => config.klipy.as_ref().filter(|s| s.enabled && !s.api_key.is_empty()),
    }?;
    Some(service.api_key.clone())
}

fn trusted_service_url(service: Option<&ServiceConfig>) -> Option<String> {
    let service = service.filter(|service| service.enabled && !service.base_url.is_empty())?;
    let url = public_url(&service.base_url).ok()?;
    Some(url.to_string())
}

/// The TasiaFeed snapshot endpoint, from runtime config with a safe fallback.
pub fn snapshot_upload_url() -> String {
    let configured = CONFIG
        .get()
        .and_then(|config| config.client.as_ref())
        .and_then(|client| trusted_service_url(client.services.tasia_feed.as_ref()));
    configured.unwrap_or_else(|| crate::snapshot::tasia_feed::DEFAULT_ENDPOINT.to_owned())
}

/// The trusted Flickr proxy base; no Flickr credential ever reaches this module.
pub fn flickr_proxy_base() -> String {
    let configured = CONFIG
        .get()
        .and_then(|config| config.client.as_ref())
        .and_then(|client| trusted_service_url(client.services.flickr.as_ref()));
    configured.unwrap_or_else(|| crate::snapshot::flickr_proxy::BASE.to_owned())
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

    #[test]
    fn runtime_client_config_keeps_only_trusted_bounded_services() {
        let bytes = serde_json::to_vec(&json!({
            "schema_version": 1,
            "features": {"gif_picker": true, "bad name": false},
            "services": {
                "giphy": {"enabled": true, "api_key": "abc123", "base_url": "https://api.tasiaviewer.work/giphy"},
                "klipy": {"enabled": false, "api_key": "secret", "base_url": "https://api.tasiaviewer.work/klipy"},
                "tasia_feed": {"enabled": true, "base_url": "https://api.tasiaviewer.work/feed/api/v1/snapshots/upload.php"},
                "flickr": {"enabled": true, "base_url": "https://api.tasiaviewer.work/flickr"},
                "tasia_feedback_form": {
                    "enabled": true,
                    "base_url": "https://api.tasiaviewer.work/feedback",
                    "client_token": "runtime-token"
                }
            }
        }))
        .unwrap();
        let mut config = PublicConfig::from_json(b"{}").unwrap();
        config.merge_client(&bytes);
        let client = config.client.as_ref().expect("client config");
        assert_eq!(client.features.len(), 1);
        assert!(client.features.contains_key("gif_picker"));
        assert_eq!(client.services.giphy.as_ref().unwrap().api_key, "abc123");
        let disabled = client.services.klipy.as_ref().unwrap();
        assert!(disabled.api_key.is_empty() && disabled.base_url.is_empty());
        assert_eq!(
            trusted_service_url(client.services.tasia_feed.as_ref()).as_deref(),
            Some("https://api.tasiaviewer.work/feed/api/v1/snapshots/upload.php")
        );
        assert_eq!(
            trusted_service_url(client.services.flickr.as_ref()).as_deref(),
            Some("https://api.tasiaviewer.work/flickr")
        );
        assert_eq!(config.feedback_token.as_deref(), Some("runtime-token"));

        let mut wrong_version = config;
        wrong_version.merge_client(br#"{"schema_version":2,"services":{}}"#);
        assert!(wrong_version.client.as_ref().unwrap().services.flickr.is_some());
    }

    #[test]
    fn untrusted_service_endpoints_are_discarded() {
        let bytes = serde_json::to_vec(&json!({
            "schema_version": 1,
            "services": {
                "tasia_feed": {"enabled": true, "base_url": "https://example.invalid/upload"},
                "flickr": {"enabled": true, "base_url": "http://api.tasiaviewer.work/flickr"},
                "tasia_feedback_form": {
                    "enabled": true,
                    "base_url": "https://api.tasiaviewer.work/feedback",
                    "client_token": "bad token!"
                }
            }
        }))
        .unwrap();
        let mut config = PublicConfig::from_json(b"{}").unwrap();
        config.merge_client(&bytes);
        let client = config.client.as_ref().expect("client config");
        assert!(trusted_service_url(client.services.tasia_feed.as_ref()).is_none());
        assert!(trusted_service_url(client.services.flickr.as_ref()).is_none());
        assert!(config.feedback_token.is_none());
    }

    #[test]
    fn news_grid_and_client_config_are_parsed_together() {
        let grids = br#"<?xml version="1.0"?><llsd><map>
            <key>grid.example:8002</key><map>
              <key>gridname</key><string>Example Grid</string>
              <key>loginuri</key><array><string>https://grid.example:8002/</string></array>
            </map>
        </map></llsd>"#;
        let client = serde_json::to_vec(&json!({
            "schema_version": 1,
            "services": {"giphy": {"enabled": true, "api_key": "abc123"}}
        }))
        .unwrap();
        let config = PublicConfig::from_parts(
            None,
            Some(grids.to_vec()),
            None,
            Some("  News \u{0007} item  ".as_bytes().to_vec()),
            Some(client),
        )
        .unwrap();
        assert_eq!(config.news.as_deref(), Some("News  item"));
        assert_eq!(config.grids.len(), 1);
        assert_eq!(config.grids[0].name, "Example Grid");
        assert_eq!(config.client.as_ref().unwrap().services.giphy.as_ref().unwrap().api_key, "abc123");
    }
}
