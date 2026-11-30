//! Flickr and generic HTTP snapshot uploads, restored from the Tasia viewer
//! integration (`snapshot/social_upload.rs`) and the Legacy Viewer's
//! `exoflickr.cpp` consent flow.
//!
//! The Flickr application secret never reaches the viewer: both OAuth 1
//! exchanges and the final photo POST go through the Tasia PHP proxy, using
//! the user's one-time verifier and the per-avatar token pair kept by the
//! caller. The generic endpoint is the user's own destination, so plain HTTP
//! is allowed there and its credential is supplied per request.

use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const DEFAULT_FLICKR_OAUTH_URL: &str = "https://api.tasiaviewer.work/viewer/flickr/oauth.php";
pub const DEFAULT_FLICKR_UPLOAD_URL: &str = "https://api.tasiaviewer.work/viewer/flickr/upload.php";

const MAX_IMAGE: usize = 20 * 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

/// Public, client-safe values needed by the Flickr OAuth proxy. No shared
/// viewer token exists: the proxy checks the public application key and the
/// user's OAuth pair, while the application secret stays server-side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlickrConfig {
    pub api_key: String,
    pub oauth_url: String,
    pub upload_url: String,
}

impl FlickrConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            oauth_url: DEFAULT_FLICKR_OAUTH_URL.to_owned(),
            upload_url: DEFAULT_FLICKR_UPLOAD_URL.to_owned(),
        }
    }

    /// The key comes from `apikeys.php`. No launch setting is needed and no
    /// token is kept in the viewer; the proxy URLs are fixed trusted HTTPS.
    pub fn from_config() -> Self {
        Self::new(crate::tasia_public_config::flickr_api_key().unwrap_or_default())
    }

    pub fn is_configured(&self) -> bool {
        !self.api_key.trim().is_empty()
    }
}

/// The temporary request-token pair. Its secret stays in memory until the
/// browser verifier arrives; only the finalized user pair is persisted.
#[derive(Clone, PartialEq, Eq)]
pub struct FlickrRequest {
    pub token: String,
    pub secret: String,
    pub authorize_url: String,
}

impl std::fmt::Debug for FlickrRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlickrRequest")
            .field("token", &"<redacted>")
            .field("secret", &"<redacted>")
            .field("authorize_url", &self.authorize_url)
            .finish()
    }
}

/// The finalized per-avatar Flickr credentials, safe to store in the OS vault.
#[derive(Clone, PartialEq, Eq)]
pub struct FlickrAuth {
    pub token: String,
    pub secret: String,
}

impl std::fmt::Debug for FlickrAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlickrAuth")
            .field("token", &"<redacted>")
            .field("secret", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    pub title: String,
    pub description: String,
    /// `public` or `unlisted`.
    pub visibility: String,
    /// `general`, `moderate` or `restricted`.
    pub maturity: String,
    /// Optional tag, usually the in-world region.
    pub location: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotConfigured,
    ImageTooLarge,
    Network,
    Http(u16),
    InvalidResponse,
    InvalidPostUrl,
    Authorization,
    /// A proxy or destination address is not a usable http(s) URL.
    InvalidEndpoint,
    /// The destination's authentication setting is incomplete or invalid.
    InvalidAuth,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConfigured => f.write_str("Flickr credentials are missing"),
            Self::ImageTooLarge => f.write_str("photo exceeds the upload size limit"),
            Self::Network => f.write_str("provider could not be reached"),
            Self::Http(status) => write!(f, "provider returned HTTP {status}"),
            Self::InvalidResponse => f.write_str("provider returned an unreadable response"),
            Self::InvalidPostUrl => f.write_str("provider returned an unsafe post link"),
            Self::Authorization => f.write_str("Flickr authorization failed"),
            Self::InvalidEndpoint => f.write_str("the upload address is not a valid http(s) address"),
            Self::InvalidAuth => f.write_str("the upload address's authentication is incomplete or invalid"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Deserialize)]
struct RequestTokenResponse {
    oauth_token: String,
    oauth_token_secret: String,
    authorize_url: String,
}

#[derive(Deserialize)]
struct AccessTokenResponse {
    oauth_token: String,
    oauth_token_secret: String,
}

