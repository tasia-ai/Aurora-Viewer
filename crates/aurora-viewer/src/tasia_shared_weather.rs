//! Token-free client for Tasia's shared weather service.
//!
//! The service publishes a full local weather profile from our own JSON
//! files. This module only reads it and applies it to this viewer: no token,
//! no grid capability, no EEP asset and no object, name or chat field is
//! written. The operator API is not used here.
//!
//! Port of no Legacy Viewer code: this is a Tasia backend client. The store's
//! contract is in `docs/WEATHER_BACKEND.md`.

use crate::settings::GridChoice;
use crate::weather::{AuroraColours, FogTier, Precipitation, WeatherQuality, WeatherSettings};
use anyhow::{Context, Result, ensure};
use aurora_i18n::tr;
use crossbeam_channel::{Receiver, Sender, bounded};
use serde::Deserialize;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The public, read-only endpoint. No credential is sent with the request.
pub const DEFAULT_URL: &str = "https://api.tasiaviewer.work/viewer/weather/current.php";
/// A short response: the profile is a few hundred settings, not an asset.
const MAX_BODY: usize = 1024 * 1024;
const MIN_REFRESH: Duration = Duration::from_secs(30);
const MAX_REFRESH: Duration = Duration::from_secs(3600);
const ERROR_REFRESH: Duration = Duration::from_secs(30);
const PARCEL_REFRESH: Duration = Duration::from_secs(300);

/// Offline demo profile: the same JSON shape as the public service, kept in
/// the build so a capture needs neither a server nor a launch token.
const DEMO_PAYLOAD: &str = r#"{
  "schema_version": 2,
  "refresh_after_seconds": 60,
  "generated_at": "2026-11-30T12:00:00Z",
  "weather_label": "Shared snowfall",
  "water": { "state": 0.8, "from": 270, "swell": 1.8, "style": "Ocean" },
  "weather": {
    "enabled": true, "precipitation_on": true, "precipitation": "Snow", "amount": 0.85,
    "wind_on": true, "wind_min": 0.2, "wind_max": 0.6, "wind_follow_region": false, "wind_from": 90,
    "puddles": false, "puddle_distance": 40, "thunder": false, "thunder_frequency": 0.5,
    "snow_size": 0.6, "snow_settles": true, "snow_distance": 90, "snow_footprints": true,
    "snow_footprints_reach": 48, "snow_on_avatars": true, "ice": false, "snow_deep": true,
    "snow_deep_reach": 20, "aurora": true, "aurora_intensity": 0.5, "aurora_heading": 180,
    "aurora_height": 0.4, "aurora_colours": "Violet", "fog_on": true, "fog_density": 0.3,
    "fog_height": 12, "fog_drift": 0.5, "fog_follow_sky": true, "fog_colour": [0.8, 0.9, 1.0],
    "fog_from_sky": false, "fog_tier": "Volumetric", "fog_anisotropy": 0.4, "quality": "Medium"
  },
  "source": { "scope": "region", "id": "agni:00000000-0000-0000-0000-000000000002", "grid": "agni" }
}"#;

/// What the backend uses to pick a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub grid: String,
    pub agent: Option<String>,
    pub region: Option<String>,
    pub parcel: Option<String>,
    pub parcel_uuid: Option<Uuid>,
    pub group: Option<String>,
}

impl Scope {
    /// The query URL for this scope. `grid` is always sent: UUIDs can collide
    /// between grids, and the backend refuses a scope without it.
    pub fn url(&self, base: &reqwest::Url) -> reqwest::Url {
        let mut url = base.clone();
        let mut query = url.query_pairs_mut();
        query.clear().append_pair("grid", &self.grid);
        if let Some(agent) = &self.agent {
            query.append_pair("agent", agent);
        }
        if let Some(region) = &self.region {
            query.append_pair("region", region);
        }
        if let Some(parcel) = &self.parcel {
            query.append_pair("parcel", parcel);
        }
        if let Some(parcel) = self.parcel_uuid.as_ref().and_then(uuid_param) {
            query.append_pair("parcel_uuid", &parcel);
        }
        if let Some(group) = &self.group {
            query.append_pair("group", group);
        }
        drop(query);
        url
    }
}

/// A grid id the backend accepts: `agni`, `aditi`, or a clean custom host.
/// The port is dropped because the backend's slug has no colon.
pub fn grid_slug(choice: &GridChoice, host: &str) -> Option<String> {
    match choice {
        GridChoice::SecondLife => Some("agni".to_owned()),
        GridChoice::SecondLifeBeta => Some("aditi".to_owned()),
        GridChoice::Custom => {
            let host = host.trim().to_ascii_lowercase();
            let authority = match host.rsplit_once('@') {
                Some((_, after)) => after,
                None => host.as_str(),
            };
            let host_only = if let Some(inside) = authority.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                inside
            } else {
                match authority.split_once(':') {
                    Some((before, _)) => before,
                    None => authority,
                }
            };
            let mut slug = String::with_capacity(host_only.len());
            for c in host_only.trim_end_matches('.').chars() {
                let ok = c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
                slug.push(if ok { c } else { '-' });
            }
            let slug = slug.trim_matches(|c: char| matches!(c, '.' | '_' | '-'));
            if slug.is_empty() || slug.len() > 127 || !slug.as_bytes()[0].is_ascii_alphanumeric() {
                return None;
            }
            Some(slug.to_owned())
        }
    }
}

