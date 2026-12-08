//! Lightweight Microsoft Graph API client wrapping reqwest.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use reqwest::header::HeaderMap;
use reqwest::{Client, Method, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::graph_api::types::GraphResponse;

const GRAPH_BASE_URL: &str = "https://graph.microsoft.com/v1.0";
const PREFER_TIMEZONE_UTC: &str = "outlook.timezone=\"UTC\"";
const MAX_RETRIES: u32 = 3;
// Keep total retry sleep below caldir-core's 15s default RPC timeout so a
// rate-limit response is surfaced cleanly instead of killing the subprocess.
const MAX_RETRY_SLEEP: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryMode {
    Retryable,
    RateLimitOnly,
}

pub struct GraphClient {
    client: Client,
    base_url: String,
    access_token: String,
}

impl GraphClient {
    pub fn new(access_token: &str) -> Self {
        Self::with_base_url(GRAPH_BASE_URL, access_token)
    }

    pub(crate) fn with_base_url(base_url: &str, access_token: &str) -> Self {
        // Never auto-follow redirects so bearer tokens cannot leave the Graph origin.
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("failed to build reqwest client");
        GraphClient {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
            access_token: access_token.to_string(),
        }
    }

    pub async fn get(&self, path: &str) -> Result<reqwest::Response> {
        let url = format!("{}{}", self.base_url, path);
        self.send_with_retry(Method::GET, &url, None, RetryMode::Retryable)
            .await
    }

    pub async fn get_url(&self, url: &str) -> Result<reqwest::Response> {
        ensure_same_origin(&self.base_url, url)?;
        self.send_with_retry(Method::GET, url, None, RetryMode::Retryable)
            .await
    }

    pub async fn get_paged<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut values = Vec::new();
        let mut next_link: Option<String> = None;
        let mut seen_links = HashSet::new();
        let mut first = true;

        loop {
            let response = if first {
                first = false;
                self.get(path).await?
            } else if let Some(ref url) = next_link {
                if !seen_links.insert(url.clone()) {
                    bail!("Graph API returned duplicate @odata.nextLink");
                }
                self.get_url(url).await?
            } else {
                break;
            };

            let page: GraphResponse<T> = response
                .json()
                .await
                .context("Failed to parse paginated Graph response")?;
            values.extend(page.value);
            next_link = page.next_link;
        }

        Ok(values)
    }

    pub async fn post<B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{}", self.base_url, path);
        let payload = serde_json::to_vec(body).context("Failed to serialize Graph POST body")?;
        // Never retry POST on 5xx: server may have already created the event.
        self.send_with_retry(Method::POST, &url, Some(&payload), RetryMode::RateLimitOnly)
            .await
    }

    pub async fn patch<B: Serialize + ?Sized>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{}", self.base_url, path);
        let payload = serde_json::to_vec(body).context("Failed to serialize Graph PATCH body")?;
        self.send_with_retry(Method::PATCH, &url, Some(&payload), RetryMode::Retryable)
            .await
    }

    /// Delete a resource, treating 404, 410, and Graph's "non-calendar folder"
    /// 400 (already in Deleted Items) as already deleted.
    pub async fn delete_if_exists(&self, path: &str) -> Result<()> {
        let url = format!("{}{}", self.base_url, path);
        let response = self
            .send_raw_with_retry(Method::DELETE, &url, None, RetryMode::Retryable)
            .await?;

        let status = response.status();
        if status.is_success() || status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Ok(());
        }

        let body = response.text().await.unwrap_or_default();
        if is_deleted_item_error(status, &body) {
            return Ok(());
        }

        bail!("Graph API error ({}): {}", status, body)
    }

    async fn send_with_retry(
        &self,
        method: Method,
        url: &str,
        json_body: Option<&[u8]>,
        mode: RetryMode,
    ) -> Result<reqwest::Response> {
        let response = self
            .send_raw_with_retry(method, url, json_body, mode)
            .await?;
        check_status(response).await
    }

    async fn send_raw_with_retry(
        &self,
        method: Method,
        url: &str,
        json_body: Option<&[u8]>,
        mode: RetryMode,
    ) -> Result<reqwest::Response> {
        let mut attempt = 0u32;
        let mut slept = Duration::ZERO;

        loop {
            let mut req = self
                .client
                .request(method.clone(), url)
                .bearer_auth(&self.access_token)
                .header("Prefer", PREFER_TIMEZONE_UTC);

            if let Some(bytes) = json_body {
                req = req
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(bytes.to_vec());
            }

            let response = req
                .send()
                .await
                .with_context(|| format!("{method} {url}"))?;

            let status = response.status();
            if !should_retry(status, mode) || attempt >= MAX_RETRIES {
                return Ok(response);
            }

            let delay = parse_retry_after(response.headers())
                .unwrap_or_else(|| Duration::from_secs(1 << attempt));
            if slept.saturating_add(delay) > MAX_RETRY_SLEEP {
                return Ok(response);
            }

            attempt += 1;
            slept += delay;
            tokio::time::sleep(delay).await;
        }
    }
}