#[derive(Debug, Deserialize)]
struct UploadResponse {
    url: String,
}

/// Ask the backend to sign Flickr's request-token exchange. Only the temporary
/// pair and the browser URL come back; the app secret stays server-side.
pub async fn flickr_begin_auth(config: &FlickrConfig) -> Result<FlickrRequest, Error> {
    let api_key = config.api_key.trim();
    if api_key.is_empty() {
        return Err(Error::NotConfigured);
    }
    let endpoint = proxy_target(&config.oauth_url)?;
    let response = proxy_client()?
        .post(endpoint)
        .header("X-Flickr-API-Key", api_key)
        .multipart(reqwest::multipart::Form::new().text("action", "request"))
        .send()
        .await
        .map_err(|_| Error::Network)?;
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    parse_flickr_request(&bounded_body(response).await?)
}

fn parse_flickr_request(bytes: &[u8]) -> Result<FlickrRequest, Error> {
    let reply: RequestTokenResponse = serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    let url = Url::parse(&reply.authorize_url).map_err(|_| Error::InvalidResponse)?;
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    let token_matches = pairs
        .iter()
        .any(|(name, value)| name == "oauth_token" && value == &reply.oauth_token);
    let write_permission = pairs.iter().any(|(name, value)| name == "perms" && value == "write");
    if !token_value_ok(&reply.oauth_token)
        || !token_value_ok(&reply.oauth_token_secret)
        || url.scheme() != "https"
        || url.host_str() != Some("www.flickr.com")
        || url.path() != "/services/oauth/authorize"
        || !token_matches
        || !write_permission
    {
        return Err(Error::InvalidResponse);
    }
    Ok(FlickrRequest {
        token: reply.oauth_token,
        secret: reply.oauth_token_secret,
        authorize_url: url.into(),
    })
}

/// Exchange the one-time browser verifier. The returned user token pair is the
/// only credential the caller should persist.
pub async fn flickr_complete_auth(config: &FlickrConfig, request: &FlickrRequest, verifier: &str) -> Result<FlickrAuth, Error> {
    if !config.is_configured()
        || !token_value_ok(&request.token)
        || !token_value_ok(&request.secret)
        || verifier.trim().is_empty()
        || verifier.trim().len() > 256
        || verifier.trim().chars().any(char::is_control)
    {
        return Err(Error::Authorization);
    }
    let endpoint = proxy_target(&config.oauth_url)?;
    let response = proxy_client()?
        .post(endpoint)
        .header("X-Flickr-API-Key", config.api_key.trim())
        .multipart(
            reqwest::multipart::Form::new()
                .text("action", "access")
                .text("oauth_token", request.token.clone())
                .text("oauth_token_secret", request.secret.clone())
                .text("oauth_verifier", verifier.trim().to_owned()),
        )
        .send()
        .await
        .map_err(|_| Error::Network)?;
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    parse_flickr_access(&bounded_body(response).await?)
}

fn parse_flickr_access(bytes: &[u8]) -> Result<FlickrAuth, Error> {
    let reply: AccessTokenResponse = serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    if !token_value_ok(&reply.oauth_token) || !token_value_ok(&reply.oauth_token_secret) {
        return Err(Error::InvalidResponse);
    }
    Ok(FlickrAuth {
        token: reply.oauth_token,
        secret: reply.oauth_token_secret,
    })
}