/// A canonical UUID, or `None` for a nil or malformed id. Nothing malformed
/// is sent to the public service.
pub fn uuid_param(id: &Uuid) -> Option<String> {
    if id.is_nil() {
        return None;
    }
    let text = id.to_string();
    (!text.is_empty()).then_some(text)
}

/// Current-agent lookup; each attempt gets a unique local correlation number.
#[derive(Default)]
pub struct ParcelLookup {
    key: Option<(u64, i32)>,
    pending: Option<u64>,
    next: Option<Instant>,
    id: Option<Uuid>,
}

impl ParcelLookup {
    pub fn observe(&mut self, key: Option<(u64, i32)>) {
        if self.key != key {
            self.key = key;
            self.pending = None;
            self.next = None;
            self.id = None;
        }
    }

    pub fn start(&mut self, now: Instant) -> Option<u64> {
        self.key?;
        if self.pending.is_some() || self.next.is_some_and(|at| now < at) {
            return None;
        }
        // A local ID can be reused without changing the bitmap or region.
        // Do not continue sending its old UUID during revalidation.
        self.id = None;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let request = NEXT
            .try_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |n| {
                n.checked_add(1)
            })
            .ok()?;
        self.pending = Some(request);
        Some(request)
    }

    pub fn complete(&mut self, request: u64, id: Option<Uuid>, now: Instant) {
        if self.pending != Some(request) {
            return;
        }
        self.pending = None;
        self.id = id.filter(|id| !id.is_nil());
        self.next = Some(now + if self.id.is_some() { PARCEL_REFRESH } else { ERROR_REFRESH });
    }

    pub fn id_for(&self, key: Option<(u64, i32)>) -> Option<Uuid> {
        (key.is_some() && self.key == key).then_some(self.id).flatten()
    }
}

/// The endpoint may be rotated with `AURORA_WEATHER_URL`, but only to HTTPS:
/// no token and no plain-HTTP fallback is ever sent by the viewer.
pub fn endpoint(input: &str) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(input.trim()).ok()?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEnvelope {
    schema_version: u32,
    refresh_after_seconds: u64,
    #[serde(default)]
    generated_at: String,
    weather_label: String,
    weather: WireSettings,
    #[serde(default, deserialize_with = "present")]
    water: Option<WaterOverride>,
    source: WireSource,
}

fn request_url(scope: &Scope, base: &reqwest::Url, water_enabled: bool) -> reqwest::Url {
    let mut url = scope.url(base);
    if water_enabled {
        url.query_pairs_mut().append_pair("water", "1");
    }
    url
}

/// Optional fields replace only the corresponding local sea values.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaterOverride {
    #[serde(default, deserialize_with = "present")]
    state: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    from: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    swell: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    chop: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    fetch: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    choppiness: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    foam: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    spray: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    max_height: Option<f32>,
    #[serde(default, deserialize_with = "present")]
    style: Option<crate::weather::sea::SeaStyle>,
}

