//! Public TasiaFeed gallery API client and bounded thumbnail loading.

use egui::ColorImage;
use serde::Deserialize;
use std::time::Duration;

const ENDPOINT: &str = "https://api.tasiaviewer.work/feed/api/v1/snapshots/list.php";
const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_THUMBNAIL: usize = 4 * 1024 * 1024;
/// Large images are fetched on demand, never with the paginated thumbnail list.
const MAX_FULL_IMAGE: usize = 32 * 1024 * 1024;
const MAX_FULL_SIDE: u32 = 8192;
const MAX_FULL_PIXELS: u64 = 36_000_000;
const PAGE_LIMIT: u8 = 24;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Post {
    pub token: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub avatar_name: String,
    #[serde(default)]
    pub grid_name: String,
    #[serde(default)]
    pub region_name: String,
    pub urls: PostUrls,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct PostUrls {
    pub post: String,
    pub thumb: String,
    pub image: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Pagination {
    pub page: u32,
    pub limit: u32,
    pub total: u64,
    pub max_page: u32,
    pub has_more: bool,
}

#[derive(Debug, Deserialize)]
struct Response {
    success: bool,
    data: Vec<Post>,
    pagination: Pagination,
}

#[derive(Debug)]
pub struct GalleryPost {
    pub post: Post,
    pub thumbnail: Option<ColorImage>,
}

#[derive(Debug)]
pub struct Page {
    pub posts: Vec<GalleryPost>,
    pub pagination: Pagination,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Network,
    Http(u16),
    Response,
}

fn safe_https_url(value: &str, expected_host: Option<&str>) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else { return false };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(|host| {
            expected_host.map_or_else(
                || host == "tasiaviewer.work" || host.ends_with(".tasiaviewer.work"),
                |expected| host == expected,
            )
        })
        && value.len() <= 4096
}

pub(crate) fn trusted_image_url(value: &str) -> bool {
    safe_https_url(value, None)
}

pub fn parse_page(bytes: &[u8], expected_page: u32) -> Result<(Vec<Post>, Pagination), Error> {
    if bytes.len() > MAX_RESPONSE {
        return Err(Error::Response);
    }
    let response: Response = serde_json::from_slice(bytes).map_err(|_| Error::Response)?;
    if !response.success
        || response.data.len() > usize::from(PAGE_LIMIT)
        || response.pagination.page != expected_page
        || response.pagination.limit > 100
        || response.pagination.max_page > 1_000_000
    {
        return Err(Error::Response);
    }
    for post in &response.data {
        if post.token.is_empty()
            || post.token.len() > 256
            || !safe_https_url(&post.urls.post, Some("api.tasiaviewer.work"))
            || !safe_https_url(&post.urls.thumb, None)
            || !safe_https_url(&post.urls.image, None)
        {
            return Err(Error::Response);
        }
    }
    Ok((response.data, response.pagination))
}

async fn get_bounded(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>, Error> {
    if !safe_https_url(url, None) {
        return Err(Error::Response);
    }
    let response = client.get(url).send().await.map_err(|_| Error::Network)?;
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    let mut response = response;
    if response.content_length().is_some_and(|size| size > limit as u64) {
        return Err(Error::Response);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(Error::Response);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn thumbnail(client: &reqwest::Client, url: String) -> Option<ColorImage> {
    let bytes = get_bounded(client, &url, MAX_THUMBNAIL).await.ok()?;
    tokio::task::spawn_blocking(move || {
        let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().ok()?;
        let (width, height) = reader.into_dimensions().ok()?;
        if !safe_full_dimensions(width, height) || u64::from(width) * u64::from(height) > 16_000_000 {
            return None;
        }
        let image = image::load_from_memory(&bytes).ok()?.thumbnail(512, 512).to_rgba8();
        let (width, height) = image.dimensions();
        Some(ColorImage::from_rgba_unmultiplied(
            [width as usize, height as usize],
            image.as_raw(),
        ))
    })
    .await
    .ok()?
}

/// Configured profile art shares the bounded, no-redirect thumbnail decoder.
pub(crate) async fn fetch_profile_image(url: &str) -> Option<ColorImage> {
    if !trusted_image_url(url) {
        return None;
    }
    let client = aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
    })
    .ok()?;
    thumbnail(&client, url.to_owned()).await
}

/// Reject gigantic/decompression-bomb dimensions before decoding and GPU upload.
fn safe_full_dimensions(width: u32, height: u32) -> bool {
    width > 0 && height > 0 && width <= MAX_FULL_SIDE && height <= MAX_FULL_SIDE && u64::from(width) * u64::from(height) <= MAX_FULL_PIXELS
}

/// Download the original gallery image only when its card is opened. Unlike
/// thumbnails, this preserves original pixels for a zoomable in-viewer view.
pub async fn fetch_full_image(url: &str) -> Result<ColorImage, Error> {
    if !safe_https_url(url, None) {
        return Err(Error::Response);
    }
    let client = aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .user_agent(aurora_version::user_agent())
    })
    .map_err(|_| Error::Network)?;
    let bytes = get_bounded(&client, url, MAX_FULL_IMAGE).await?;
    tokio::task::spawn_blocking(move || {
        // Read dimensions first: an untrusted compressed image can expand
        // enormously even when the HTTP body is small.
        let reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| Error::Response)?;
        let (width, height) = reader.into_dimensions().map_err(|_| Error::Response)?;
        if !safe_full_dimensions(width, height) {
            return Err(Error::Response);
        }
        let rgba = image::load_from_memory(&bytes).map_err(|_| Error::Response)?.to_rgba8();
        Ok(ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba.as_raw()))
    })
    .await
    .map_err(|_| Error::Network)?
}