/// Upload a JPEG through the backend proxy and return the validated post URL.
pub async fn flickr_upload(config: &FlickrConfig, jpeg: Vec<u8>, metadata: &Metadata, auth: &FlickrAuth) -> Result<String, Error> {
    validate_image_size(jpeg.len(), MAX_IMAGE)?;
    if !config.is_configured() || !token_value_ok(&auth.token) || !token_value_ok(&auth.secret) {
        return Err(Error::NotConfigured);
    }
    let endpoint = proxy_target(&config.upload_url)?;
    let mut form = reqwest::multipart::Form::new()
        .text("oauth_token", auth.token.clone())
        .text("oauth_token_secret", auth.secret.clone())
        .text("title", metadata.title.clone())
        .text("description", metadata.description.clone())
        .text("is_public", if metadata.visibility == "unlisted" { "0" } else { "1" })
        .text(
            "safety_level",
            match metadata.maturity.as_str() {
                "restricted" => "3",
                "moderate" => "2",
                _ => "1",
            },
        );
    if !metadata.location.trim().is_empty() {
        form = form.text("tags", metadata.location.trim().to_owned());
    }
    let image = reqwest::multipart::Part::bytes(jpeg)
        .file_name("snapshot.jpg")
        .mime_str("image/jpeg")
        .map_err(|_| Error::InvalidResponse)?;
    let response = proxy_client()?
        .post(endpoint)
        .header("X-Flickr-API-Key", config.api_key.trim())
        .multipart(form.part("photo", image))
        .send()
        .await
        .map_err(|_| Error::Network)?;
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    let reply: UploadResponse = serde_json::from_slice(&bounded_body(response).await?).map_err(|_| Error::InvalidResponse)?;
    validate_post_url(&reply.url, "flickr.com")
}

/// Credential the user's own endpoint expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointAuthMode {
    None,
    Bearer,
    Basic,
    Header,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EndpointAuth<'a> {
    pub mode: EndpointAuthMode,
    /// Header name for `Header`, user name for `Basic`, ignored otherwise.
    pub header: &'a str,
    pub user: &'a str,
    pub secret: &'a str,
}

impl std::fmt::Debug for EndpointAuth<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointAuth")
            .field("mode", &self.mode)
            .field("header", &self.header)
            .field("user", &self.user)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// The user's own upload destination. It is filled from the `AURORA_TASIA_UPLOAD_*`
/// overrides, then from the saved form; the credential comes from the user's
/// credential store and is never written to settings.
#[derive(Clone, PartialEq, Eq)]
pub struct EndpointConfig {
    pub url: String,
    pub field: String,
    pub auth_mode: EndpointAuthMode,
    pub header: String,
    pub user: String,
    pub secret: String,
}

impl EndpointConfig {
    pub fn from_env() -> Self {
        let auth_mode = match std::env::var("AURORA_TASIA_UPLOAD_AUTH").ok().as_deref() {
            Some("bearer") => EndpointAuthMode::Bearer,
            Some("basic") => EndpointAuthMode::Basic,
            Some("header") => EndpointAuthMode::Header,
            _ => EndpointAuthMode::None,
        };
        Self {
            url: std::env::var("AURORA_TASIA_UPLOAD_ENDPOINT").unwrap_or_default(),
            field: std::env::var("AURORA_TASIA_UPLOAD_FIELD").unwrap_or_default(),
            auth_mode,
            header: std::env::var("AURORA_TASIA_UPLOAD_HEADER").unwrap_or_default(),
            user: std::env::var("AURORA_TASIA_UPLOAD_USER").unwrap_or_default(),
            secret: std::env::var("AURORA_TASIA_UPLOAD_SECRET").unwrap_or_default(),
        }
    }

    pub fn is_configured(&self) -> bool {
        if endpoint_target(&self.url).is_err() {
            return false;
        }
        self.auth().is_ok()
    }

    pub fn auth(&self) -> Result<EndpointAuth<'_>, Error> {
        let auth = EndpointAuth {
            mode: self.auth_mode,
            header: &self.header,
            user: &self.user,
            secret: &self.secret,
        };
        validate_endpoint_auth(auth)?;
        Ok(auth)
    }
}

impl std::fmt::Debug for EndpointConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointConfig")
            .field("url", &self.url)
            .field("field", &self.field)
            .field("auth_mode", &self.auth_mode)
            .field("header", &self.header)
            .field("user", &self.user)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// The non-secret part of the user's endpoint, saved in settings. The secret
/// stays in the session (or in an `AURORA_TASIA_UPLOAD_*` override) and is
/// never written to settings.json.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointPrefs {
    pub url: String,
    pub field: String,
    pub auth_mode: usize,
    pub header: String,
    pub user: String,
}

impl Default for EndpointPrefs {
    fn default() -> Self {
        let config = EndpointConfig::from_env();
        Self {
            url: config.url,
            field: config.field,
            auth_mode: match config.auth_mode {
                EndpointAuthMode::None => 0,
                EndpointAuthMode::Bearer => 1,
                EndpointAuthMode::Basic => 2,
                EndpointAuthMode::Header => 3,
            },
            header: config.header,
            user: config.user,
        }
    }
}

