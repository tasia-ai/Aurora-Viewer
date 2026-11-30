//! Tasia public autoconfiguration, ported from the original public-service
//! layer (`tasia_services.rs` in the Legacy Viewer sources, LGPL 2.1).
//!
//! Documents are bounded, optional and refreshed in the background: an
//! offline start keeps working and a failed refresh keeps the last good data.
//! `apikeys.php` is fetched without a token, build variable or launch setting:
//! its values are public client configuration. Private credentials, grid
//! authentication and avatar permissions never come from these endpoints.

use crate::gif_search::Provider;
use crate::grids::Grid;
use crate::world::staff::profile_marks::{MAX_DOCUMENT_BYTES, ProfileMark, ProfileMarks};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Digest;
use std::{
    collections::HashMap,
    io::Read,
    sync::{
        Arc, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

const CONFIG_URL: &str = "https://api.tasiaviewer.work/viewer/config/config.json";
const GRID_URL: &str = "https://api.tasiaviewer.work/viewer/config/grid.xml";
const WELCOME_URL: &str = "https://api.tasiaviewer.work/viewer/welcome.php";
const NEWS_URL: &str = "https://api.tasiaviewer.work/viewer/config/news.txt";
const CLIENT_CONFIG_URL: &str = "https://api.tasiaviewer.work/viewer/config/apikeys.php";
const MAX_GRID: usize = 256 * 1024;
const MAX_NEWS: usize = 16 * 1024;
const MAX_WELCOME_CHARS: usize = 1000;
const MAX_NEWS_CHARS: usize = 600;
const MAX_CLIENT_CONFIG: usize = 64 * 1024;
const MAX_LOGIN_BACKGROUND: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct PublicConfig {
    marks: ProfileMarks,
    grids: Vec<Grid>,
    welcome: Option<String>,
    news: Option<String>,
    /// `apikeys.php` values are rotatable and stay in memory only.
    client: Option<ClientConfig>,
}

fn config() -> &'static RwLock<PublicConfig> {
    static CONFIG: OnceLock<RwLock<PublicConfig>> = OnceLock::new();
    CONFIG.get_or_init(|| RwLock::new(PublicConfig::default()))
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
struct ClientConfig {
    schema_version: u32,
    config_version: String,
    generated_at: String,
    refresh_after_seconds: u64,
    features: HashMap<String, bool>,
    services: ClientServices,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
struct ClientServices {
    giphy: Option<ServiceConfig>,
    giphy_sdk: Option<ServiceConfig>,
    klipy: Option<ServiceConfig>,
    tasia_feedback: Option<ServiceConfig>,
    tasia_feedback_form: Option<ServiceConfig>,
    tasia_config: Option<ServiceConfig>,
    tasia_grids: Option<ServiceConfig>,
    tasia_grids_news: Option<ServiceConfig>,
    viewer_update: Option<ServiceConfig>,
    login_background: Option<ServiceConfig>,
    tasia_feed: Option<ServiceConfig>,
    flickr: Option<ServiceConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
struct ServiceConfig {
    enabled: bool,
    api_key: String,
    #[serde(alias = "url", alias = "baseurl")]
    base_url: String,
    client_token: String,
}

/// One successful refresh. `None` means "keep what we already have"; an
/// inner `None` is a successfully disabled or empty document.
#[derive(Default)]
struct Data {
    grids: Option<Vec<Grid>>,
    marks: Option<ProfileMarks>,
    welcome: Option<Option<String>>,
    news: Option<Option<String>>,
    client: Option<ClientConfig>,
    background: Option<(String, Option<egui::ColorImage>, Duration)>,
}

struct BackgroundImage {
    url: String,
    image: Option<Arc<egui::ColorImage>>,
    checked_at: std::time::Instant,
    refresh_after: Duration,
}

impl Default for BackgroundImage {
    fn default() -> Self {
        Self {
            url: String::new(),
            image: None,
            checked_at: std::time::Instant::now(),
            refresh_after: Duration::from_secs(300),
        }
    }
}

fn background() -> &'static RwLock<BackgroundImage> {
    static BACKGROUND: OnceLock<RwLock<BackgroundImage>> = OnceLock::new();
    BACKGROUND.get_or_init(Default::default)
}

static BACKGROUND_REVISION: AtomicU64 = AtomicU64::new(0);

/// The background service lives with the login information, as in the
/// original viewer: it is started once with the network runtime and polled
/// while the interface is alive.
#[derive(Default)]
pub struct Services {
    rx: Option<crossbeam_channel::Receiver<Data>>,
}

impl Services {
    pub fn start(runtime: &tokio::runtime::Handle) -> Self {
        if std::env::var_os("AURORA_DEMO").is_some()
            || aurora_updater::test_environment().is_some()
            || std::env::var_os("TASIA_PUBLIC_CONFIG_DISABLE").is_some()
            || std::env::var_os("TASIA_PUBLIC_CONFIG_PATH").is_some()
        {
            return Self::default();
        }
        if let Some(cached) = load_client_config_cache()
            && let Ok(mut store) = config().write()
        {
            store.client = Some(cached);
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        runtime.spawn(async move {
            loop {
                let delay = match fetch().await {
                    Ok(data) => {
                        let delay = data.client.as_ref().map_or(300, |client| client.refresh_after_seconds);
                        if tx.try_send(data).is_err() {
                            log::debug!("Tasia refresh result was not queued; retaining the last published configuration");
                        }
                        delay
                    }
                    Err(error) => {
                        log::warn!("Tasia service config unavailable; keeping the last known configuration: {error:#}");
                        300
                    }
                };
                tokio::time::sleep(Duration::from_secs(delay)).await;
            }
        });
        Self { rx: Some(rx) }
    }

    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(data) => apply(data),
            Err(crossbeam_channel::TryRecvError::Disconnected) => self.rx = None,
            Err(crossbeam_channel::TryRecvError::Empty) => {}
        }
    }
}

fn apply(data: Data) {
    if let Ok(mut store) = config().write() {
        if let Some(grids) = data.grids {
            store.grids = grids;
        }
        if let Some(marks) = data.marks {
            store.marks = marks;
        }
        if let Some(welcome) = data.welcome {
            store.welcome = welcome;
        }
        if let Some(news) = data.news {
            store.news = news;
        }
        if let Some(client) = data.client {
            log::info!(
                "Loaded Tasia client configuration version {} generated {}; feedback service configured: {}",
                client.config_version,
                client.generated_at,
                client.services.tasia_feedback.as_ref().is_some_and(|service| service.enabled)
            );
            store.client = Some(client);
        }
    }
    if let Some((url, image, refresh_after)) = data.background {
        publish_login_background(&url, image, refresh_after);
    }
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
        Ok(Self {
            marks,
            client: parse_client_config(&document),
            welcome: parse_welcome(document.get("welcome")),
            ..Self::default()
        })
    }

    /// A valid `apikeys.php` document replaces the rotatable values. An
    /// unsupported schema leaves the last good configuration untouched.
    #[cfg(test)]
    fn merge_client(&mut self, bytes: &[u8]) {
        let Some(client) = parse_client_config_document(bytes) else {
            return;
        };
        log::info!(
            "Loaded Tasia client configuration version {} generated {}",
            client.config_version,
            client.generated_at
        );
        self.client = Some(client);
    }

    #[cfg(test)]
    fn from_parts(
        config_bytes: Option<Vec<u8>>,
        grids: Option<Vec<u8>>,
        welcome: Option<Vec<u8>>,
        news: Option<Vec<u8>>,
        client: Option<Vec<u8>>,
    ) -> Result<Self> {
        let mut this = match config_bytes {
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

impl ClientConfig {
    /// Bounds public values from either document; the schema check belongs to
    /// the `apikeys.php` reader below.
    fn validate(&mut self) {
        self.config_version = bounded_string(&self.config_version, 80);
        self.generated_at = bounded_string(&self.generated_at, 40);
        self.refresh_after_seconds = self.refresh_after_seconds.clamp(300, 86_400);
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
            self.services.tasia_feedback.as_mut(),
            self.services.tasia_config.as_mut(),
            self.services.tasia_grids.as_mut(),
            self.services.tasia_grids_news.as_mut(),
            self.services.viewer_update.as_mut(),
            self.services.login_background.as_mut(),
            self.services.tasia_feed.as_mut(),
            self.services.flickr.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            service.api_key = bounded_api_key(&service.api_key);
            service.client_token = bounded_bearer_token(&service.client_token);
            service.base_url = https_url(&service.base_url, 2048);
            if !service.enabled {
                service.api_key.clear();
                service.client_token.clear();
                service.base_url.clear();
            }
        }
        if let Some(service) = &mut self.services.tasia_feedback_form {
            service.base_url = feedback_api_url(&service.base_url);
            service.client_token = bounded_bearer_token(&service.client_token);
            if !service.enabled {
                service.base_url.clear();
                service.client_token.clear();
            }
            if service.base_url.is_empty() || service.client_token.is_empty() {
                service.enabled = false;
                service.base_url.clear();
                service.client_token.clear();
            }
        }
    }

    fn validate_schema(mut self) -> Option<Self> {
        if self.schema_version != 1 {
            return None;
        }
        self.validate();
        Some(self)
    }
}

fn parse_client_config(document: &Value) -> Option<ClientConfig> {
    let mut client: ClientConfig = serde_json::from_value(document.clone()).ok()?;
    client.validate();
    Some(client)
}

/// The `apikeys.php` document is public: only its size and schema are checked.
fn parse_client_config_document(bytes: &[u8]) -> Option<ClientConfig> {
    if bytes.len() > MAX_CLIENT_CONFIG {
        log::warn!("Tasia client configuration exceeds {MAX_CLIENT_CONFIG} bytes; ignoring it");
        return None;
    }
    serde_json::from_slice::<ClientConfig>(bytes)
        .ok()
        .and_then(ClientConfig::validate_schema)
}

fn bounded_string(value: &str, max: usize) -> String {
    value.chars().filter(|character| !character.is_control()).take(max).collect()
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

/// Any bounded HTTPS URL without credentials is accepted: the document that
/// names it is the trusted source. The feedback form is the exception, since
/// its bearer token must never leave the dedicated API host.
fn https_url(value: &str, limit: usize) -> String {
    let value = value.trim();
    if value.len() > limit {
        return String::new();
    }
    reqwest::Url::parse(value)
        .ok()
        .filter(|url| url.scheme() == "https" && url.host_str().is_some() && url.username().is_empty() && url.password().is_none())
        .map_or_else(String::new, |url| url.to_string())
}

fn feedback_api_url(value: &str) -> String {
    let Ok(url) = reqwest::Url::parse(value.trim()) else {
        return String::new();
    };
    if url.scheme() == "https"
        && url.host_str() == Some("api.tasiaviewer.work")
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= 2048
    {
        url.to_string()
    } else {
        String::new()
    }
}

fn endpoint(service: Option<&ServiceConfig>, config_available: bool, fallback: &str) -> Option<(String, Option<String>)> {
    if !config_available {
        return Some((fallback.to_owned(), None));
    }
    let Some(service) = service else {
        return Some((fallback.to_owned(), None));
    };
    if !service.enabled {
        return None;
    }
    let url = if service.base_url.is_empty() { fallback } else { &service.base_url };
    Some((
        url.to_owned(),
        (!service.client_token.is_empty()).then(|| service.client_token.clone()),
    ))
}

fn client_config_cache_path() -> std::path::PathBuf {
    crate::settings::config_dir().join("tasia-client-config.json")
}

fn load_client_config_cache() -> Option<ClientConfig> {
    let path = client_config_cache_path();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) if bytes.len() <= MAX_CLIENT_CONFIG => bytes,
        Ok(_) => {
            log::warn!("Tasia cached client config exceeds {MAX_CLIENT_CONFIG} bytes; ignoring it");
            return None;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            log::debug!("Could not read cached Tasia client config: {error}");
            return None;
        }
    };
    serde_json::from_slice::<ClientConfig>(&bytes)
        .ok()
        .and_then(ClientConfig::validate_schema)
        .or_else(|| {
            log::warn!("Cached Tasia client config is invalid; ignoring it");
            None
        })
}

fn save_client_config_cache(client: &ClientConfig) {
    match serde_json::to_vec(client) {
        Ok(bytes) if bytes.len() <= MAX_CLIENT_CONFIG => {
            if let Err(error) = crate::atomic_file::write(&client_config_cache_path(), &bytes) {
                log::warn!("Could not cache Tasia client config: {error}");
            }
        }
        Ok(_) => log::warn!("Tasia client config exceeds the cache size limit; not caching it"),
        Err(error) => log::warn!("Could not serialize Tasia client config for caching: {error}"),
    }
}

fn current_client_config() -> Option<ClientConfig> {
    config().read().ok()?.client.clone()
}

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

/// The only host accepted for an explicitly overridden startup URL or a
/// developer feedback token. Service URLs found in `apikeys.php` are checked
/// by [`https_url`] instead.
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

fn http_client() -> Result<reqwest::Client> {
    Ok(aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(8))
    })?)
}