fn present<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl WaterOverride {
    fn validate(&self) -> Result<()> {
        let fields = [
            (self.state, 0.0, 1.0),
            (self.from, 0.0, 360.0),
            (self.swell, 0.0, 2.0),
            (self.chop, 0.0, 2.0),
            (self.fetch, 0.5, 50.0),
            (self.choppiness, 0.2, 1.6),
            (self.foam, 0.0, 2.0),
            (self.spray, 0.0, 2.0),
            (self.max_height, 0.1, 10.0),
        ];
        ensure!(
            fields.iter().any(|(v, _, _)| v.is_some()) || self.style.is_some(),
            "empty water override"
        );
        ensure!(
            fields
                .iter()
                .all(|(v, min, max)| v.is_none_or(|n| n.is_finite() && n >= *min && n <= *max)),
            "water override out of range"
        );
        Ok(())
    }

    pub fn apply(&self, local: &crate::weather::sea::SeaSettings) -> crate::weather::sea::SeaSettings {
        let mut sea = local.clone();
        if let Some(v) = self.swell {
            sea.shape.swell = v;
        }
        if let Some(v) = self.chop {
            sea.shape.chop = v;
        }
        if let Some(v) = self.fetch {
            sea.shape.fetch = v;
        }
        if let Some(v) = self.choppiness {
            sea.shape.choppiness = v;
        }
        if let Some(v) = self.foam {
            sea.shape.foam = v;
        }
        if let Some(v) = self.spray {
            sea.shape.spray = v;
        }
        if let Some(v) = self.style {
            sea.shape.style = v;
        }
        sea
    }

    /// State and heading overlay the resolved live wind, not the saved Mine
    /// fields. A calm wind has no heading; use the local compass as fallback.
    pub fn wind(&self, wind: glam::Vec2, local_from: f32) -> glam::Vec2 {
        if self.state.is_none() && self.from.is_none() {
            return wind;
        }
        let speed = self
            .state
            .map_or_else(|| wind.length(), |state| state * crate::weather::sea::MAX_WIND);
        let direction = if let Some(from) = self.from {
            let radians = from.to_radians();
            -glam::Vec2::new(radians.sin(), radians.cos())
        } else {
            wind.try_normalize().unwrap_or_else(|| {
                let radians = local_from.to_radians();
                -glam::Vec2::new(radians.sin(), radians.cos())
            })
        };
        direction * speed
    }

    /// The website's explicit numeric limit is metres, including 10 m; it
    /// must not inherit the local slider's "no limit" sentinel.
    pub fn tune(&self, local: &crate::weather::sea::SeaSettings) -> aurora_render::water_sea::SeaTune {
        let mut tune = self.apply(local).tune();
        if let Some(height) = self.max_height {
            tune.max_height = height;
        }
        tune
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSource {
    scope: String,
    id: String,
    grid: String,
}

/// Every number is optional on the wire so a missing field is an error, not
/// `serde(default)`'s silent fallback. The backend validates the same bounds.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSettings {
    enabled: Option<bool>,
    precipitation_on: Option<bool>,
    wind_on: Option<bool>,
    wind_follow_region: Option<bool>,
    puddles: Option<bool>,
    thunder: Option<bool>,
    snow_settles: Option<bool>,
    snow_footprints: Option<bool>,
    snow_on_avatars: Option<bool>,
    ice: Option<bool>,
    snow_deep: Option<bool>,
    aurora: Option<bool>,
    fog_on: Option<bool>,
    fog_follow_sky: Option<bool>,
    fog_from_sky: Option<bool>,
    amount: Option<f32>,
    wind_min: Option<f32>,
    wind_max: Option<f32>,
    wind_from: Option<f32>,
    puddle_distance: Option<f32>,
    thunder_frequency: Option<f32>,
    snow_size: Option<f32>,
    snow_distance: Option<f32>,
    snow_footprints_reach: Option<f32>,
    snow_deep_reach: Option<f32>,
    aurora_intensity: Option<f32>,
    aurora_heading: Option<f32>,
    aurora_height: Option<f32>,
    fog_density: Option<f32>,
    fog_height: Option<f32>,
    fog_drift: Option<f32>,
    fog_anisotropy: Option<f32>,
    precipitation: Option<Precipitation>,
    aurora_colours: Option<AuroraColours>,
    fog_tier: Option<FogTier>,
    quality: Option<WeatherQuality>,
    fog_colour: Option<[f32; 3]>,
}

/// A validated profile from the service, kept as the last good answer.
#[derive(Debug, Clone)]
pub struct Profile {
    pub weather: WeatherSettings,
    pub water: Option<WaterOverride>,
    pub label: String,
    pub source_scope: String,
    pub source_grid: String,
    pub refresh: Duration,
}

/// What a request returned. A `304` keeps the last good profile.
#[derive(Debug, Clone)]
pub enum FetchOutcome {
    Updated { profile: Box<Profile>, etag: Option<String> },
    NotModified,
}

fn required<T>(value: Option<T>, name: &'static str) -> Result<T> {
    value.ok_or_else(|| anyhow::anyhow!("missing weather setting {name}"))
}

fn boolean(value: Option<bool>, name: &'static str) -> Result<bool> {
    required(value, name)
}

fn number(value: Option<f32>, name: &'static str, min: f32, max: f32) -> Result<f32> {
    let value = required(value, name)?;
    ensure!(
        value.is_finite() && (min..=max).contains(&value),
        "weather setting {name} out of range"
    );
    Ok(value)
}

fn safe_text(value: &str, max: usize) -> Result<&str> {
    ensure!(
        !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control),
        "weather text is empty, too long or has control characters"
    );
    Ok(value)
}