/// Validate a URL returned by the user's endpoint before opening it.
pub fn validated_upload_url(value: &str) -> Result<String, Error> {
    endpoint_target(value)
}

/// POST the photo to a user-configured HTTP endpoint. The image goes in
/// `field` as `multipart/form-data`; the response may name the published post
/// in its body, and a body without a link is still a successful upload.
pub async fn endpoint_upload(
    image: Vec<u8>,
    format: crate::snapshot::FileFormat,
    url: &str,
    field: &str,
    metadata: &Metadata,
    auth: EndpointAuth<'_>,
) -> Result<String, Error> {
    validate_image_size(image.len(), MAX_IMAGE)?;
    let target = endpoint_target(url)?;
    let field = field.trim();
    let field = if field.is_empty() { "file" } else { field };
    if field.len() > 64 || field.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(Error::InvalidEndpoint);
    }
    let (filename, mime) = match format {
        crate::snapshot::FileFormat::Jpeg => ("snapshot.jpg", "image/jpeg"),
        crate::snapshot::FileFormat::Png => ("snapshot.png", "image/png"),
        crate::snapshot::FileFormat::Bmp => ("snapshot.bmp", "image/bmp"),
    };
    let part = reqwest::multipart::Part::bytes(image)
        .file_name(filename)
        .mime_str(mime)
        .map_err(|_| Error::InvalidResponse)?;
    let mut form = reqwest::multipart::Form::new().part(field.to_owned(), part);
    if !metadata.title.trim().is_empty() {
        form = form.text("title", metadata.title.clone());
    }
    if !metadata.description.trim().is_empty() {
        form = form.text("description", metadata.description.clone());
    }
    let request = apply_endpoint_auth(proxy_client()?.post(target).multipart(form), auth)?;
    let response = request.send().await.map_err(|_| Error::Network)?;
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    Ok(first_http_url(&bounded_body(response).await?).unwrap_or_default())
}

fn validate_endpoint_auth(auth: EndpointAuth<'_>) -> Result<(), Error> {
    if auth.mode != EndpointAuthMode::None && auth.secret.trim().is_empty() {
        return Err(Error::InvalidAuth);
    }
    if auth.mode == EndpointAuthMode::Header && reqwest::header::HeaderName::from_bytes(auth.header.trim().as_bytes()).is_err() {
        return Err(Error::InvalidAuth);
    }
    Ok(())
}

fn apply_endpoint_auth(request: reqwest::RequestBuilder, auth: EndpointAuth<'_>) -> Result<reqwest::RequestBuilder, Error> {
    validate_endpoint_auth(auth)?;
    let secret = auth.secret.trim();
    Ok(match auth.mode {
        EndpointAuthMode::None => request,
        EndpointAuthMode::Bearer => request.bearer_auth(secret),
        EndpointAuthMode::Basic => request.basic_auth(auth.user.trim(), Some(secret)),
        EndpointAuthMode::Header => {
            let name = reqwest::header::HeaderName::from_bytes(auth.header.trim().as_bytes()).map_err(|_| Error::InvalidAuth)?;
            request.header(name, secret)
        }
    })
}

/// Backend addresses are https, except a local deployment used for tests.
fn proxy_target(value: &str) -> Result<String, Error> {
    let url = Url::parse(value.trim()).map_err(|_| Error::InvalidEndpoint)?;
    let host = url.host_str().unwrap_or_default();
    let local = matches!(host, "localhost" | "127.0.0.1" | "::1");
    if !matches!(url.scheme(), "https" | "http")
        || (!local && url.scheme() != "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::InvalidEndpoint);
    }
    Ok(url.to_string())
}

/// The user's own endpoint may be http or https, but carries no credentials.
fn endpoint_target(value: &str) -> Result<String, Error> {
    let url = Url::parse(value.trim()).map_err(|_| Error::InvalidEndpoint)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err(Error::InvalidEndpoint);
    }
    Ok(url.to_string())
}