async fn fetch_bounded_once(client: &reqwest::Client, url: &str, token: Option<&str>, limit: usize) -> Result<Vec<u8>> {
    let mut request = client.get(url);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let mut response = request.send().await?.error_for_status()?;
    if response.content_length().is_some_and(|length| length > limit as u64) {
        anyhow::bail!("response exceeds {limit} bytes");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= limit,
            "Tasia public document exceeds {limit} bytes"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn fetch_bounded(client: &reqwest::Client, url: &str, token: Option<&str>, limit: usize) -> Result<Vec<u8>> {
    let mut last_error = None;
    for attempt in 0..3 {
        match fetch_bounded_once(client, url, token, limit).await {
            Ok(bytes) => return Ok(bytes),
            Err(error) => last_error = Some(error),
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(250 * (1 << attempt))).await;
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("request failed without an error")))
}

async fn read_service(client: &reqwest::Client, endpoint: Option<(String, Option<String>)>, limit: usize) -> Result<Option<Vec<u8>>> {
    let Some((url, token)) = endpoint else { return Ok(None) };
    fetch_bounded(client, &url, token.as_deref(), limit).await.map(Some)
}

fn login_background_cache_path(url: &str) -> std::path::PathBuf {
    let digest = sha2::Sha256::digest(url.as_bytes());
    let digest = digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    crate::settings::cache_dir()
        .join("tasia")
        .join("login-background")
        .join(format!("{digest}.image"))
}

fn decode_login_background(bytes: &[u8]) -> Result<egui::ColorImage> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_LOGIN_BACKGROUND,
        "login background image size is invalid"
    );
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(2160);
    limits.max_alloc = Some(40 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode()?.to_rgba8();
    let (width, height) = rgba.dimensions();
    ensure!(
        width > 0 && height > 0 && u64::from(width) * u64::from(height) <= 8_388_608,
        "login background dimensions exceed the limit"
    );
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    ))
}