/// Percent-encode a single Graph URL path segment (calendar ID, event ID, etc.).
pub(crate) fn encode_path_segment(segment: &str) -> Result<String> {
    if segment.is_empty() || segment == "." || segment == ".." {
        bail!("Invalid Graph API path segment: {:?}", segment);
    }
    let mut url = Url::parse("https://graph.microsoft.com/").expect("valid static URL");
    url.path_segments_mut()
        .expect("static URL cannot be a base")
        .push(segment);
    Ok(url.path().trim_start_matches('/').to_string())
}

fn ensure_same_origin(base_url: &str, target_url: &str) -> Result<()> {
    let base =
        Url::parse(base_url).with_context(|| format!("Invalid Graph base URL: {base_url}"))?;
    let target = Url::parse(target_url)
        .with_context(|| format!("Invalid Graph nextLink URL: {target_url}"))?;
    if target.origin() != base.origin() {
        bail!(
            "Refusing to follow Graph nextLink to different origin: {}",
            target.origin().ascii_serialization()
        );
    }
    Ok(())
}

fn should_retry(status: StatusCode, mode: RetryMode) -> bool {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return true;
    }
    match mode {
        RetryMode::RateLimitOnly => false,
        RetryMode::Retryable => matches!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR
                | StatusCode::BAD_GATEWAY
                | StatusCode::SERVICE_UNAVAILABLE
                | StatusCode::GATEWAY_TIMEOUT
        ),
    }
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    if let Some(ms) = headers
        .get("retry-after-ms")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Some(Duration::from_millis(ms));
    }

    let raw = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }

    let target = DateTime::parse_from_rfc2822(raw).ok()?.with_timezone(&Utc);
    let delta = target.signed_duration_since(Utc::now());
    Some(delta.to_std().unwrap_or(Duration::ZERO))
}

/// Graph returns HTTP 400 `ErrorInvalidRequest` ("does not support binding to
/// a non-calendar folder") when mutating an event already in Deleted Items.
fn is_deleted_item_error(status: StatusCode, body: &str) -> bool {
    if status != StatusCode::BAD_REQUEST {
        return false;
    }
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let code = json
        .pointer("/error/code")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let message = json
        .pointer("/error/message")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    code == "ErrorInvalidRequest" && message.to_ascii_lowercase().contains("non-calendar folder")
}

async fn check_status(response: reqwest::Response) -> Result<reqwest::Response> {
    if response.status().is_success() {
        Ok(response)
    } else {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        bail!("Graph API error ({}): {}", status, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn encode_path_segment_encodes_reserved_chars() {
        assert_eq!(
            encode_path_segment("abc/def?x#y").unwrap(),
            "abc%2Fdef%3Fx%23y"
        );
        assert_eq!(encode_path_segment("AAMkAD+123=").unwrap(), "AAMkAD+123=");
        assert!(encode_path_segment("").is_err());
        assert!(encode_path_segment(".").is_err());
        assert!(encode_path_segment("..").is_err());
    }

    #[test]
    fn ensure_same_origin_rejects_cross_origin_next_link() {
        assert!(
            ensure_same_origin(
                "https://graph.microsoft.com/v1.0",
                "https://graph.microsoft.com/v1.0/me/events?$skip=10"
            )
            .is_ok()
        );
        assert!(
            ensure_same_origin(
                "https://graph.microsoft.com/v1.0",
                "https://evil.example.com/v1.0/me/events"
            )
            .is_err()
        );
        assert!(
            ensure_same_origin(
                "https://graph.microsoft.com/v1.0",
                "http://graph.microsoft.com/v1.0/me/events"
            )
            .is_err()
        );
    }

    #[test]
    fn parse_retry_after_handles_ms_and_seconds() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after-ms", HeaderValue::from_static("1500"));
        assert_eq!(
            parse_retry_after(&headers),
            Some(Duration::from_millis(1500))
        );

        let mut headers = HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, HeaderValue::from_static("12"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(12)));
    }

    #[test]
    fn retry_policy_never_retries_post_on_5xx() {
        assert!(should_retry(
            StatusCode::TOO_MANY_REQUESTS,
            RetryMode::RateLimitOnly
        ));
        assert!(!should_retry(
            StatusCode::INTERNAL_SERVER_ERROR,
            RetryMode::RateLimitOnly
        ));
        assert!(!should_retry(
            StatusCode::SERVICE_UNAVAILABLE,
            RetryMode::RateLimitOnly
        ));

        assert!(should_retry(
            StatusCode::TOO_MANY_REQUESTS,
            RetryMode::Retryable
        ));
        assert!(should_retry(
            StatusCode::INTERNAL_SERVER_ERROR,
            RetryMode::Retryable
        ));
        assert!(should_retry(
            StatusCode::SERVICE_UNAVAILABLE,
            RetryMode::Retryable
        ));
        assert!(!should_retry(StatusCode::BAD_REQUEST, RetryMode::Retryable));
    }

    #[test]
    fn detects_graph_deleted_item_400_error() {
        let body = r#"{"error":{"code":"ErrorInvalidRequest","message":"The request does not support binding to a non-calendar folder."}}"#;
        assert!(is_deleted_item_error(StatusCode::BAD_REQUEST, body));
        assert!(!is_deleted_item_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            body
        ));
    }
}