fn parse_profile(bytes: &[u8], expected_grid: &str) -> Result<Profile> {
    let wire: WireEnvelope = serde_json::from_slice(bytes).context("invalid weather response")?;
    if let Some(water) = &wire.water {
        water.validate()?;
    }
    ensure!(wire.schema_version == 2, "unsupported weather schema {}", wire.schema_version);
    ensure!(wire.generated_at.len() <= 40, "weather timestamp is too long");
    let label = safe_text(&wire.weather_label, 80)?.to_owned();
    let source_grid = safe_text(&wire.source.grid, 127)?.to_owned();
    ensure!(source_grid == expected_grid, "weather grid does not match the request");
    const SCOPES: [&str; 7] = ["agent", "people", "group", "parcel", "region", "grid", "default"];
    ensure!(SCOPES.contains(&wire.source.scope.as_str()), "unknown weather source scope");
    safe_text(&wire.source.id, 255)?;
    let refresh = Duration::from_secs(wire.refresh_after_seconds).clamp(MIN_REFRESH, MAX_REFRESH);
    let w = wire.weather;
    let weather = WeatherSettings {
        enabled: boolean(w.enabled, "enabled")?,
        precipitation_on: boolean(w.precipitation_on, "precipitation_on")?,
        precipitation: required(w.precipitation, "precipitation")?,
        amount: number(w.amount, "amount", 0.0, 1.0)?,
        wind_on: boolean(w.wind_on, "wind_on")?,
        wind_min: number(w.wind_min, "wind_min", 0.0, 1.0)?,
        wind_max: number(w.wind_max, "wind_max", 0.0, 1.0)?,
        wind_follow_region: boolean(w.wind_follow_region, "wind_follow_region")?,
        wind_from: number(w.wind_from, "wind_from", 0.0, 360.0)?,
        puddles: boolean(w.puddles, "puddles")?,
        puddle_distance: number(w.puddle_distance, "puddle_distance", 10.0, 256.0)?,
        thunder: boolean(w.thunder, "thunder")?,
        thunder_frequency: number(w.thunder_frequency, "thunder_frequency", 0.0, 1.0)?,
        snow_size: number(w.snow_size, "snow_size", 0.0, 1.0)?,
        snow_settles: boolean(w.snow_settles, "snow_settles")?,
        snow_distance: number(w.snow_distance, "snow_distance", 20.0, 256.0)?,
        snow_footprints: boolean(w.snow_footprints, "snow_footprints")?,
        snow_footprints_reach: number(w.snow_footprints_reach, "snow_footprints_reach", 32.0, 64.0)?,
        snow_on_avatars: boolean(w.snow_on_avatars, "snow_on_avatars")?,
        ice: boolean(w.ice, "ice")?,
        snow_deep: boolean(w.snow_deep, "snow_deep")?,
        snow_deep_reach: number(w.snow_deep_reach, "snow_deep_reach", 10.0, 40.0)?,
        aurora: boolean(w.aurora, "aurora")?,
        aurora_intensity: number(w.aurora_intensity, "aurora_intensity", 0.0, 1.0)?,
        aurora_heading: number(w.aurora_heading, "aurora_heading", 0.0, 360.0)?,
        aurora_height: number(w.aurora_height, "aurora_height", 0.0, 1.0)?,
        aurora_colours: required(w.aurora_colours, "aurora_colours")?,
        fog_on: boolean(w.fog_on, "fog_on")?,
        fog_density: number(w.fog_density, "fog_density", 0.0, 1.0)?,
        fog_height: number(w.fog_height, "fog_height", 1.0, 60.0)?,
        fog_drift: number(w.fog_drift, "fog_drift", 0.0, 1.0)?,
        fog_follow_sky: boolean(w.fog_follow_sky, "fog_follow_sky")?,
        fog_colour: required(w.fog_colour, "fog_colour")?,
        fog_from_sky: boolean(w.fog_from_sky, "fog_from_sky")?,
        fog_tier: required(w.fog_tier, "fog_tier")?,
        fog_anisotropy: number(w.fog_anisotropy, "fog_anisotropy", 0.0, 0.9)?,
        quality: required(w.quality, "quality")?,
        // The profile is an explicit choice: let it win over AURORA_RAIN and
        // the other demo/session overrides until the user edits the window.
        touched: true,
        former_region_weather: None,
    };
    ensure!(
        weather.fog_colour.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)),
        "weather setting fog_colour out of range"
    );
    Ok(Profile {
        weather,
        water: wire.water,
        label,
        source_scope: wire.source.scope,
        source_grid,
        refresh,
    })
}

/// One bounded GET. `etag` turns an unchanged answer into a small `304`.
pub async fn fetch(client: &reqwest::Client, url: reqwest::Url, etag: Option<&str>, grid: &str) -> Result<FetchOutcome> {
    let mut request = client.get(url);
    if let Some(tag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, tag);
    }
    let response = request.send().await.context("shared weather request failed")?;
    let validator = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        ensure!(etag.is_some(), "unsolicited shared weather not-modified response");
        return Ok(FetchOutcome::NotModified);
    }
    ensure!(
        response.status().is_success(),
        "shared weather status {}",
        response.status().as_u16()
    );
    ensure!(
        response.content_length().is_none_or(|len| len <= MAX_BODY as u64),
        "shared weather response is too large"
    );
    let mut body = Vec::new();
    let mut response = response;
    while let Some(chunk) = response.chunk().await.context("shared weather body failed")? {
        ensure!(
            body.len().saturating_add(chunk.len()) <= MAX_BODY,
            "shared weather response is too large"
        );
        body.extend_from_slice(&chunk);
    }
    let profile = parse_profile(&body, grid)?;
    Ok(FetchOutcome::Updated {
        profile: Box::new(profile),
        etag: validator,
    })
}

/// The non-blocking, app-owned service. Results come back through a bounded
/// channel; the frame loop only calls `tick` and takes a finished profile.
pub struct Service {
    base: reqwest::Url,
    client: reqwest::Client,
    tx: Sender<(u64, Result<FetchOutcome, String>)>,
    rx: Receiver<(u64, Result<FetchOutcome, String>)>,
    enabled: bool,
    water_enabled: bool,
    pending: bool,
    scope: Option<Scope>,
    scope_generation: u64,
    etag: Option<String>,
    next_at: Instant,
    /// The offline demo loads its profile from `DEMO_PAYLOAD`; it never
    /// starts a network request, even on a refresh timer.
    fixture: bool,
    pub profile: Option<Profile>,
    pub failed: bool,
}