async fn fetch_login_background(client: &reqwest::Client, url: &str) -> Option<egui::ColorImage> {
    let path = login_background_cache_path(url);
    let cached = tokio::task::spawn_blocking({
        let path = path.clone();
        move || {
            let metadata = std::fs::metadata(&path).ok()?;
            if metadata.len() > MAX_LOGIN_BACKGROUND as u64 {
                return None;
            }
            let bytes = std::fs::read(path).ok()?;
            decode_login_background(&bytes).ok()
        }
    })
    .await
    .ok()
    .flatten();

    let downloaded = async {
        let mut response = client.get(url).send().await?.error_for_status()?;
        let final_url = response.url();
        ensure!(
            final_url.scheme() == "https"
                && final_url.host_str().is_some()
                && final_url.username().is_empty()
                && final_url.password().is_none()
                && final_url.as_str().len() <= 2048,
            "login background redirected to an unsafe URL"
        );
        if response.content_length().is_some_and(|length| length > MAX_LOGIN_BACKGROUND as u64) {
            anyhow::bail!("login background image exceeds the size limit");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len().saturating_add(chunk.len()) <= MAX_LOGIN_BACKGROUND,
                "login background image exceeds the size limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        let decoded_bytes = bytes.clone();
        let image = tokio::task::spawn_blocking(move || decode_login_background(&decoded_bytes)).await??;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if let Err(error) = crate::atomic_file::write(&path, &bytes) {
            log::warn!("Could not cache Tasia login background: {error}");
        }
        Ok::<_, anyhow::Error>(image)
    }
    .await;
    match downloaded {
        Ok(image) => Some(image),
        Err(error) => {
            log::warn!("Tasia login background unavailable; using its cached image or the built-in background: {error:#}");
            cached
        }
    }
}

fn publish_login_background(url: &str, image: Option<egui::ColorImage>, refresh_after: Duration) {
    if let Ok(mut store) = background().write() {
        *store = BackgroundImage {
            url: url.to_owned(),
            image: image.map(Arc::new),
            checked_at: std::time::Instant::now(),
            refresh_after,
        };
    }
    BACKGROUND_REVISION.fetch_add(1, Ordering::Relaxed);
}

fn login_background_refresh_due(url: &str) -> bool {
    background()
        .read()
        .ok()
        .and_then(|store| {
            store
                .image
                .as_ref()
                .map(|_| store.url != url || store.checked_at.elapsed() >= store.refresh_after)
        })
        .unwrap_or(true)
}

/// Upload the validated remote image as an egui texture on the UI thread.
pub fn login_background_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let store = background().read().ok()?;
    let image = store.image.as_ref()?.clone();
    drop(store);
    let revision = BACKGROUND_REVISION.load(Ordering::Relaxed);
    let id = egui::Id::NULL.with("tasia_login_background_texture");
    if let Some((cached_revision, texture)) = ctx.data(|data| data.get_temp::<(u64, egui::TextureHandle)>(id))
        && cached_revision == revision
    {
        return Some(texture);
    }
    let texture = ctx.load_texture("tasia-login-background", image.as_ref().clone(), egui::TextureOptions::LINEAR);
    ctx.data_mut(|data| data.insert_temp(id, (revision, texture.clone())));
    Some(texture)
}