pub async fn fetch_page(page: u32) -> Result<Page, Error> {
    let client = aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .user_agent(aurora_version::user_agent())
    })
    .map_err(|_| Error::Network)?;
    let url = reqwest::Url::parse_with_params(ENDPOINT, [("page", page.to_string()), ("limit", PAGE_LIMIT.to_string())])
        .map_err(|_| Error::Response)?;
    let bytes = get_bounded(&client, url.as_str(), MAX_RESPONSE).await?;
    let (posts, pagination) = parse_page(&bytes, page)?;

    let mut tasks = tokio::task::JoinSet::new();
    let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    for (index, post) in posts.iter().enumerate() {
        let client = client.clone();
        let url = post.urls.thumb.clone();
        let permits = permits.clone();
        tasks.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return (index, None);
            };
            (index, thumbnail(&client, url).await)
        });
    }
    let mut thumbnails = vec![None; posts.len()];
    while let Some(result) = tasks.join_next().await {
        if let Ok((index, image)) = result
            && let Some(slot) = thumbnails.get_mut(index)
        {
            *slot = image;
        }
    }
    let posts = posts
        .into_iter()
        .zip(thumbnails)
        .map(|(post, thumbnail)| GalleryPost { post, thumbnail })
        .collect();
    Ok(Page { posts, pagination })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(thumb: &str, success: bool) -> Vec<u8> {
        serde_json::json!({
            "success": success,
            "data": [{
                "token": "abc123",
                "title": "Snapshot",
                "avatar_name": "A Resident",
                "grid_name": "Grid",
                "region_name": "Region",
                "urls": {
                    "post": "https://api.tasiaviewer.work/feed/post.php?id=abc123",
                    "thumb": thumb,
                    "image": "https://media.tasiaviewer.work/image.jpg"
                }
            }],
            "pagination": {"page": 1, "limit": 24, "total": 1, "max_page": 1, "has_more": false}
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn original_image_bounds_reject_decompression_bombs() {
        assert!(safe_full_dimensions(1920, 1080));
        assert!(safe_full_dimensions(7680, 4320));
        assert!(!safe_full_dimensions(0, 1080));
        assert!(!safe_full_dimensions(9000, 400));
        assert!(!safe_full_dimensions(8192, 8192));
    }

    #[test]
    fn parses_public_posts_and_pagination() {
        let (posts, pagination) =
            parse_page(&document("https://media.tasiaviewer.work/thumb.jpg", true), 1).expect("valid gallery response");
        assert_eq!(posts[0].title, "Snapshot");
        assert_eq!(pagination.total, 1);
        assert!(!pagination.has_more);
    }

    #[test]
    fn rejects_insecure_urls_bad_api_origins_and_failed_responses() {
        for (body, page) in [
            (document("http://media.tasiaviewer.work/thumb.jpg", true), 1),
            (document("https://127.0.0.1/thumb.jpg", true), 1),
            (document("https://media.tasiaviewer.work.example.invalid/thumb.jpg", true), 1),
            (document("https://media.tasiaviewer.work/thumb.jpg", true), 2),
            (document("https://media.tasiaviewer.work/thumb.jpg", false), 1),
        ] {
            assert_eq!(parse_page(&body, page), Err(Error::Response));
        }
        let mut body = document("https://media.tasiaviewer.work/thumb.jpg", true);
        let unsafe_origin = b"https://api.tasiaviewer.work.evil.test/feed/post.php";
        let start = body
            .windows(b"https://api.tasiaviewer.work/feed/post.php".len())
            .position(|w| w == b"https://api.tasiaviewer.work/feed/post.php")
            .expect("post url");
        body.splice(
            start..start + b"https://api.tasiaviewer.work/feed/post.php".len(),
            unsafe_origin.iter().copied(),
        );
        assert_eq!(parse_page(&body, 1), Err(Error::Response));
    }
}
