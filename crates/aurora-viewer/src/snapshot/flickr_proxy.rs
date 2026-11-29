use serde::Deserialize;
use std::time::Duration;
use uuid::Uuid;

pub const BASE: &str = "https://api.tasiaviewer.work/viewer/flickr";
pub const TOKEN_ENV: &str = "TASIA_FLICKR_PUBLIC_TOKEN";
const MAX_TOKEN_CHARS: usize = 512;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const MAX_REQUEST_ID_CHARS: usize = 128;
const MAX_NAME_CHARS: usize = 128;
const MAX_PLAN_CHARS: usize = 64;
const MAX_TITLE_CHARS: usize = 512;
const MAX_DESCRIPTION_CHARS: usize = 4096;
const MAX_VISIBILITY_CHARS: usize = 32;
const MAX_SAFETY_CHARS: usize = 32;
const MAX_LOCATION_CHARS: usize = 512;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlickrAccount {
    pub username: String,
    pub plan: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotConfigured,
    MissingToken,
    Network,
    Http(u16),
    InvalidResponse,
    InvalidPostUrl,
    InvalidPhotoUrl,
    ImageTooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConfigured => f.write_str("Flickr upload is not configured"),
            Self::MissingToken => f.write_str("Flickr upload token is missing"),
            Self::Network => f.write_str("Flickr proxy could not be reached"),
            Self::Http(status) => write!(f, "Flickr proxy returned HTTP {status}"),
            Self::InvalidResponse => f.write_str("Flickr proxy returned an unreadable response"),

            Self::InvalidPostUrl | Self::InvalidPhotoUrl => f.write_str("Flickr proxy returned an unsafe URL"),
            Self::ImageTooLarge => f.write_str("photo exceeds the upload limit"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Deserialize)]
struct ConnectResponse {
    #[serde(rename = "requestId", alias = "request_id")]
    request_id: String,
    #[serde(rename = "authorizationUrl", alias = "authorization_url")]
    authorization_url: String,
}

#[derive(Debug, Deserialize)]
struct AccountResponse {
    #[serde(default)]
    connected: bool,
    #[serde(default)]
    username: String,
    #[serde(default)]
    plan: String,
}

#[derive(Debug, Deserialize)]
struct UploadResponse {
    url: String,
}

fn parse_public_token(token: &str) -> Option<String> {
    if token.chars().any(char::is_control) {
        return None;
    }
    let token = token.trim();
    if token.is_empty() || token.len() > MAX_TOKEN_CHARS {
        return None;
    }
    Some(token.to_owned())
}

/// The environment value remains a developer override. Normal users get the
/// public identifier automatically from the authenticated `apikeys.php` document.
pub fn public_token() -> Option<String> {
    std::env::var(TOKEN_ENV)
        .ok()
        .and_then(|token| parse_public_token(&token))
        .or_else(crate::tasia_public_config::flickr_proxy_token)
}

pub fn validated_photo_url(value: &str) -> Result<String, Error> {
    validate_flickr_post_url(value).map_err(|_| Error::InvalidPhotoUrl)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadResult {
    pub photo_url: String,
    pub account: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectOutcome {
    Connected { account: String },
    Authorization { request_id: String, url: String },
}

fn endpoint(path: &str) -> Result<reqwest::Url, Error> {
    if !matches!(path, "connect" | "status" | "account" | "disconnect" | "upload") {
        return Err(Error::NotConfigured);
    }
    let base = crate::tasia_public_config::flickr_proxy_base();
    let url = reqwest::Url::parse(&format!("{base}/{path}")).map_err(|_| Error::NotConfigured)?;
    ensure_trusted_base(&url, &base)?;
    Ok(url)
}

fn ensure_trusted_base(url: &reqwest::Url, base: &str) -> Result<(), Error> {
    let trusted = reqwest::Url::parse(base).map_err(|_| Error::NotConfigured)?;
    let ok = url.scheme() == "https"
        && url.host_str() == trusted.host_str()
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path().starts_with(trusted.path());
    if ok { Ok(()) } else { Err(Error::NotConfigured) }
}

fn header_value(name: &'static str, value: &str) -> Result<reqwest::header::HeaderValue, Error> {
    reqwest::header::HeaderValue::from_str(value).map_err(|_| {
        let _ = name;
        Error::NotConfigured
    })
}

fn build_headers(token: &str, avatar: Uuid) -> Result<reqwest::header::HeaderMap, Error> {
    if avatar.is_nil() {
        return Err(Error::NotConfigured);
    }
    let token = token.trim();
    if token.is_empty() || token.len() > MAX_TOKEN_CHARS || token.chars().any(char::is_control) {
        return Err(Error::NotConfigured);
    }
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::HeaderName::from_static("x-tasia-avatar"),
        header_value("X-Tasia-Avatar", &avatar.to_string())?,
    );
    headers.insert(
        reqwest::header::HeaderName::from_static("x-tasia-viewer-token"),
        header_value("X-Tasia-Viewer-Token", token)?,
    );
    headers.insert(
        reqwest::header::USER_AGENT,
        header_value("User-Agent", aurora_version::user_agent())?,
    );
    Ok(headers)
}

fn build_client(token: &str, avatar: Uuid) -> Result<reqwest::Client, Error> {
    let headers = build_headers(token, avatar)?;
    aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .default_headers(headers)
    })
    .map_err(|_| Error::Network)
}