async fn fetch() -> Result<Data> {
    let client = http_client()?;
    let downloaded = fetch_bounded(&client, CLIENT_CONFIG_URL, None, MAX_CLIENT_CONFIG)
        .await
        .map_err(|error| log::warn!("Tasia client configuration unavailable: {error:#}"))
        .ok()
        .and_then(|bytes| parse_client_config_document(&bytes));
    if let Some(client_config) = &downloaded {
        save_client_config_cache(client_config);
    }
    let client_config = downloaded.or_else(current_client_config).or_else(load_client_config_cache);
    let config_available = client_config.is_some();
    let background_url = client_config
        .as_ref()
        .and_then(|config| config.services.login_background.as_ref())
        .filter(|service| service.enabled && !service.base_url.is_empty())
        .map(|service| service.base_url.clone());
    let background_refresh = client_config
        .as_ref()
        .map_or(300, |config| config.refresh_after_seconds)
        .clamp(300, 86_400);
    let background_due = background_url.as_deref().map_or(config_available, login_background_refresh_due);
    let grid_endpoint = endpoint(
        client_config.as_ref().and_then(|config| config.services.tasia_grids.as_ref()),
        config_available,
        GRID_URL,
    );
    let profile_endpoint = endpoint(
        client_config.as_ref().and_then(|config| config.services.tasia_config.as_ref()),
        config_available,
        CONFIG_URL,
    );
    // welcome.php is a public document with its own address; the rotatable
    // grids/news service only controls the news card, not the welcome card.
    let welcome_endpoint = endpoint(None, config_available, WELCOME_URL);
    let news_endpoint = endpoint(
        client_config.as_ref().and_then(|config| config.services.tasia_grids_news.as_ref()),
        config_available,
        NEWS_URL,
    );
    let grid_service_disabled = client_config
        .as_ref()
        .and_then(|config| config.services.tasia_grids.as_ref())
        .is_some_and(|service| !service.enabled);
    let profile_service_disabled = client_config
        .as_ref()
        .and_then(|config| config.services.tasia_config.as_ref())
        .is_some_and(|service| !service.enabled);
    let news_service_disabled = client_config
        .as_ref()
        .and_then(|config| config.services.tasia_grids_news.as_ref())
        .is_some_and(|service| !service.enabled);
    let login_background = async {
        match (background_url, background_due) {
            (Some(url), true) => Some((
                url.clone(),
                fetch_login_background(&client, &url).await,
                Duration::from_secs(background_refresh),
            )),
            (_, _) if config_available && background_due => Some((String::new(), None, Duration::from_secs(background_refresh))),
            _ => None,
        }
    };
    let (grids, config, welcome, news, background) = tokio::join!(
        read_service(&client, grid_endpoint, MAX_GRID),
        read_service(&client, profile_endpoint, MAX_DOCUMENT_BYTES),
        read_service(&client, welcome_endpoint, MAX_WELCOME_CHARS),
        read_service(&client, news_endpoint, MAX_NEWS),
        login_background,
    );
    let grids = match grids {
        Ok(Some(bytes)) => match crate::grids::parse_catalog(&bytes) {
            Ok(grids) => Some(grids),
            Err(error) => {
                log::warn!("Tasia grid catalogue could not be parsed; retaining the last successful catalogue: {error:?}");
                None
            }
        },
        Ok(None) if grid_service_disabled => Some(Vec::new()),
        Err(error) => {
            log::warn!("Tasia grid catalogue unavailable; retaining the last successful catalogue: {error:#}");
            None
        }
        Ok(None) => None,
    };
    let marks = config
        .map_err(|error| log::warn!("Tasia profile config unavailable: {error:#}"))
        .ok()
        .flatten()
        .and_then(|bytes| ProfileMarks::from_json(&bytes).ok());
    let marks = match (marks, profile_service_disabled) {
        (None, true) => Some(ProfileMarks::default()),
        (marks, _) => marks,
    };
    let welcome: Option<Option<String>> = match welcome {
        Ok(Some(bytes)) => Some(parse_bounded(&bytes, MAX_WELCOME_CHARS)),
        Ok(None) => None,
        Err(error) => {
            log::warn!("Tasia welcome message unavailable; retaining the last successful message: {error:#}");
            None
        }
    };
    let news: Option<Option<String>> = match news {
        Ok(Some(bytes)) => Some(parse_bounded(&bytes, MAX_NEWS_CHARS)),
        Ok(None) if news_service_disabled => Some(None),
        Ok(None) => None,
        Err(error) => {
            log::warn!("Tasia news unavailable; retaining the last successful news: {error:#}");
            None
        }
    };
    Ok(Data {
        grids,
        marks,
        welcome,
        news,
        client: client_config,
        background,
    })
}

