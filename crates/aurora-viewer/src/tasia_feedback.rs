//! User-authored reports sent to Tasia Feedback through its configured API.

use serde::Serialize;
use std::time::Duration;

const MAX_TITLE: usize = 160;
const MAX_DESCRIPTION: usize = 10_000;
const MAX_RESPONSE: usize = 16 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Submission {
    pub title: String,
    pub description: String,
    pub category_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Configuration,
    InvalidSubmission,
    Network,
    Http(u16),
    Rejected,
    InvalidResponse,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Configuration => f.write_str("feedback is not configured"),
            Self::InvalidSubmission => f.write_str("complete the title, description and category ID"),
            Self::Network => f.write_str("could not reach Tasia Feedback"),
            Self::Http(status) => write!(f, "Tasia Feedback returned HTTP {status}"),
            Self::Rejected => f.write_str("Tasia Feedback did not accept the report"),
            Self::InvalidResponse => f.write_str("Tasia Feedback returned an invalid response"),
        }
    }
}

pub async fn submit(base_url: &str, token: &str, submission: Submission) -> Result<(), Error> {
    if submission.title.trim().is_empty()
        || submission.description.trim().is_empty()
        || submission.category_id == 0
        || submission.title.chars().count() > MAX_TITLE
        || submission.description.chars().count() > MAX_DESCRIPTION
    {
        return Err(Error::InvalidSubmission);
    }
    if token.is_empty() {
        return Err(Error::Configuration);
    }
    let url = request_url(base_url)?;
    let client = aurora_proxy::http_client(|builder| {
        builder
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .user_agent(aurora_version::user_agent())
    })
    .map_err(|_| Error::Network)?;
    let body = serde_json::to_vec(&submission).map_err(|_| Error::InvalidSubmission)?;
    let response = client
        .post(url)
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|_| Error::Network)?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Http(status.as_u16()));
    }
    let bytes = bounded_body(response).await?;
    if bytes.is_empty() {
        return Ok(());
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Error::InvalidResponse)?;
    if value.get("success").and_then(serde_json::Value::as_bool) == Some(false)
        || value.get("ok").and_then(serde_json::Value::as_bool) == Some(false)
        || value
            .get("error")
            .is_some_and(|error| !error.is_null() && error.as_str() != Some(""))
    {
        return Err(Error::Rejected);
    }
    Ok(())
}

fn request_url(base_url: &str) -> Result<reqwest::Url, Error> {
    let mut url = reqwest::Url::parse(base_url.trim()).map_err(|_| Error::Configuration)?;
    if url.scheme() != "https"
        || url.host_str() != Some("api.tasiaviewer.work")
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str().len() > 2048
    {
        return Err(Error::Configuration);
    }
    url.query_pairs_mut().append_pair("action", "post");
    Ok(url)
}

async fn bounded_body(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    if response.content_length().is_some_and(|length| length > MAX_RESPONSE as u64) {
        return Err(Error::InvalidResponse);
    }
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE {
            return Err(Error::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posts_to_configured_feedback_url_and_never_accepts_other_hosts() {
        let url = request_url("https://api.tasiaviewer.work/feedback/").expect("feedback API URL");
        assert_eq!(url.as_str(), "https://api.tasiaviewer.work/feedback/?action=post");
        for untrusted in [
            "http://api.tasiaviewer.work/feedback",
            "https://api.tasiaviewer.work.evil.test/feedback",
            "https://user@api.tasiaviewer.work/feedback",
            "https://example.test/feedback",
        ] {
            assert_eq!(request_url(untrusted), Err(Error::Configuration));
        }
    }

    #[test]
    fn json_payload_matches_the_feedback_api_contract() {
        let submission = Submission {
            title: "Add dark mode".into(),
            description: "It would be great to have a dark mode...".into(),
            category_id: 1,
        };
        assert_eq!(
            serde_json::to_value(submission).expect("serialize report"),
            serde_json::json!({
                "title": "Add dark mode",
                "description": "It would be great to have a dark mode...",
                "category_id": 1
            })
        );
    }
}