impl Service {
    fn new() -> Option<Self> {
        let raw = std::env::var("AURORA_WEATHER_URL").unwrap_or_else(|_| DEFAULT_URL.to_owned());
        let base = endpoint(&raw)?;
        let client = aurora_proxy::http_client(|builder| {
            builder
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(4))
                .timeout(Duration::from_secs(8))
        })
        .ok()?;
        let (tx, rx) = bounded(1);
        Some(Self {
            base,
            client,
            tx,
            rx,
            enabled: false,
            water_enabled: false,
            pending: false,
            scope: None,
            scope_generation: 0,
            etag: None,
            next_at: Instant::now(),
            fixture: false,
            profile: None,
            failed: false,
        })
    }

    /// The app owns one service. In demo mode `AURORA_DEMO_SHARED_WEATHER`
    /// loads the checked-in profile through the same parser, so a capture
    /// can show the applied weather without contacting a server.
    pub fn from_environment() -> Option<Self> {
        let mut service = Self::new()?;
        if std::env::var_os("AURORA_DEMO").is_some() && std::env::var("AURORA_DEMO_SHARED_WEATHER").as_deref() == Ok("1") {
            service.profile = parse_profile(DEMO_PAYLOAD.as_bytes(), "agni").ok();
            service.enabled = service.profile.is_some();
            service.fixture = service.enabled;
            service.next_at = Instant::now() + Duration::from_secs(86_400);
        }
        Some(service)
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn water_enabled(&self) -> bool {
        self.water_enabled
    }

    pub fn active(&self) -> bool {
        self.enabled || self.water_enabled
    }

    pub fn set_water_enabled(&mut self, enabled: bool) {
        if self.water_enabled != enabled {
            self.water_enabled = enabled;
            if !self.fixture
                && let Some(profile) = &mut self.profile
            {
                profile.water = None;
            }
            self.reset_request();
        }
    }

    pub fn status(&self) -> String {
        match (&self.profile, self.failed) {
            (Some(profile), false) => tr!(
                "ui-weather-shared-source",
                label = profile.label.as_str(),
                scope = profile.source_scope.as_str(),
                grid = profile.source_grid.as_str()
            )
            .to_owned(),
            (_, true) => tr!("ui-weather-shared-unavailable").to_owned(),
            (None, false) => tr!("ui-weather-shared-waiting").to_owned(),
        }
    }

    pub fn water_status(&self) -> String {
        if !self.failed && self.profile.as_ref().is_some_and(|profile| profile.water.is_none()) {
            tr!("ui-sea-shared-none").to_owned()
        } else {
            self.status()
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.reset_request();
    }

    fn reset_request(&mut self) {
        // In-flight replies from before either transition must not become
        // current, including when the switch is toggled off and back on.
        self.scope_generation = self.scope_generation.wrapping_add(1);
        if !self.fixture && !self.active() {
            self.profile = None;
        }
        self.etag = None;
        self.failed = false;
        self.next_at = Instant::now();
    }

    /// Takes a result if one arrived, and starts one request when due. The
    /// accepted profile stays here; the frame reads it without cloning.
    pub fn tick(&mut self, rt: &tokio::runtime::Handle, scope: Option<Scope>) {
        if self.active() && !self.fixture && self.scope != scope {
            self.scope = scope;
            self.scope_generation = self.scope_generation.wrapping_add(1);
            self.etag = None;
            self.profile = None;
            self.next_at = Instant::now();
        }
        while let Ok((generation, result)) = self.rx.try_recv() {
            self.pending = false;
            if self.scope_generation != generation {
                continue;
            }
            match result {
                Ok(FetchOutcome::Updated { profile, etag }) => {
                    self.failed = false;
                    self.etag = etag;
                    self.next_at = Instant::now() + profile.refresh;
                    self.profile = Some(*profile);
                }
                Ok(FetchOutcome::NotModified) => {
                    self.failed = false;
                    self.next_at = Instant::now() + self.profile.as_ref().map_or(ERROR_REFRESH, |p| p.refresh);
                }
                Err(_) => {
                    self.failed = true;
                    self.etag = None;
                    self.next_at = Instant::now() + ERROR_REFRESH;
                }
            }
        }
        if !self.active() || self.fixture {
            return;
        }
        if self.pending || Instant::now() < self.next_at {
            return;
        }
        let Some(url) = self.scope.as_ref().map(|scope| request_url(scope, &self.base, self.water_enabled)) else {
            return;
        };
        let grid = self.scope.as_ref().map(|scope| scope.grid.clone()).unwrap_or_default();
        let generation = self.scope_generation;
        let client = self.client.clone();
        let etag = self.etag.clone();
        let tx = self.tx.clone();
        self.pending = true;
        rt.spawn(async move {
            let result = fetch(&client, url, etag.as_deref(), &grid).await.map_err(|error| error.to_string());
            let _ = tx.send((generation, result));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_custom() -> GridChoice {
        GridChoice::Custom
    }

    #[test]
    fn grid_slugs_drop_ports_and_keep_only_backend_characters() {
        assert_eq!(grid_slug(&GridChoice::SecondLife, "").as_deref(), Some("agni"));
        assert_eq!(grid_slug(&GridChoice::SecondLifeBeta, "").as_deref(), Some("aditi"));
        assert_eq!(
            grid_slug(&grid_custom(), " MyGrid.Example.COM:8007 ").as_deref(),
            Some("mygrid.example.com")
        );
        assert_eq!(grid_slug(&grid_custom(), "grid/one").as_deref(), Some("grid-one"));
        assert_eq!(grid_slug(&grid_custom(), "::1"), None);
    }

    #[test]
    fn scope_url_always_has_grid_and_omits_unknown_ids() {
        let base = endpoint(DEFAULT_URL).expect("default endpoint");
        let scope = Scope {
            grid: "agni".to_owned(),
            agent: Some("00000000-0000-0000-0000-000000000001".to_owned()),
            region: None,
            parcel: Some("12".to_owned()),
            parcel_uuid: None,
            group: None,
        };
        let url = scope.url(&base);
        let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        assert_eq!(
            pairs,
            vec![
                ("grid".into(), "agni".into()),
                ("agent".into(), "00000000-0000-0000-0000-000000000001".into()),
                ("parcel".into(), "12".into())
            ]
        );
        assert_eq!(uuid_param(&Uuid::nil()), None);
        let mut with_uuid = scope.clone();
        with_uuid.parcel_uuid = Some(Uuid::from_u128(42));
        assert!(
            with_uuid
                .url(&base)
                .query_pairs()
                .any(|(k, v)| k == "parcel_uuid" && v == Uuid::from_u128(42).to_string())
        );
        with_uuid.parcel_uuid = Some(Uuid::nil());
        assert!(!with_uuid.url(&base).query_pairs().any(|(k, _)| k == "parcel_uuid"));
    }

    #[test]
    fn parcel_lookup_rejects_late_answers_even_after_return_and_retries_failures() {
        let now = Instant::now();
        let mut lookup = ParcelLookup::default();
        lookup.observe(Some((1, 7)));
        let first = lookup.start(now).expect("first request");
        lookup.observe(Some((1, 8)));
        lookup.observe(Some((1, 7)));
        let second = lookup.start(now).expect("fresh request on return");
        lookup.complete(first, Some(Uuid::from_u128(1)), now);
        assert_eq!(lookup.id_for(Some((1, 7))), None);
        lookup.complete(second, Some(Uuid::nil()), now);
        assert_eq!(lookup.start(now + Duration::from_secs(29)), None);
        let third = lookup.start(now + Duration::from_secs(30)).expect("retry");
        lookup.complete(third, Some(Uuid::from_u128(2)), now);
        assert_eq!(lookup.id_for(Some((1, 7))), Some(Uuid::from_u128(2)));
        lookup.observe(Some((2, 7)));
        assert_eq!(lookup.id_for(Some((2, 7))), None);
        lookup.observe(None);
        assert_eq!(lookup.start(now), None);
    }

    #[test]
    fn parcel_lookup_refreshes_same_key_and_rejects_older_responses() {
        let now = Instant::now();
        let mut lookup = ParcelLookup::default();
        let key = Some((1, 7));
        lookup.observe(key);
        let first = lookup.start(now).unwrap();
        lookup.complete(first, Some(Uuid::from_u128(1)), now);
        assert_eq!(lookup.start(now + PARCEL_REFRESH - Duration::from_secs(1)), None);
        let refresh = lookup.start(now + PARCEL_REFRESH).unwrap();
        assert_eq!(lookup.id_for(key), None);
        lookup.complete(first, Some(Uuid::from_u128(1)), now + PARCEL_REFRESH);
        assert_eq!(lookup.id_for(key), None);
        lookup.complete(refresh, Some(Uuid::from_u128(2)), now + PARCEL_REFRESH);
        assert_eq!(lookup.id_for(key), Some(Uuid::from_u128(2)));
        assert_eq!(lookup.id_for(Some((2, 7))), None);
    }

    #[test]
    fn disabled_and_reenabled_service_discards_in_flight_response() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut service = Service::new().unwrap();
        service.set_enabled(true);
        let generation = service.scope_generation;
        service.pending = true;
        service.set_enabled(false);
        service
            .tx
            .send((
                generation,
                Ok(FetchOutcome::Updated {
                    profile: Box::new(parse_profile(PAYLOAD.as_bytes(), "agni").unwrap()),
                    etag: Some("old".into()),
                }),
            ))
            .unwrap();
        service.tick(rt.handle(), None);
        assert!(!service.pending && service.profile.is_none() && service.etag.is_none());

        service.set_enabled(true);
        let generation = service.scope_generation;
        service.pending = true;
        service.set_enabled(false);
        service.set_enabled(true);
        service.tx.send((generation, Err("late".into()))).unwrap();
        service.tick(rt.handle(), None);
        assert!(!service.pending && !service.failed && service.profile.is_none());
    }

    #[test]
    fn endpoint_refuses_credentials_and_plain_http() {
        assert!(endpoint("http://example.test/current.php").is_none());
        assert!(endpoint("http://127.0.0.1:8080/current.php").is_none());
        assert!(endpoint("https://user:pass@example.test/current.php").is_none());
        let clean = endpoint("https://example.test/current.php?q=1").expect("HTTPS endpoint");
        assert_eq!(clean.query(), None);
    }

    const PAYLOAD: &str = r#"{
      "schema_version": 2,
      "refresh_after_seconds": 60,
      "generated_at": "2026-11-30T12:00:00Z",
      "weather_label": "Snowfall",
      "weather": {
        "enabled": true, "precipitation_on": true, "precipitation": "Snow", "amount": 0.75,
        "wind_on": true, "wind_min": 0.2, "wind_max": 0.6, "wind_follow_region": false, "wind_from": 90,
        "puddles": false, "puddle_distance": 40, "thunder": false, "thunder_frequency": 0.5,
        "snow_size": 0.6, "snow_settles": true, "snow_distance": 90, "snow_footprints": true,
        "snow_footprints_reach": 48, "snow_on_avatars": true, "ice": false, "snow_deep": true,
        "snow_deep_reach": 20, "aurora": true, "aurora_intensity": 0.5, "aurora_heading": 180,
        "aurora_height": 0.4, "aurora_colours": "Violet", "fog_on": true, "fog_density": 0.3,
        "fog_height": 12, "fog_drift": 0.5, "fog_follow_sky": true, "fog_colour": [0.8, 0.9, 1.0],
        "fog_from_sky": false, "fog_tier": "Volumetric", "fog_anisotropy": 0.4, "quality": "Medium"
      },
      "source": { "scope": "region", "id": "agni:00000000-0000-0000-0000-000000000002", "grid": "agni" }
    }"#;

    #[test]
    fn a_full_backend_profile_is_accepted() {
        let profile = parse_profile(PAYLOAD.as_bytes(), "agni").expect("valid payload");
        assert_eq!(profile.label, "Snowfall");
        assert_eq!(profile.source_scope, "region");
        assert!(profile.weather.enabled && profile.weather.precipitation_on);
        assert_eq!(profile.weather.precipitation, Precipitation::Snow);
        assert_eq!(profile.weather.aurora_colours, AuroraColours::Violet);
        assert_eq!(profile.weather.fog_tier, FogTier::Volumetric);
        assert_eq!(profile.weather.quality, WeatherQuality::Medium);
        assert!(profile.weather.touched);
        assert_eq!(profile.refresh, Duration::from_secs(60));
    }

    #[test]
    fn a_missing_or_out_of_range_setting_is_an_error() {
        let missing = PAYLOAD.replace("\"amount\": 0.75,", "");
        assert!(parse_profile(missing.as_bytes(), "agni").is_err());
        let bad = PAYLOAD.replace("\"amount\": 0.75", "\"amount\": 9.0");
        assert!(parse_profile(bad.as_bytes(), "agni").is_err());
        let nan = PAYLOAD.replace("\"amount\": 0.75", "\"amount\": null");
        assert!(parse_profile(nan.as_bytes(), "agni").is_err());
        let other_grid = PAYLOAD.replace("\"grid\": \"agni\" }", "\"grid\": \"aditi\" }");
        assert!(parse_profile(other_grid.as_bytes(), "agni").is_err());
    }

    #[test]
    fn the_envelope_is_not_a_weather_settings_payload() {
        // `WeatherSettings` has `serde(default)`: ignoring unknown fields
        // silently yields the defaults, never the profile's values. This is
        // why `parse_profile` reads the strict wire envelope instead.
        let loose = serde_json::from_str::<WeatherSettings>(PAYLOAD).expect("defaults ignore unknown fields");
        let profile = parse_profile(PAYLOAD.as_bytes(), "agni").expect("valid payload");
        assert_ne!(loose, profile.weather);
        assert!(!loose.enabled);
        assert_eq!(loose.precipitation, Precipitation::Rain);
        assert_eq!(loose.amount, 1.0);
    }

    #[test]
    fn the_demo_fixture_uses_the_same_backend_schema() {
        let profile = parse_profile(DEMO_PAYLOAD.as_bytes(), "agni").expect("demo payload");
        assert_eq!(profile.label, "Shared snowfall");
        assert!(profile.weather.snowing());
        assert!(profile.water.is_some());
    }

    #[test]
    fn water_is_optional_validated_and_applied_without_changing_local_settings() {
        let old = parse_profile(PAYLOAD.as_bytes(), "agni").unwrap();
        assert!(old.water.is_none());
        let payload = PAYLOAD.replace(
            "\"weather_label\": \"Snowfall\",",
            "\"weather_label\": \"Snowfall\", \"water\": {\"state\": 0.7, \"foam\": 1.5, \"style\": \"Ocean\"},",
        );
        let profile = parse_profile(payload.as_bytes(), "agni").unwrap();
        let local = crate::weather::sea::SeaSettings::default();
        let drawn = profile.water.unwrap().apply(&local);
        assert_eq!(drawn.shape.state, local.shape.state);
        assert_eq!(drawn.shape.foam, 1.5);
        assert_eq!(drawn.from, local.from);
        assert_eq!(drawn.source, local.source);
        assert_eq!(local, crate::weather::sea::SeaSettings::default());
        assert!(parse_profile(payload.replace("\"foam\": 1.5", "\"foam\": 3.0").as_bytes(), "agni").is_err());
        assert!(parse_profile(payload.replace("\"Ocean\"", "\"Unknown\"").as_bytes(), "agni").is_err());
        assert!(parse_profile(payload.replace("\"foam\": 1.5", "\"unknown\": 1.5").as_bytes(), "agni").is_err());
        assert!(parse_profile(payload.replace("\"foam\": 1.5", "\"foam\": null").as_bytes(), "agni").is_err());
    }

    #[test]
    fn partial_wind_overrides_preserve_the_resolved_live_component() {
        use crate::weather::sea::{MAX_WIND, SeaSettings, SeaSource};
        let state: WaterOverride = serde_json::from_str(r#"{"state":0.5}"#).unwrap();
        let from: WaterOverride = serde_json::from_str(r#"{"from":270}"#).unwrap();
        let region = glam::Vec2::new(0.0, -8.0);
        let weather = glam::Vec2::new(-6.0, 0.0);
        for source in [SeaSource::Auto, SeaSource::Region, SeaSource::Weather, SeaSource::Mine] {
            let local = SeaSettings {
                source,
                ..SeaSettings::default()
            };
            let resolved = local.wind(region, Some(weather));
            let state_wind = state.wind(resolved, local.from);
            assert!((state_wind.length() - 0.5 * MAX_WIND).abs() < 1e-4);
            assert!((state_wind.normalize() - resolved.normalize()).length() < 1e-4);
            let from_wind = from.wind(resolved, local.from);
            assert!((from_wind.length() - resolved.length()).abs() < 1e-4);
            assert!((from_wind.normalize() - glam::Vec2::X).length() < 1e-4);
        }
        assert!((state.wind(glam::Vec2::ZERO, 270.0) - glam::Vec2::X * (0.5 * MAX_WIND)).length() < 1e-4);
        assert_eq!(from.wind(glam::Vec2::ZERO, 0.0), glam::Vec2::ZERO);
    }

    #[test]
    fn explicit_shared_height_is_metres_independent_of_extreme_mode() {
        for extreme in [false, true] {
            let local = crate::weather::sea::SeaSettings {
                extreme,
                max_height: 3.0,
                ..Default::default()
            };
            for height in [0.1, 3.0, 9.9, 10.0] {
                let water: WaterOverride = serde_json::from_str(&format!(r#"{{"max_height":{height}}}"#)).unwrap();
                water.validate().unwrap();
                assert_eq!(water.tune(&local).max_height, height);
            }
            let water: WaterOverride = serde_json::from_str(r#"{"foam":0.5}"#).unwrap();
            assert_eq!(water.tune(&local).max_height, local.tune().max_height);
            assert_eq!(local.max_height, 3.0);
        }
    }

    #[test]
    fn stale_water_replies_and_etags_are_discarded_on_toggle_and_scope_change() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut service = Service::new().unwrap();
        service.set_enabled(true);
        service.set_water_enabled(true);
        let profile = parse_profile(DEMO_PAYLOAD.as_bytes(), "agni").unwrap();
        service.profile = Some(profile.clone());
        service.etag = Some("old".into());
        let generation = service.scope_generation;
        service.pending = true;
        service.set_water_enabled(false);
        assert!(service.profile.as_ref().unwrap().water.is_none());
        assert!(service.etag.is_none());
        service.set_water_enabled(true);
        service
            .tx
            .send((
                generation,
                Ok(FetchOutcome::Updated {
                    profile: Box::new(profile.clone()),
                    etag: Some("stale".into()),
                }),
            ))
            .unwrap();
        service.tick(rt.handle(), None);
        assert!(service.profile.as_ref().unwrap().water.is_none());
        assert!(service.etag.is_none());

        service.scope = Some(Scope {
            grid: "agni".into(),
            agent: None,
            region: Some("old".into()),
            parcel: None,
            parcel_uuid: None,
            group: None,
        });
        service.profile = Some(profile.clone());
        service.etag = Some("old-scope".into());
        let generation = service.scope_generation;
        service.pending = true;
        service
            .tx
            .send((
                generation,
                Ok(FetchOutcome::Updated {
                    profile: Box::new(profile),
                    etag: Some("stale-scope".into()),
                }),
            ))
            .unwrap();
        service.tick(rt.handle(), None);
        assert!(service.profile.is_none() && service.etag.is_none());
    }

    #[test]
    fn shared_water_is_independent_and_only_requested_when_enabled() {
        let mut service = Service::new().unwrap();
        assert!(!service.enabled() && !service.water_enabled() && !service.active());
        let scope = Scope {
            grid: "agni".into(),
            agent: None,
            region: None,
            parcel: None,
            parcel_uuid: None,
            group: None,
        };
        assert!(!request_url(&scope, &service.base, false).query_pairs().any(|(k, _)| k == "water"));
        service.set_water_enabled(true);
        assert!(!service.enabled() && service.active());
        assert!(
            request_url(&scope, &service.base, true)
                .query_pairs()
                .any(|(k, v)| k == "water" && v == "1")
        );
        service.set_enabled(true);
        service.set_water_enabled(false);
        assert!(service.enabled() && service.active() && !service.water_enabled());
    }
}