/// Local-only startup data: demo text injection and the developer's JSON
/// override. Network documents are owned by [`Services::start`].
pub fn load() {
    if std::env::var_os("AURORA_DEMO").is_some() || aurora_updater::test_environment().is_some() {
        let welcome = std::env::var("AURORA_DEMO_TASIA_WELCOME")
            .ok()
            .and_then(|text| parse_bounded(text.as_bytes(), MAX_WELCOME_CHARS));
        let news = std::env::var("AURORA_DEMO_TASIA_NEWS")
            .ok()
            .and_then(|text| parse_bounded(text.as_bytes(), MAX_NEWS_CHARS));
        if (welcome.is_some() || news.is_some())
            && let Ok(mut store) = config().write()
        {
            store.welcome = welcome;
            store.news = news;
        }
        return;
    }
    let Some(path) = std::env::var_os("TASIA_PUBLIC_CONFIG_PATH") else {
        return;
    };
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| file.take(MAX_DOCUMENT_BYTES as u64 + 1).read_to_end(&mut bytes));
    match read {
        Ok(_) => match PublicConfig::from_json(&bytes) {
            Ok(parsed) => {
                if let Ok(mut store) = config().write() {
                    *store = parsed;
                }
            }
            Err(error) => log::warn!("Tasia public configuration unavailable; continuing without it: {error:#}"),
        },
        Err(error) => log::warn!("Tasia public configuration unavailable; continuing without it: {error}"),
    }
}

pub fn profile_metadata(id: &Uuid) -> Option<Arc<ProfileMark>> {
    let mark = config().read().ok()?.marks.get_arc(id)?;
    crate::world::staff::grid_matches(&mark).then_some(mark)
}

pub fn profile_mark(id: &Uuid) -> Option<Arc<ProfileMark>> {
    profile_metadata(id).filter(|mark| mark.label().is_some())
}

pub fn feedback_form_config() -> Option<(String, String)> {
    let (url, token) = if let (Ok(url), Ok(token)) = (std::env::var("TASIA_FEEDBACK_URL"), std::env::var("TASIA_FEEDBACK_TOKEN")) {
        (public_url(&url).ok()?.to_string(), token)
    } else {
        let service = config().read().ok()?.client.as_ref()?.services.tasia_feedback_form.clone()?;
        if !service.enabled || service.base_url.is_empty() || service.client_token.is_empty() {
            return None;
        }
        (service.base_url, service.client_token)
    };
    if token.is_empty() || token.len() > 512 || token.chars().any(char::is_control) {
        return None;
    }
    Some((url, token))
}

/// The configured update manifest URL changes at runtime; the updater turns
/// it into a `Source` and switches when it changes, as in the original viewer.
pub fn viewer_update_manifest_url() -> Option<String> {
    let service = config().read().ok()?.client.as_ref()?.services.viewer_update.clone()?;
    (service.enabled && !service.base_url.is_empty()).then_some(service.base_url)
}

