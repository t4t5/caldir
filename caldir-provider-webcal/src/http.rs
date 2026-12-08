//! Thin HTTP wrapper for fetching ICS feeds.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use reqwest::redirect::Policy;
use url::Url;

const USER_AGENT: &str = "caldir-provider-webcal";
const ACCEPT_HEADER: &str = "text/calendar, */*;q=0.1";
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Default, Clone)]
pub struct CacheValidators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

pub struct FeedResponse {
    pub body: String,
    pub etag: Option<String>,
    pub last_modified_header: Option<String>,
    pub last_modified: Option<DateTime<Utc>>,
}

pub enum FetchOutcome {
    NotModified,
    Fresh(FeedResponse),
}

/// Normalize `webcal://` and `webcals://` (case-insensitively) to `https://`
/// and validate that the resulting scheme is HTTP(S).
pub fn normalize_feed_url(raw_url: &str) -> Result<String> {
    let trimmed = raw_url.trim();
    let rewritten = if trimmed
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("webcal://"))
    {
        format!("https://{}", &trimmed[9..])
    } else if trimmed
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("webcals://"))
    {
        format!("https://{}", &trimmed[10..])
    } else {
        trimmed.to_string()
    };

    let parsed = Url::parse(&rewritten).map_err(|_| anyhow::anyhow!("Invalid feed URL"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        scheme => bail!(
            "Unsupported feed URL scheme '{scheme}': expected http, https, webcal, or webcals"
        ),
    }
}

/// Return only `scheme://host[:port]` so private feed paths/tokens never leak in errors.
pub fn url_origin(url: &str) -> String {
    Url::parse(url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
        .filter(|o| o != "null")
        .unwrap_or_else(|| "<feed>".to_string())
}

pub async fn fetch_feed(url: &str) -> Result<FeedResponse> {
    match fetch_feed_conditional(url, &CacheValidators::default()).await? {
        FetchOutcome::Fresh(feed) => Ok(feed),
        FetchOutcome::NotModified => {
            bail!("Failed to fetch {}: unexpected HTTP 304", url_origin(url))
        }
    }
}

pub async fn fetch_feed_conditional(
    url: &str,
    validators: &CacheValidators,
) -> Result<FetchOutcome> {
    let origin = url_origin(url);
    let redirect_policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        if !matches!(attempt.url().scheme(), "http" | "https") {
            return attempt.error("unsupported redirect scheme");
        }
        attempt.follow()
    });

    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .redirect(redirect_policy)
        .build()
        .context("Failed to build HTTP client")?;

    let mut request = client.get(url).header(ACCEPT, ACCEPT_HEADER);
    if let Some(etag) = validators.etag.as_deref() {
        request = request.header(IF_NONE_MATCH, etag);
    }
    if let Some(last_modified) = validators.last_modified.as_deref() {
        request = request.header(IF_MODIFIED_SINCE, last_modified);
    }

    let response = request
        .send()
        .await
        .map_err(|err| err.without_url())
        .with_context(|| format!("Failed to fetch feed from {origin}"))?;

    let has_validators = validators.etag.is_some() || validators.last_modified.is_some();
    if response.status() == StatusCode::NOT_MODIFIED && has_validators {
        return Ok(FetchOutcome::NotModified);
    }

    if !response.status().is_success() {
        bail!(
            "Failed to fetch feed from {origin}: HTTP {}",
            response.status()
        );
    }

    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    let last_modified_header = response
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    let last_modified = last_modified_header
        .as_deref()
        .and_then(parse_last_modified);

    let body = response
        .text()
        .await
        .map_err(|err| err.without_url())
        .with_context(|| format!("Failed to read feed response body from {origin}"))?;

    Ok(FetchOutcome::Fresh(FeedResponse {
        body,
        etag,
        last_modified_header,
        last_modified,
    }))
}

fn parse_last_modified(value: &str) -> Option<DateTime<Utc>> {
    httpdate::parse_http_date(value)
        .ok()
        .map(DateTime::<Utc>::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_last_modified() {
        let parsed = parse_last_modified("Mon, 13 Jul 2026 06:00:11 GMT").unwrap();
        assert_eq!(parsed.to_rfc3339(), "2026-07-13T06:00:11+00:00");
    }

    #[test]
    fn normalizes_webcal_and_webcals_case_insensitively() {
        assert_eq!(
            normalize_feed_url("webcal://example.com/cal.ics").unwrap(),
            "https://example.com/cal.ics"
        );
        assert_eq!(
            normalize_feed_url("webcals://example.com/cal.ics").unwrap(),
            "https://example.com/cal.ics"
        );
        assert_eq!(
            normalize_feed_url("WEBCALS://example.com/cal.ics?key=1").unwrap(),
            "https://example.com/cal.ics?key=1"
        );
        assert_eq!(
            normalize_feed_url("  http://example.com/cal.ics  ").unwrap(),
            "http://example.com/cal.ics"
        );
    }

    #[test]
    fn handles_non_ascii_idn_feed_urls_without_panicking() {
        assert!(normalize_feed_url("https://ö.de/cal.ics").is_ok());
        assert!(normalize_feed_url("https://bücher.example/cal.ics").is_ok());
        assert!(normalize_feed_url("http://büro.de/cal.ics").is_ok());
    }

    #[test]
    fn rejects_non_http_feed_schemes() {
        assert!(normalize_feed_url("file:///etc/passwd").is_err());
        assert!(normalize_feed_url("ftp://example.com/cal.ics").is_err());
        assert!(normalize_feed_url("not a url").is_err());
    }

    #[test]
    fn url_origin_strips_private_path_and_query() {
        assert_eq!(
            url_origin(
                "https://calendar.google.com/calendar/ical/private-abc123/basic.ics?token=secret"
            ),
            "https://calendar.google.com"
        );
        assert_eq!(
            url_origin("http://127.0.0.1:8080/secret/feed.ics"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(url_origin("not a url"), "<feed>");
    }
}
