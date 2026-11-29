//! TasiaFeed snapshot publishing, following `TasiaFeedUpload::uploadSnapshot`
//! (`tasiafeedconnect.cpp`) from the Tasia Viewer 2026 source.
//!
//! The upload endpoint comes from the credential-free public configuration,
//! with the service's fixed endpoint as fallback. Only a validated Tasia
//! post URL is returned to the photo UI.

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const DEFAULT_ENDPOINT: &str = "https://api.tasiaviewer.work/feed/api/v1/snapshots/upload.php";
const MAX_IMAGE: usize = 20 * 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize)]
pub struct Metadata {
    pub title: String,
    pub description: String,
    pub visibility: String,
    pub maturity: String,
    pub avatar_name: String,
    pub grid_name: String,
    pub region_name: String,
    pub position: String,
    pub viewer_ver: String,
    pub commit_sha: String,
    pub build_num: String,
    pub user_uuid: String,
}

#[derive(Debug, Deserialize)]
struct Response {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    post_url: String,
    #[serde(default)]
    message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    ImageTooLarge,
    InvalidEndpoint,
    Network,
    Http(u16),
    Response,
    Rejected(String),
    InvalidPostUrl,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ImageTooLarge => f.write_str("the encoded image exceeds TasiaFeed's 20 MiB limit"),
            Self::InvalidEndpoint => f.write_str("TasiaFeed upload endpoint is not trusted"),
            Self::Network => f.write_str("the TasiaFeed service could not be reached"),
            Self::Http(status) => write!(f, "TasiaFeed returned HTTP {status}"),
            Self::Response => f.write_str("TasiaFeed returned an unreadable response"),
            Self::Rejected(message) => write!(f, "TasiaFeed rejected the upload: {message}"),
            Self::InvalidPostUrl => f.write_str("TasiaFeed returned an unsafe post link"),
        }
    }
}

impl std::error::Error for Error {}

/// The configured endpoint must stay on the service's own HTTPS host. The
/// runtime configuration parser applies the same check, but a URL is an
/// external input even when it came from our own process.
fn trusted_endpoint(endpoint: &str) -> Result<reqwest::Url, Error> {
    let url = reqwest::Url::parse(endpoint).map_err(|_| Error::InvalidEndpoint)?;
    let trusted = url.scheme() == "https"
        && url.host_str() == Some("api.tasiaviewer.work")
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if trusted { Ok(url) } else { Err(Error::InvalidEndpoint) }
}

/// Only public Tasia links from an upload response may be opened by the UI.
pub fn validate_post_url(value: &str) -> Result<String, Error> {
    let url = reqwest::Url::parse(value).map_err(|_| Error::InvalidPostUrl)?;
    let Some(host) = url.host_str() else {
        return Err(Error::InvalidPostUrl);
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || !(host == "tasiaviewer.work" || host.ends_with(".tasiaviewer.work"))
    {
        return Err(Error::InvalidPostUrl);
    }
    Ok(url.to_string())
}

/// Upload a JPEG and return only a validated public post URL. The service
/// contract accepts JSON with a base64 `image` field, so cap both image and
/// response sizes and never log the payload or its location metadata.
pub async fn upload(endpoint: &str, jpeg: Vec<u8>, metadata: Metadata) -> Result<String, Error> {
    if jpeg.is_empty() || jpeg.len() > MAX_IMAGE {
        return Err(Error::ImageTooLarge);
    }
    let endpoint = trusted_endpoint(endpoint)?;
    let mut body = serde_json::to_value(metadata).map_err(|_| Error::Response)?;
    let object = body.as_object_mut().ok_or(Error::Response)?;
    object.insert(
        "image".into(),
        serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode(jpeg)),
    );

    let http = aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
    })
    .map_err(|_| Error::Network)?;
    let json = serde_json::to_vec(&body).map_err(|_| Error::Response)?;
    let response = http
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(json)
        .send()
        .await
        .map_err(|_| Error::Network)?;
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    let bytes = response.bytes().await.map_err(|_| Error::Network)?;
    if bytes.len() > MAX_RESPONSE {
        return Err(Error::Response);
    }
    parse_response(&bytes)
}

fn parse_response(bytes: &[u8]) -> Result<String, Error> {
    if bytes.len() > MAX_RESPONSE {
        return Err(Error::Response);
    }
    let response: Response = serde_json::from_slice(bytes).map_err(|_| Error::Response)?;
    if !response.success {
        let message: String = response.message.chars().filter(|c| !c.is_control()).take(200).collect();
        return Err(Error::Rejected(if message.is_empty() { "request failed".into() } else { message }));
    }
    validate_post_url(&response.post_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_successful_tasia_https_post_links() {
        let ok = br#"{"success":true,"post_url":"https://api.tasiaviewer.work/feed/post.php?id=abc"}"#;
        assert_eq!(
            parse_response(ok).as_deref(),
            Ok("https://api.tasiaviewer.work/feed/post.php?id=abc")
        );
        for url in [
            "http://api.tasiaviewer.work/post",
            "https://example.org/post",
            "https://tasiaviewer.work.evil.test/post",
            "https://user@tasiaviewer.work/post",
        ] {
            let body = serde_json::json!({"success": true, "post_url": url});
            assert_eq!(parse_response(body.to_string().as_bytes()), Err(Error::InvalidPostUrl), "{url}");
        }
    }

    #[test]
    fn handles_rejections_and_unbounded_response_data() {
        assert_eq!(
            parse_response(br#"{"success":false,"message":"No image"}"#),
            Err(Error::Rejected("No image".into()))
        );
        assert_eq!(parse_response(&vec![b' '; MAX_RESPONSE + 1]), Err(Error::Response));
        assert_eq!(parse_response(b"not json"), Err(Error::Response));
    }

    #[test]
    fn upload_endpoint_must_be_the_trusted_public_service() {
        assert!(trusted_endpoint(DEFAULT_ENDPOINT).is_ok());
        assert_eq!(trusted_endpoint("http://api.tasiaviewer.work/upload"), Err(Error::InvalidEndpoint));
        assert_eq!(trusted_endpoint("https://example.invalid/upload"), Err(Error::InvalidEndpoint));
        assert_eq!(
            trusted_endpoint("https://api.tasiaviewer.work:8443/upload"),
            Err(Error::InvalidEndpoint)
        );
    }
}