fn proxy_client() -> Result<reqwest::Client, Error> {
    aurora_proxy::http_client(|builder| builder.redirect(reqwest::redirect::Policy::none()).timeout(TIMEOUT)).map_err(|_| Error::Network)
}

async fn bounded_body(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE {
            return Err(Error::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn token_value_ok(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control) && !value.trim().is_empty()
}

fn validate_image_size(size: usize, limit: usize) -> Result<(), Error> {
    if size == 0 || size > limit {
        Err(Error::ImageTooLarge)
    } else {
        Ok(())
    }
}

/// A returned link is shown only when it is https on the provider's domain.
fn validate_post_url(value: &str, domain: &str) -> Result<String, Error> {
    let url = Url::parse(value).map_err(|_| Error::InvalidPostUrl)?;
    let Some(host) = url.host_str() else {
        return Err(Error::InvalidPostUrl);
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || !(host == domain || host.ends_with(&format!(".{domain}")))
    {
        return Err(Error::InvalidPostUrl);
    }
    Ok(url.to_string())
}

/// First http(s) URL in a bounded endpoint response, if it names one.
fn first_http_url(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let start = text.find("https://").or_else(|| text.find("http://"))?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | '}' | ']' | ',' | ';'))
        .unwrap_or(rest.len());
    let candidate = rest[..end].trim_end_matches(['.', ')', '}', ']', ',', ';']);
    let url = Url::parse(candidate).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flickr_config_needs_only_the_public_application_key() {
        let configured = FlickrConfig::new("public-flickr-key");
        assert!(configured.is_configured());
        assert!(!FlickrConfig::new("  ").is_configured());
    }

    #[test]
    fn flickr_request_tokens_are_validated_against_the_consent_url() {
        let good = br#"{"oauth_token":"req-token","oauth_token_secret":"req-secret","authorize_url":"https://www.flickr.com/services/oauth/authorize?perms=write&oauth_token=req-token"}"#;
        let request = parse_flickr_request(good).expect("valid request token response");
        assert_eq!(request.token, "req-token");
        assert_eq!(request.secret, "req-secret");

        let wrong_token = br#"{"oauth_token":"req-token","oauth_token_secret":"s","authorize_url":"https://www.flickr.com/services/oauth/authorize?oauth_token=other"}"#;
        assert_eq!(parse_flickr_request(wrong_token), Err(Error::InvalidResponse));
        let wrong_host = br#"{"oauth_token":"t","oauth_token_secret":"s","authorize_url":"https://flickr.com.evil.test/services/oauth/authorize?oauth_token=t"}"#;
        assert_eq!(parse_flickr_request(wrong_host), Err(Error::InvalidResponse));
        let read_only = br#"{"oauth_token":"t","oauth_token_secret":"s","authorize_url":"https://www.flickr.com/services/oauth/authorize?oauth_token=t&perms=read"}"#;
        assert_eq!(parse_flickr_request(read_only), Err(Error::InvalidResponse));
    }

    #[test]
    fn flickr_access_tokens_are_bounded() {
        let good = br#"{"oauth_token":"user-token","oauth_token_secret":"user-secret"}"#;
        assert_eq!(
            parse_flickr_access(good),
            Ok(FlickrAuth {
                token: "user-token".into(),
                secret: "user-secret".into(),
            })
        );
        assert_eq!(
            parse_flickr_access(br#"{"oauth_token":"","oauth_token_secret":"s"}"#),
            Err(Error::InvalidResponse)
        );
    }

    #[test]
    fn proxy_and_endpoint_addresses_are_validated() {
        assert_eq!(
            proxy_target("https://api.tasiaviewer.work/viewer/flickr/oauth.php"),
            Ok("https://api.tasiaviewer.work/viewer/flickr/oauth.php".into())
        );
        assert!(proxy_target("http://127.0.0.1:8080/viewer/flickr/upload.php").is_ok());
        assert_eq!(proxy_target("http://api.example.test/hook"), Err(Error::InvalidEndpoint));
        assert_eq!(proxy_target("ftp://api.example.test/hook"), Err(Error::InvalidEndpoint));
        assert_eq!(proxy_target("https://user:pw@example.test/hook"), Err(Error::InvalidEndpoint));

        assert_eq!(
            endpoint_target("http://127.0.0.1:8080/shot"),
            Ok("http://127.0.0.1:8080/shot".into())
        );
        assert_eq!(endpoint_target(""), Err(Error::InvalidEndpoint));
        assert_eq!(endpoint_target("not a url"), Err(Error::InvalidEndpoint));
    }

    #[test]
    fn endpoint_authentication_requires_a_secret_and_a_valid_header() {
        let request = || reqwest::Client::new().post("https://uploads.example.test/hook");
        let auth = |mode, header: &'static str, user: &'static str, secret: &'static str| EndpointAuth {
            mode,
            header,
            user,
            secret,
        };
        assert!(apply_endpoint_auth(request(), auth(EndpointAuthMode::None, "", "", "")).is_ok());
        assert_eq!(
            apply_endpoint_auth(request(), auth(EndpointAuthMode::Bearer, "", "", "  ")).unwrap_err(),
            Error::InvalidAuth
        );
        assert_eq!(
            apply_endpoint_auth(request(), auth(EndpointAuthMode::Basic, "", "user", "")).unwrap_err(),
            Error::InvalidAuth
        );
        assert_eq!(
            apply_endpoint_auth(request(), auth(EndpointAuthMode::Header, "bad header", "", "secret")).unwrap_err(),
            Error::InvalidAuth
        );
        assert!(apply_endpoint_auth(request(), auth(EndpointAuthMode::Bearer, "", "", "token")).is_ok());
        assert!(apply_endpoint_auth(request(), auth(EndpointAuthMode::Basic, "", "user", "pass")).is_ok());
        assert!(apply_endpoint_auth(request(), auth(EndpointAuthMode::Header, "X-Auth-Token", "", "secret")).is_ok());
    }

    #[test]
    fn endpoint_config_checks_auth_and_redacts_its_secret() {
        let config = EndpointConfig {
            url: "https://uploads.example.test/hook".into(),
            field: "photo".into(),
            auth_mode: EndpointAuthMode::Header,
            header: "X-Auth-Token".into(),
            user: String::new(),
            secret: "top-secret".into(),
        };
        assert!(config.is_configured());
        assert_eq!(config.auth().unwrap().secret, "top-secret");
        let debug = format!("{config:?}");
        assert!(!debug.contains("top-secret"));
        assert!(debug.contains("<redacted>"));

        let invalid = EndpointConfig {
            header: "bad header".into(),
            ..config
        };
        assert!(!invalid.is_configured());
    }

    #[test]
    fn endpoint_prefs_never_carry_a_secret() {
        let prefs = EndpointPrefs {
            url: "https://uploads.example.test/hook".into(),
            field: "photo".into(),
            auth_mode: 1,
            header: "X-Auth-Token".into(),
            user: "user".into(),
        };
        let saved = serde_json::to_value(&prefs).unwrap();
        assert!(saved.get("secret").is_none());
        assert_eq!(saved["url"], "https://uploads.example.test/hook");
        assert_eq!(saved["user"], "user");
    }

    #[test]
    fn provider_post_links_and_endpoint_responses_are_checked() {
        assert!(validate_post_url("https://www.flickr.com/photo.gne?id=42", "flickr.com").is_ok());
        assert_eq!(
            validate_post_url("https://flickr.com.evil.test/post", "flickr.com"),
            Err(Error::InvalidPostUrl)
        );
        assert_eq!(
            first_http_url(br#"{"url":"https://uploads.example.test/p/42"}"#),
            Some("https://uploads.example.test/p/42".into())
        );
        assert_eq!(
            first_http_url(b"posted at https://uploads.example.test/p/7, thanks"),
            Some("https://uploads.example.test/p/7".into())
        );
        assert_eq!(first_http_url(b"ok, no link here"), None);
    }

    #[test]
    fn image_size_is_bounded() {
        assert_eq!(validate_image_size(MAX_IMAGE, MAX_IMAGE), Ok(()));
        assert_eq!(validate_image_size(MAX_IMAGE + 1, MAX_IMAGE), Err(Error::ImageTooLarge));
        assert_eq!(validate_image_size(0, MAX_IMAGE), Err(Error::ImageTooLarge));
    }
}