pub fn welcome() -> Option<String> {
    config().read().ok()?.welcome.clone()
}

pub fn news() -> Option<String> {
    config().read().ok()?.news.clone()
}

/// Public text comes from a file or service and keeps its own layout: only the
/// `<username>` marker is filled when the text is shown, with the login account
/// name before login and the avatar name in world.
fn replace_username(text: &str, username: &str) -> String {
    let username = username.trim();
    if username.is_empty() {
        return text.to_owned();
    }
    const MARKER: &str = "<username>";
    let folded = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len() + username.len());
    let mut start = 0;
    while let Some(offset) = folded[start..].find(MARKER) {
        let at = start + offset;
        out.push_str(&text[start..at]);
        out.push_str(username);
        start = at + MARKER.len();
    }
    out.push_str(&text[start..]);
    out
}

pub fn welcome_for(username: &str) -> Option<String> {
    welcome().map(|text| replace_username(&text, username))
}

pub fn news_for(username: &str) -> Option<String> {
    news().map(|text| replace_username(&text, username))
}

pub fn grids() -> Vec<Grid> {
    config().read().map(|store| store.grids.clone()).unwrap_or_default()
}

/// A provider key supplied by the public client config. The user's own key
/// always wins; disabling `gif_picker` remotely turns the fallback off.
pub fn remote_gif_key(provider: Provider) -> Option<String> {
    let client = config().read().ok()?.client.clone()?;
    if client.features.get("gif_picker") == Some(&false) {
        return None;
    }
    let service = match provider {
        Provider::Giphy => client
            .services
            .giphy
            .as_ref()
            .filter(|service| service.enabled && !service.api_key.is_empty())
            .or_else(|| {
                client
                    .services
                    .giphy_sdk
                    .as_ref()
                    .filter(|service| service.enabled && !service.api_key.is_empty())
            }),
        Provider::Klipy => client
            .services
            .klipy
            .as_ref()
            .filter(|service| service.enabled && !service.api_key.is_empty()),
    }?;
    Some(service.api_key.clone())
}

fn service_url(service: Option<&ServiceConfig>) -> Option<String> {
    let service = service.filter(|service| service.enabled && !service.base_url.is_empty())?;
    Some(https_url(&service.base_url, 2048))
}

fn service_token(service: Option<&ServiceConfig>) -> Option<String> {
    let service = service.filter(|service| service.enabled)?;
    let token = bounded_bearer_token(&service.client_token);
    (!token.is_empty()).then_some(token)
}

/// The TasiaFeed snapshot endpoint, from runtime config with a safe fallback.
pub fn snapshot_upload_url() -> String {
    let client = config().read().ok().and_then(|store| store.client.clone());
    service_url(client.as_ref().and_then(|client| client.services.tasia_feed.as_ref()))
        .unwrap_or_else(|| crate::snapshot::tasia_feed::DEFAULT_ENDPOINT.to_owned())
}

/// The base kept for the legacy trusted-proxy path; the default verifier flow
/// uses the fixed backend routes. No Flickr credential reaches this module.
pub fn flickr_proxy_base() -> String {
    let client = config().read().ok().and_then(|store| store.client.clone());
    service_url(client.as_ref().and_then(|client| client.services.flickr.as_ref()))
        .unwrap_or_else(|| crate::snapshot::flickr_proxy::BASE.to_owned())
}

/// The inert public marker from `apikeys.php`, kept in memory for the legacy
/// proxy path; it is not user authentication or a launch setting.
pub fn flickr_proxy_token() -> Option<String> {
    let client = config().read().ok()?.client.clone()?;
    service_token(client.services.flickr.as_ref())
}