fn content_length_too_large(content_length: Option<u64>) -> bool {
    content_length.is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
}

fn push_bounded_chunk(bytes: &mut Vec<u8>, chunk: &[u8]) -> Result<(), Error> {
    if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
        return Err(Error::InvalidResponse);
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}

async fn bounded_body(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    if content_length_too_large(response.content_length()) {
        return Err(Error::InvalidResponse);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        push_bounded_chunk(&mut bytes, &chunk)?;
    }
    Ok(bytes)
}

fn bounded_clean(value: &str, max: usize) -> Option<String> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max {
        return None;
    }
    Some(value.to_owned())
}

fn validate_flickr_authorization_url(value: &str) -> Result<String, Error> {
    let url = reqwest::Url::parse(value.trim()).map_err(|_| Error::InvalidPostUrl)?;
    let host = url.host_str().ok_or(Error::InvalidPostUrl)?;
    if url.scheme() != "https"
        || !(host == "flickr.com" || host.ends_with(".flickr.com"))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::InvalidPostUrl);
    }
    Ok(url.to_string())
}

fn validate_flickr_post_url(value: &str) -> Result<String, Error> {
    let url = reqwest::Url::parse(value.trim()).map_err(|_| Error::InvalidPostUrl)?;
    let host = url.host_str().ok_or(Error::InvalidPostUrl)?;
    if url.scheme() != "https"
        || !(host == "flickr.com" || host.ends_with(".flickr.com"))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::InvalidPostUrl);
    }
    Ok(url.to_string())
}

fn parse_connect_response(bytes: &[u8]) -> Result<(String, String), Error> {
    let response: ConnectResponse = serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    let request_id = bounded_clean(&response.request_id, MAX_REQUEST_ID_CHARS).ok_or(Error::InvalidResponse)?;
    let authorization_url = validate_flickr_authorization_url(&response.authorization_url)?;
    Ok((request_id, authorization_url))
}

fn parse_account_response(bytes: &[u8]) -> Result<Option<FlickrAccount>, Error> {
    let response: AccountResponse = serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    if !response.connected {
        return Ok(None);
    }
    let username = bounded_clean(&response.username, MAX_NAME_CHARS).ok_or(Error::InvalidResponse)?;
    let plan = bounded_clean(&response.plan, MAX_PLAN_CHARS).ok_or(Error::InvalidResponse)?;
    Ok(Some(FlickrAccount { username, plan }))
}

fn parse_upload_response(bytes: &[u8]) -> Result<String, Error> {
    let response: UploadResponse = serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    validate_flickr_post_url(&response.url)
}

fn avatar_json_body(avatar: Uuid) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(&serde_json::json!({ "avatar_id": avatar.to_string() })).map_err(|_| Error::InvalidResponse)
}

pub async fn connect_url(base: &str, token: &str, avatar: Uuid) -> Result<(String, String), Error> {
    ensure_base(base)?;
    let response = build_client(token, avatar)?
        .post(endpoint("connect")?)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(avatar_json_body(avatar)?)
        .send()
        .await
        .map_err(|_| Error::Network)?;
    let status = response.status();
    let bytes = bounded_body(response).await?;
    if !status.is_success() {
        return Err(Error::Http(status.as_u16()));
    }
    parse_connect_response(&bytes)
}

pub async fn account_at_base(base: &str, token: &str, avatar: Uuid) -> Result<Option<FlickrAccount>, Error> {
    ensure_base(base)?;
    account_at(endpoint("account")?, token, avatar).await
}

async fn account_at(url: reqwest::Url, token: &str, avatar: Uuid) -> Result<Option<FlickrAccount>, Error> {
    let response = build_client(token, avatar)?.get(url).send().await.map_err(|_| Error::Network)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let status = response.status();
    let bytes = bounded_body(response).await?;
    if !status.is_success() {
        return Err(Error::Http(status.as_u16()));
    }
    parse_account_response(&bytes)
}

pub async fn disconnect_base(base: &str, token: &str, avatar: Uuid) -> Result<(), Error> {
    ensure_base(base)?;
    let response = build_client(token, avatar)?
        .post(endpoint("disconnect")?)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(avatar_json_body(avatar)?)
        .send()
        .await
        .map_err(|_| Error::Network)?;
    if response.status().is_success() || response.status() == reqwest::StatusCode::NOT_FOUND {
        Ok(())
    } else {
        Err(Error::Http(response.status().as_u16()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadMetadata {
    pub title: String,
    pub description: String,
    pub visibility: String,
    pub safety_level: String,
    pub location: Option<String>,
}

pub async fn upload_with_base(base: &str, token: &str, avatar: Uuid, jpeg: Vec<u8>, metadata: UploadMetadata) -> Result<String, Error> {
    ensure_base(base)?;
    if jpeg.is_empty() || jpeg.len() > MAX_IMAGE_BYTES {
        return Err(Error::ImageTooLarge);
    }
    let (content_type, body) = build_upload_multipart(&jpeg, &metadata)?;
    let response = build_client(token, avatar)?
        .post(endpoint("upload")?)
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .body(body)
        .send()
        .await
        .map_err(|_| Error::Network)?;
    let status = response.status();
    let bytes = bounded_body(response).await?;
    if !status.is_success() {
        return Err(Error::Http(status.as_u16()));
    }
    parse_upload_response(&bytes)
}

/// App-facing wrapper: fixed trusted base, no metadata from UI yet.
pub async fn upload(http: &reqwest::Client, avatar: &str, token: &str, jpeg: Vec<u8>) -> Result<UploadResult, Error> {
    let _ = http;
    let avatar = Uuid::parse_str(avatar.trim()).map_err(|_| Error::NotConfigured)?;
    let token = parse_public_token(token).ok_or(Error::MissingToken)?;
    let base = crate::tasia_public_config::flickr_proxy_base();
    let url = upload_with_base(
        &base,
        &token,
        avatar,
        jpeg,
        UploadMetadata {
            title: String::new(),
            description: String::new(),
            visibility: "public".to_owned(),
            safety_level: "safe".to_owned(),
            location: None,
        },
    )
    .await?;
    let account = account_at_base(&base, &token, avatar).await.ok().flatten().map(|a| a.username);
    Ok(UploadResult { photo_url: url, account })
}

pub async fn connect(http: &reqwest::Client, avatar: &str, token: &str) -> Result<ConnectOutcome, Error> {
    let _ = http;
    let avatar = Uuid::parse_str(avatar.trim()).map_err(|_| Error::NotConfigured)?;
    let token = parse_public_token(token).ok_or(Error::MissingToken)?;
    let base = crate::tasia_public_config::flickr_proxy_base();
    if let Some(account) = account_at_base(&base, &token, avatar).await? {
        return Ok(ConnectOutcome::Connected { account: account.username });
    }
    let (request_id, url) = connect_url(&base, &token, avatar).await?;
    let url = validated_photo_url(&url)?;
    Ok(ConnectOutcome::Authorization { request_id, url })
}

pub async fn status(http: &reqwest::Client, avatar: &str, token: &str) -> Result<Option<String>, Error> {
    let _ = http;
    let avatar = Uuid::parse_str(avatar.trim()).map_err(|_| Error::NotConfigured)?;
    let token = parse_public_token(token).ok_or(Error::MissingToken)?;
    let base = crate::tasia_public_config::flickr_proxy_base();
    Ok(account_at_base(&base, &token, avatar).await?.map(|a| a.username))
}

pub async fn disconnect(http: &reqwest::Client, avatar: &str, token: &str) -> Result<(), Error> {
    let _ = http;
    let avatar = Uuid::parse_str(avatar.trim()).map_err(|_| Error::NotConfigured)?;
    let token = parse_public_token(token).ok_or(Error::MissingToken)?;
    let base = crate::tasia_public_config::flickr_proxy_base();
    disconnect_base(&base, &token, avatar).await
}

fn ensure_base(base: &str) -> Result<(), Error> {
    let base = base.trim().trim_end_matches('/');
    let configured = crate::tasia_public_config::flickr_proxy_base();
    if base == configured.trim_end_matches('/') {
        Ok(())
    } else {
        Err(Error::NotConfigured)
    }
}

fn clean_metadata_field(value: &str, max: usize) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn build_upload_multipart(jpeg: &[u8], metadata: &UploadMetadata) -> Result<(String, Vec<u8>), Error> {
    if jpeg.is_empty() || jpeg.len() > MAX_IMAGE_BYTES {
        return Err(Error::ImageTooLarge);
    }
    let title = clean_metadata_field(&metadata.title, MAX_TITLE_CHARS);
    let description = clean_metadata_field(&metadata.description, MAX_DESCRIPTION_CHARS);
    let visibility = clean_metadata_field(&metadata.visibility, MAX_VISIBILITY_CHARS);
    let safety_level = clean_metadata_field(&metadata.safety_level, MAX_SAFETY_CHARS);
    let location = metadata
        .location
        .as_deref()
        .map(|v| clean_metadata_field(v, MAX_LOCATION_CHARS))
        .filter(|v| !v.is_empty());

    let boundary = format!("------------------------aurora-flickr-{}", Uuid::new_v4().simple());
    let mut body = Vec::new();
    push_text_part(&mut body, &boundary, "title", &title);
    push_text_part(&mut body, &boundary, "description", &description);
    push_text_part(&mut body, &boundary, "visibility", &visibility);
    push_text_part(&mut body, &boundary, "safety_level", &safety_level);
    if let Some(location) = location {
        push_text_part(&mut body, &boundary, "location", &location);
    }
    push_file_part(&mut body, &boundary, "photo", "snapshot.jpg", "image/jpeg", jpeg);
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

fn push_text_part(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes());
    body.extend_from_slice(value.as_bytes());
    body.extend_from_slice(b"\r\n");
}

fn push_file_part(body: &mut Vec<u8>, boundary: &str, name: &str, filename: &str, mime: &str, bytes: &[u8]) {
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n").as_bytes());
    body.extend_from_slice(format!("Content-Type: {mime}\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_metadata() -> UploadMetadata {
        UploadMetadata {
            title: "Aurora".into(),
            description: "Snapshot".into(),
            visibility: "public".into(),
            safety_level: "safe".into(),
            location: Some("Aurora Plaza".into()),
        }
    }

    #[test]
    fn trusted_base_and_endpoint_are_fixed() {
        assert_eq!(
            endpoint("upload").unwrap().as_str(),
            "https://api.tasiaviewer.work/viewer/flickr/upload"
        );
        assert_eq!(ensure_base(BASE), Ok(()));
        assert_eq!(ensure_base("https://api.tasiaviewer.work/viewer/flickr/"), Ok(()));
        assert_eq!(ensure_base("https://evil.test/viewer/flickr"), Err(Error::NotConfigured));
    }

    #[test]
    fn authorization_and_post_urls_require_trusted_flickr_https() {
        assert!(validate_flickr_authorization_url("https://www.flickr.com/services/oauth/authorize?oauth_token=x").is_ok());
        assert!(validate_flickr_post_url("https://www.flickr.com/photos/test/1").is_ok());
        assert_eq!(
            validate_flickr_authorization_url("http://www.flickr.com/services/oauth/authorize"),
            Err(Error::InvalidPostUrl)
        );
        assert_eq!(
            validate_flickr_authorization_url("https://flickr.com.evil.test/authorize"),
            Err(Error::InvalidPostUrl)
        );
        assert_eq!(validate_flickr_post_url("https://evil.test/photos/1"), Err(Error::InvalidPostUrl));
        assert_eq!(
            validate_flickr_post_url("https://user@flickr.com/photos/1"),
            Err(Error::InvalidPostUrl)
        );
    }

    #[test]
    fn public_token_is_trimmed_bounded_and_control_char_free() {
        assert_eq!(parse_public_token(" token ").as_deref(), Some("token"));
        assert_eq!(parse_public_token(""), None);
        assert_eq!(parse_public_token("bad\n"), None);
        assert_eq!(parse_public_token(&"x".repeat(MAX_TOKEN_CHARS + 1)), None);
        assert_eq!(bounded_clean(" token ", 16).as_deref(), Some("token"));
        assert!(bounded_clean("bad\n", 16).is_none());
    }

    #[test]
    fn json_parsing_is_strict_and_safe() {
        let (id, url) = parse_connect_response(
            br#"{"requestId":"abc123","authorizationUrl":"https://www.flickr.com/services/oauth/authorize?oauth_token=x"}"#,
        )
        .unwrap();
        assert_eq!(id, "abc123");
        assert!(url.starts_with("https://www.flickr.com/"));
        assert_eq!(
            parse_account_response(br#"{"connected":true,"username":"Resident","plan":"Pro","oauth_token":"secret"}"#).unwrap(),
            Some(FlickrAccount {
                username: "Resident".into(),
                plan: "Pro".into()
            })
        );
        assert_eq!(parse_account_response(br#"{"connected":false}"#).unwrap(), None);
        assert_eq!(
            parse_upload_response(br#"{"url":"https://www.flickr.com/photos/1"}"#).unwrap(),
            "https://www.flickr.com/photos/1"
        );
        assert!(parse_connect_response(br#"{"requestId":"","authorizationUrl":"https://www.flickr.com/x"}"#).is_err());
        assert!(parse_upload_response(br#"{"url":"https://evil.test/x"}"#).is_err());
    }

    #[test]
    fn upload_multipart_contains_required_fields_and_file_part() {
        let (content_type, body) = build_upload_multipart(b"jpeg-bytes", &sample_metadata()).unwrap();
        assert!(content_type.starts_with("multipart/form-data; boundary="));
        let body = String::from_utf8_lossy(&body);
        for name in ["title", "description", "visibility", "safety_level", "location", "photo"] {
            assert!(body.contains(&format!("name=\"{name}\"")), "{name}");
        }
        assert!(body.contains("filename=\"snapshot.jpg\""));
        assert!(body.contains("Content-Type: image/jpeg"));
        assert!(body.contains("Aurora"));
        assert!(body.contains("Snapshot"));
        assert!(body.contains("Aurora Plaza"));
        assert!(body.contains("jpeg-bytes"));
    }

    #[test]
    fn client_requires_avatar_and_nonempty_token() {
        let err = build_client("", Uuid::nil()).unwrap_err();
        assert_eq!(err, Error::NotConfigured);
        let err = build_client(" \n", Uuid::new_v4()).unwrap_err();
        assert_eq!(err, Error::NotConfigured);
    }

    #[test]
    fn app_wrappers_validate_inputs() {
        let http = aurora_proxy::http_client(|b| b).unwrap();
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(upload(&http, "not-a-uuid", "token", vec![1, 2, 3]))
            .unwrap_err();
        assert_eq!(err, Error::NotConfigured);
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(status(&http, &Uuid::new_v4().to_string(), ""))
            .unwrap_err();
        assert_eq!(err, Error::MissingToken);
        assert_eq!(validated_photo_url("https://evil.test/x").unwrap_err(), Error::InvalidPhotoUrl);
    }

    #[test]
    fn headers_are_constructed_with_required_names() {
        let token = "token-123";
        let avatar = Uuid::new_v4();
        let headers = build_headers(token, avatar).unwrap();
        assert_eq!(headers.get("x-tasia-avatar").unwrap().to_str().unwrap(), avatar.to_string());
        assert_eq!(headers.get("x-tasia-viewer-token").unwrap().to_str().unwrap(), token);
        assert_eq!(
            headers.get(reqwest::header::USER_AGENT).unwrap().to_str().unwrap(),
            aurora_version::user_agent()
        );
        assert_eq!(headers.len(), 3);
    }

    #[test]
    fn bounded_body_rejects_oversized_chunks() {
        assert!(content_length_too_large(Some(MAX_RESPONSE_BYTES as u64 + 1)));
        let mut bytes = Vec::new();
        push_bounded_chunk(&mut bytes, &[1; MAX_RESPONSE_BYTES]).unwrap();
        assert_eq!(push_bounded_chunk(&mut bytes, &[2]), Err(Error::InvalidResponse));
    }

    #[test]
    fn upload_multipart_rejects_oversized_image() {
        let big = vec![0_u8; MAX_IMAGE_BYTES + 1];
        let err = build_upload_multipart(&big, &sample_metadata()).unwrap_err();
        assert_eq!(err, Error::ImageTooLarge);
    }
}