/// The public Flickr application key from `apikeys.php`. It is client-safe and
/// is passed to the OAuth/upload proxy; the application secret never leaves the
/// backend. Environment values take precedence for local proxy deployments.
pub fn flickr_api_key() -> Option<String> {
    let client = config().read().ok()?.client.clone()?;
    let service = client.services.flickr.as_ref().filter(|service| service.enabled)?;
    (!service.api_key.is_empty()).then(|| service.api_key.clone())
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

    /// A clean source build fetches the public client document: no build
    /// variable, launch setting or Bearer header is part of that path.
    #[test]
    fn client_document_needs_no_token() {
        let bytes = serde_json::to_vec(&json!({
            "schema_version": 1,
            "services": {"flickr": {"enabled": true, "api_key": "public-flickr-key", "client_token": "public"}}
        }))
        .unwrap();
        let client = parse_client_config_document(&bytes).unwrap();
        assert_eq!(client.services.flickr.as_ref().unwrap().api_key, "public-flickr-key");
        assert_eq!(service_token(client.services.flickr.as_ref()).as_deref(), Some("public"));
    }

    #[test]
    fn public_config_restores_profile_data_and_update_url() {
        let id = Uuid::from_u128(5);
        let bytes = serde_json::to_vec(&json!({
            "users": [{"uuid": id.to_string(), "account_type": "I-Grid", "custom_title": "Builder"}],
            "services": {"viewer_update": {"enabled": true, "base_url": "https://tasiaviewer.work/update.json"}}
        }))
        .unwrap();
        let parsed = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(parsed.marks.get(&id).unwrap().label(), Some("Builder"));
        assert_eq!(
            parsed.client.as_ref().unwrap().services.viewer_update.as_ref().unwrap().base_url,
            "https://tasiaviewer.work/update.json"
        );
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
        let parsed = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(parsed.welcome.as_deref(), Some("Welcome to Aurora"));
        assert_eq!(parsed.marks.get(&id).unwrap().label(), Some("Builder"));
        assert!(parsed.client.is_some());
    }

    #[test]
    fn welcome_and_news_use_their_own_endpoints() {
        let client = parse_client_config_document(
            br#"{"schema_version":1,"services":{"tasia_grids_news":{"enabled":true,"base_url":"https://api.tasiaviewer.work/viewer/config/news.txt"}}}"#,
        )
        .unwrap();
        assert_eq!(endpoint(None, true, WELCOME_URL), Some((WELCOME_URL.to_owned(), None)));
        assert_eq!(
            endpoint(client.services.tasia_grids_news.as_ref(), true, NEWS_URL),
            Some(("https://api.tasiaviewer.work/viewer/config/news.txt".to_owned(), None))
        );

        let disabled = parse_client_config_document(
            br#"{"schema_version":1,"services":{"tasia_grids_news":{"enabled":false,"base_url":"https://api.tasiaviewer.work/viewer/config/news.txt"}}}"#,
        )
        .unwrap();
        assert_eq!(endpoint(None, true, WELCOME_URL), Some((WELCOME_URL.to_owned(), None)));
        assert_eq!(endpoint(disabled.services.tasia_grids_news.as_ref(), true, NEWS_URL), None);
    }

    #[test]
    fn missing_and_invalid_documents_are_ignored() {
        assert!(PublicConfig::from_json(b"[]").is_err());
        assert!(PublicConfig::from_json(br#"{"users":{}}"#).is_err());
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
    fn welcome_text_is_bounded_and_filtered() {
        let bytes = serde_json::to_vec(&json!({
            "welcome": "  Hello \u{0007}Aurora\nViewer\t\u{0000}  "
        }))
        .unwrap();
        let parsed = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(parsed.welcome.as_deref(), Some("Hello Aurora\nViewer"));

        let too_long = "x".repeat(MAX_WELCOME_CHARS + 20);
        let bytes = serde_json::to_vec(&json!({ "welcome": too_long })).unwrap();
        let parsed = PublicConfig::from_json(&bytes).unwrap();
        assert_eq!(parsed.welcome.as_deref().unwrap().chars().count(), MAX_WELCOME_CHARS);
    }

    #[test]
    fn username_marker_is_replaced_without_moving_the_public_text() {
        let text = "Welcome, <USERNAME>! Glad you are here — make yourself at home and let the fun begin.";
        assert_eq!(
            replace_username(text, "Marty Resident"),
            "Welcome, Marty Resident! Glad you are here — make yourself at home and let the fun begin."
        );
        assert_eq!(replace_username("<username> and <Username>", "Marty"), "Marty and Marty");
        assert_eq!(replace_username(text, "  "), text);
        assert_eq!(replace_username("no marker", "Marty"), "no marker");
    }

    #[test]
    fn public_feedback_config_only_accepts_explicit_trusted_service() {
        let bytes = json!({
            "schema_version": 1,
            "services": {"tasia_feedback_form": {
                "enabled": true,
                "base_url": "https://api.tasiaviewer.work/feedback/",
                "client_token": "form-token"
            }}
        })
        .to_string();
        let client = parse_client_config_document(bytes.as_bytes()).unwrap();
        let service = client.services.tasia_feedback_form.unwrap();
        assert!(service.enabled);
        assert_eq!(service.base_url, "https://api.tasiaviewer.work/feedback/");
        assert_eq!(service.client_token, "form-token");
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
    fn client_config_is_versioned_bounded_and_keeps_valid_public_service_keys() {
        let bytes = json!({
            "schema_version": 1,
            "config_version": "2",
            "refresh_after_seconds": 1,
            "features": {"gif_picker": true, "bad key": true},
            "services": {
                "giphy": {"enabled": true, "api_key": "Giphy_123"},
                "giphy_sdk": {"enabled": true, "api_key": "sdk-456"},
                "klipy": {"enabled": true, "api_key": "Klipy.789"},
                "tasia_feedback": {"enabled": true, "client_token": "bad token"},
                "tasia_config": {"enabled": true, "base_url": "https://config.example/users.json", "client_token": "cfg-token"},
                "tasia_grids": {"enabled": false, "base_url": "https://grids.example/grid.xml"},
                "tasia_grids_news": {"enabled": true, "base_url": "http://news.example/news.txt"},
                "viewer_update": {"enabled": true, "base_url": "https://tasiaviewer.work/viewer/update.json"}
            }
        })
        .to_string();
        let client = parse_client_config_document(bytes.as_bytes()).unwrap();
        assert_eq!(client.config_version, "2");
        assert_eq!(client.refresh_after_seconds, 300);
        assert_eq!(client.features.len(), 1);
        assert_eq!(client.services.giphy.as_ref().unwrap().api_key, "Giphy_123");
        assert_eq!(client.services.giphy_sdk.as_ref().unwrap().api_key, "sdk-456");
        assert_eq!(client.services.klipy.as_ref().unwrap().api_key, "Klipy.789");
        assert!(client.services.tasia_feedback.as_ref().unwrap().client_token.is_empty());
        let config_service = client.services.tasia_config.as_ref().unwrap();
        assert_eq!(config_service.base_url, "https://config.example/users.json");
        assert_eq!(config_service.client_token, "cfg-token");
        assert!(!client.services.tasia_grids.as_ref().unwrap().enabled);
        assert!(client.services.tasia_grids_news.as_ref().unwrap().base_url.is_empty());
        assert_eq!(
            client.services.viewer_update.as_ref().unwrap().base_url,
            "https://tasiaviewer.work/viewer/update.json"
        );
    }

    #[test]
    fn malformed_or_unsupported_client_configuration_is_rejected() {
        for body in ["not json", "{}", r#"{"schema_version":2}"#] {
            assert!(
                parse_client_config_document(body.as_bytes()).is_none(),
                "unexpectedly accepted {body}"
            );
        }
    }

    #[test]
    fn feedback_form_configuration_cannot_send_its_bearer_token_to_another_host() {
        for url in ["http://api.tasiaviewer.work/feedback", "https://evil.test/feedback"] {
            let mut client = ClientConfig {
                schema_version: 1,
                services: ClientServices {
                    tasia_feedback_form: Some(ServiceConfig {
                        enabled: true,
                        base_url: url.into(),
                        client_token: "form-token".into(),
                        ..ServiceConfig::default()
                    }),
                    ..ClientServices::default()
                },
                ..ClientConfig::default()
            };
            client.validate();
            let service = client.services.tasia_feedback_form.unwrap();
            assert!(!service.enabled);
            assert!(service.client_token.is_empty());
        }
    }

    #[test]
    fn configured_endpoints_override_defaults_and_honor_disabled_services() {
        let service = ServiceConfig {
            enabled: true,
            base_url: "https://config.example/custom.json".into(),
            client_token: "client-token".into(),
            ..ServiceConfig::default()
        };
        assert_eq!(
            endpoint(Some(&service), true, "https://default.example/config.json"),
            Some(("https://config.example/custom.json".into(), Some("client-token".into())))
        );
        let disabled = ServiceConfig { enabled: false, ..service };
        assert_eq!(endpoint(Some(&disabled), true, "https://default.example/config.json"), None);
        assert_eq!(
            endpoint(None, false, "https://default.example/config.json"),
            Some(("https://default.example/config.json".into(), None))
        );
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
                "flickr": {"enabled": true, "api_key": "public-flickr-key", "base_url": "https://api.tasiaviewer.work/flickr", "client_token": "mock-flickr-token"},
                "tasia_feedback_form": {
                    "enabled": true,
                    "base_url": "https://api.tasiaviewer.work/feedback",
                    "client_token": "runtime-token"
                }
            }
        }))
        .unwrap();
        let client = parse_client_config_document(&bytes).unwrap();
        assert_eq!(client.features.len(), 1);
        assert_eq!(client.services.giphy.as_ref().unwrap().api_key, "abc123");
        let disabled = client.services.klipy.as_ref().unwrap();
        assert!(disabled.api_key.is_empty() && disabled.base_url.is_empty());
        assert_eq!(
            service_url(client.services.tasia_feed.as_ref()).as_deref(),
            Some("https://api.tasiaviewer.work/feed/api/v1/snapshots/upload.php")
        );
        assert_eq!(
            service_url(client.services.flickr.as_ref()).as_deref(),
            Some("https://api.tasiaviewer.work/flickr")
        );
        assert_eq!(service_token(client.services.flickr.as_ref()).as_deref(), Some("mock-flickr-token"));
        assert_eq!(
            client
                .services
                .flickr
                .as_ref()
                .and_then(|service| (!service.api_key.is_empty()).then(|| service.api_key.clone()))
                .as_deref(),
            Some("public-flickr-key")
        );
    }

    #[test]
    fn news_grid_and_client_config_are_parsed_together() {
        let grids = br#"<?xml version="1.0"?><llsd><map>
            <key>grid.example:8002</key><map>
              <key>gridname</key><string>Example Grid</string>
              <key>loginuri</key><array><string>https://grid.example:8002/</string></array>
            </map>
        </map></llsd>"#;
        let client = json!({
            "schema_version": 1,
            "services": {"giphy": {"enabled": true, "api_key": "abc123"}}
        })
        .to_string();
        let parsed = PublicConfig::from_parts(
            None,
            Some(grids.to_vec()),
            None,
            Some("  News \u{0007} item  ".as_bytes().to_vec()),
            Some(client.into_bytes()),
        )
        .unwrap();
        assert_eq!(parsed.news.as_deref(), Some("News  item"));
        assert_eq!(parsed.grids.len(), 1);
        assert_eq!(parsed.grids[0].name, "Example Grid");
        assert_eq!(parsed.client.unwrap().services.giphy.unwrap().api_key, "abc123");
    }
}
