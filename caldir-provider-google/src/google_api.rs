//! Lightweight Google Calendar v3 API client wrapping reqwest.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use google_calendar::types::{CalendarListEntry, Event as GoogleEvent, SendUpdates};
use reqwest::header::HeaderMap;
use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

const GOOGLE_API_BASE_URL: &str = "https://www.googleapis.com/calendar/v3";
const MAX_RETRIES: u32 = 3;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
const MAX_RESULTS: &str = "2500";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryMode {
    Retryable,
    RateLimitOnly,
}

#[derive(Debug)]
pub(crate) struct GoogleHttpError {
    pub status: StatusCode,
    pub body: String,
}

impl fmt::Display for GoogleHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Google Calendar API error ({}): {}",
            self.status, self.body
        )
    }
}

impl std::error::Error for GoogleHttpError {}

#[derive(Debug)]
pub(crate) struct EventsList {
    pub items: Vec<GoogleEvent>,
    pub time_zone: Option<String>,
}

#[derive(Deserialize)]
struct CalendarListPage {
    #[serde(default)]
    items: Vec<CalendarListEntry>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct EventsListPage {
    #[serde(default)]
    items: Vec<GoogleEvent>,
    #[serde(rename = "nextPageToken")]
    next_page_token: Option<String>,
    #[serde(rename = "timeZone")]
    time_zone: Option<String>,
}

#[derive(Deserialize)]
struct CalendarTimeZone {
    #[serde(rename = "timeZone")]
    time_zone: Option<String>,
}

pub(crate) struct GoogleApi {
    client: Client,
    base_url: Url,
    access_token: String,
    backoff_base: Duration,
}

impl GoogleApi {
    pub fn new(access_token: &str) -> Self {
        Self::with_base_url(GOOGLE_API_BASE_URL, access_token)
            .expect("valid static Google API base URL")
    }

    pub fn with_base_url(base_url: &str, access_token: &str) -> Result<Self> {
        let backoff = if cfg!(test) {
            Duration::from_millis(1)
        } else {
            Duration::from_secs(1)
        };
        Self::with_base_url_and_backoff(base_url, access_token, backoff)
    }

    fn with_base_url_and_backoff(
        base_url: &str,
        access_token: &str,
        backoff_base: Duration,
    ) -> Result<Self> {
        // Never auto-follow redirects so bearer tokens cannot leave Google's origin.
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to build reqwest client")?;
        let base_url = Url::parse(base_url.trim_end_matches('/'))
            .with_context(|| format!("Invalid Google API base URL: {base_url}"))?;
        Ok(Self {
            client,
            base_url,
            access_token: access_token.to_string(),
            backoff_base,
        })
    }

    pub async fn list_calendars(&self) -> Result<Vec<CalendarListEntry>> {
        let mut items = Vec::new();
        let mut page_token: Option<String> = None;
        let mut seen_tokens = HashSet::new();

        loop {
            let mut query: Vec<(&str, &str)> = Vec::new();
            if let Some(ref token) = page_token {
                query.push(("pageToken", token));
            }
            let url = self.build_url(&["users", "me", "calendarList"], &query)?;
            let body = self
                .send_checked(Method::GET, url, None, RetryMode::Retryable)
                .await?;
            let page: CalendarListPage =
                serde_json::from_str(&body).context("Failed to decode calendar list response")?;
            items.extend(page.items);

            match page.next_page_token {
                Some(token) if !token.is_empty() => {
                    if !seen_tokens.insert(token.clone()) {
                        bail!("Google Calendar API returned duplicate nextPageToken");
                    }
                    page_token = Some(token);
                }
                _ => break,
            }
        }

        Ok(items)
    }

    pub async fn get_calendar_time_zone(&self, calendar_id: &str) -> Result<Option<String>> {
        let url = self.build_url(&["users", "me", "calendarList", calendar_id], &[])?;
        let body = self
            .send_checked(Method::GET, url, None, RetryMode::Retryable)
            .await?;
        let cal: CalendarTimeZone =
            serde_json::from_str(&body).context("Failed to decode calendar metadata")?;
        Ok(cal.time_zone.filter(|tz| !tz.is_empty()))
    }

    pub async fn list_events(
        &self,
        calendar_id: &str,
        time_min: &str,
        time_max: &str,
    ) -> Result<EventsList> {
        let mut items = Vec::new();
        let mut time_zone: Option<String> = None;
        let mut page_token: Option<String> = None;
        let mut seen_tokens = HashSet::new();

        loop {
            let mut query: Vec<(&str, &str)> = vec![
                ("showDeleted", "true"),
                ("singleEvents", "false"),
                ("maxResults", MAX_RESULTS),
            ];
            if !time_min.is_empty() {
                query.push(("timeMin", time_min));
            }
            if !time_max.is_empty() {
                query.push(("timeMax", time_max));
            }
            if let Some(ref token) = page_token {
                query.push(("pageToken", token));
            }

            let url = self.build_url(&["calendars", calendar_id, "events"], &query)?;
            let body = self
                .send_checked(Method::GET, url, None, RetryMode::Retryable)
                .await?;
            let page: EventsListPage =
                serde_json::from_str(&body).context("Failed to decode events list response")?;
            if time_zone.is_none() {
                time_zone = page.time_zone.filter(|tz| !tz.is_empty());
            }
            items.extend(page.items);

            match page.next_page_token {
                Some(token) if !token.is_empty() => {
                    if !seen_tokens.insert(token.clone()) {
                        bail!("Google Calendar API returned duplicate nextPageToken");
                    }
                    page_token = Some(token);
                }
                _ => break,
            }
        }

        Ok(EventsList { items, time_zone })
    }

    pub async fn get_event(&self, calendar_id: &str, event_id: &str) -> Result<GoogleEvent> {
        let url = self.build_url(&["calendars", calendar_id, "events", event_id], &[])?;
        let body = self
            .send_checked(Method::GET, url, None, RetryMode::Retryable)
            .await?;
        serde_json::from_str(&body).context("Failed to decode Google event")
    }

    pub async fn insert_event(
        &self,
        calendar_id: &str,
        send_updates: &SendUpdates,
        payload: &Value,
    ) -> Result<GoogleEvent> {
        let send_updates_str = send_updates.to_string();
        let mut query = vec![("conferenceDataVersion", "1")];
        if !send_updates_str.is_empty() {
            query.push(("sendUpdates", send_updates_str.as_str()));
        }
        let url = self.build_url(&["calendars", calendar_id, "events"], &query)?;
        let bytes = serde_json::to_vec(payload).context("Failed to serialize event body")?;
        // Never retry POST on 5xx: Google may have already created the event.
        let body = self
            .send_checked(Method::POST, url, Some(&bytes), RetryMode::RateLimitOnly)
            .await?;
        serde_json::from_str(&body).context("Failed to decode created Google event")
    }

    pub async fn import_event(&self, calendar_id: &str, payload: &Value) -> Result<GoogleEvent> {
        let url = self.build_url(
            &["calendars", calendar_id, "events", "import"],
            &[("conferenceDataVersion", "1")],
        )?;
        let bytes = serde_json::to_vec(payload).context("Failed to serialize import event body")?;
        let body = self
            .send_checked(Method::POST, url, Some(&bytes), RetryMode::RateLimitOnly)
            .await?;
        serde_json::from_str(&body).context("Failed to decode imported Google event")
    }

    pub async fn patch_event(
        &self,
        calendar_id: &str,
        event_id: &str,
        query: &[(&str, &str)],
        payload: &Value,
    ) -> Result<GoogleEvent> {
        let url = self.build_url(&["calendars", calendar_id, "events", event_id], query)?;
        let bytes = serde_json::to_vec(payload).context("Failed to serialize patch event body")?;
        let body = self
            .send_checked(Method::PATCH, url, Some(&bytes), RetryMode::Retryable)
            .await?;
        serde_json::from_str(&body).context("Failed to decode patched Google event")
    }

    pub async fn delete_event(
        &self,
        calendar_id: &str,
        event_id: &str,
        send_updates: &SendUpdates,
    ) -> Result<()> {
        let send_updates_str = send_updates.to_string();
        let mut query = Vec::new();
        if !send_updates_str.is_empty() {
            query.push(("sendUpdates", send_updates_str.as_str()));
        }
        let url = self.build_url(&["calendars", calendar_id, "events", event_id], &query)?;
        let (status, body) = self
            .send_with_retry(Method::DELETE, url, None, RetryMode::Retryable)
            .await?;
        if status.is_success() || status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Ok(());
        }
        Err(GoogleHttpError { status, body }.into())
    }

    pub(crate) fn build_url(&self, segments: &[&str], query: &[(&str, &str)]) -> Result<Url> {
        for segment in segments {
            if segment.is_empty() || *segment == "." || *segment == ".." {
                bail!("Invalid Google Calendar API path segment: {segment:?}");
            }
        }
        let mut url = self.base_url.clone();
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("Google API base URL cannot be a base"))?
            .pop_if_empty()
            .extend(segments.iter().copied());
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }
        Ok(url)
    }

    async fn send_checked(
        &self,
        method: Method,
        url: Url,
        json_body: Option<&[u8]>,
        mode: RetryMode,
    ) -> Result<String> {
        let (status, body) = self.send_with_retry(method, url, json_body, mode).await?;
        if status.is_success() {
            Ok(body)
        } else {
            Err(GoogleHttpError { status, body }.into())
        }
    }

    async fn send_with_retry(
        &self,
        method: Method,
        url: Url,
        json_body: Option<&[u8]>,
        mode: RetryMode,
    ) -> Result<(StatusCode, String)> {
        let mut attempt = 0u32;

        loop {
            let mut req = self
                .client
                .request(method.clone(), url.clone())
                .bearer_auth(&self.access_token);

            if let Some(bytes) = json_body {
                req = req
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(bytes.to_vec());
            }

            let response = req
                .send()
                .await
                .with_context(|| format!("{method} {}", url.path()))?;
            let status = response.status();
            let headers = response.headers().clone();
            let body = response.text().await.unwrap_or_default();

            if !should_retry(status, &body, mode) || attempt >= MAX_RETRIES {
                return Ok((status, body));
            }

            let delay = match parse_retry_after(&headers) {
                Some(d) if d > MAX_RETRY_AFTER => return Ok((status, body)),
                Some(d) => d,
                None => self.backoff_base * (1u32 << attempt),
            };

            attempt += 1;
            tokio::time::sleep(delay).await;
        }
    }
}

fn should_retry(status: StatusCode, body: &str, mode: RetryMode) -> bool {
    if status == StatusCode::TOO_MANY_REQUESTS || is_google_rate_limit_403(status, body) {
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

/// Google Calendar frequently reports quota throttling as HTTP 403 with
/// `reason: "rateLimitExceeded"` or `"userRateLimitExceeded"`.
fn is_google_rate_limit_403(status: StatusCode, body: &str) -> bool {
    if status != StatusCode::FORBIDDEN {
        return false;
    }
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    json.pointer("/error/errors")
        .and_then(Value::as_array)
        .is_some_and(|errors| {
            errors.iter().any(|err| {
                matches!(
                    err.get("reason").and_then(Value::as_str),
                    Some("rateLimitExceeded" | "userRateLimitExceeded")
                )
            })
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    #[test]
    fn build_url_encodes_hash_and_reserved_characters() {
        let api = GoogleApi::new("token");
        let url = api
            .build_url(
                &[
                    "calendars",
                    "en.usa#holiday@group.v.calendar.google.com",
                    "events",
                    "ev/1?x#y",
                ],
                &[("sendUpdates", "all"), ("conferenceDataVersion", "1")],
            )
            .unwrap();

        assert_eq!(
            url.as_str(),
            "https://www.googleapis.com/calendar/v3/calendars/en.usa%23holiday@group.v.calendar.google.com/events/ev%2F1%3Fx%23y?sendUpdates=all&conferenceDataVersion=1"
        );
    }

    #[test]
    fn build_url_rejects_empty_and_traversal_segments() {
        let api = GoogleApi::new("token");
        for bad in ["", ".", ".."] {
            assert!(
                api.build_url(&["calendars", bad, "events"], &[]).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn detects_google_403_rate_limit_reasons() {
        let rate_limit = r#"{"error":{"code":403,"errors":[{"reason":"rateLimitExceeded"}]}}"#;
        let user_rate_limit =
            r#"{"error":{"code":403,"errors":[{"reason":"userRateLimitExceeded"}]}}"#;
        let forbidden = r#"{"error":{"code":403,"errors":[{"reason":"forbidden"}]}}"#;

        assert!(is_google_rate_limit_403(StatusCode::FORBIDDEN, rate_limit));
        assert!(is_google_rate_limit_403(
            StatusCode::FORBIDDEN,
            user_rate_limit
        ));
        assert!(!is_google_rate_limit_403(StatusCode::FORBIDDEN, forbidden));
        assert!(!is_google_rate_limit_403(
            StatusCode::BAD_REQUEST,
            rate_limit
        ));
    }

    #[test]
    fn retry_policy_retries_429_and_403_rate_limit_but_never_post_5xx() {
        let rate_limit_403 = r#"{"error":{"errors":[{"reason":"userRateLimitExceeded"}]}}"#;
        let forbidden_403 = r#"{"error":{"errors":[{"reason":"forbidden"}]}}"#;

        assert!(should_retry(
            StatusCode::TOO_MANY_REQUESTS,
            "",
            RetryMode::RateLimitOnly
        ));
        assert!(should_retry(
            StatusCode::FORBIDDEN,
            rate_limit_403,
            RetryMode::RateLimitOnly
        ));
        assert!(!should_retry(
            StatusCode::FORBIDDEN,
            forbidden_403,
            RetryMode::RateLimitOnly
        ));
        assert!(!should_retry(
            StatusCode::INTERNAL_SERVER_ERROR,
            "",
            RetryMode::RateLimitOnly
        ));
        assert!(!should_retry(
            StatusCode::SERVICE_UNAVAILABLE,
            "",
            RetryMode::RateLimitOnly
        ));

        assert!(should_retry(
            StatusCode::INTERNAL_SERVER_ERROR,
            "",
            RetryMode::Retryable
        ));
        assert!(should_retry(
            StatusCode::SERVICE_UNAVAILABLE,
            "",
            RetryMode::Retryable
        ));
        assert!(!should_retry(
            StatusCode::BAD_REQUEST,
            "",
            RetryMode::Retryable
        ));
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

    type MockResponse = (u16, Vec<(&'static str, &'static str)>, String);

    async fn spawn_mock_server(responses: Vec<MockResponse>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(responses)));

        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let mut reader = BufReader::new(stream);
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                    continue;
                }
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                if content_length > 0 {
                    reader.read_exact(&mut body).await.unwrap();
                }
                seen_clone.lock().await.push(req_line.trim().to_string());

                let (status, extra_headers, resp_body) = queue
                    .lock()
                    .await
                    .pop_front()
                    .unwrap_or((500, vec![], "unexpected request".into()));
                let mut resp = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for (k, v) in extra_headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                resp.push_str(&resp_body);

                let mut stream = reader.into_inner();
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        (format!("http://{addr}/calendar/v3"), seen)
    }

    #[tokio::test]
    async fn retries_google_403_rate_limit_and_returns_time_zone() {
        let rate_limit =
            r#"{"error":{"code":403,"errors":[{"reason":"userRateLimitExceeded"}]}}"#.to_string();
        let ok_page =
            r#"{"timeZone":"Europe/Stockholm","items":[{"id":"e1","iCalUID":"u1@google.com"}]}"#
                .to_string();
        let (base_url, seen) = spawn_mock_server(vec![
            (403, vec![("retry-after-ms", "1")], rate_limit),
            (200, vec![], ok_page),
        ])
        .await;

        let api = GoogleApi::with_base_url_and_backoff(&base_url, "tok", Duration::from_millis(1))
            .unwrap();
        let list = api
            .list_events("en.usa#holiday@group.v.calendar.google.com", "", "")
            .await
            .unwrap();

        assert_eq!(list.time_zone.as_deref(), Some("Europe/Stockholm"));
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].id, "e1");
        let requests = seen.lock().await;
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0].contains("/calendars/en.usa%23holiday@group.v.calendar.google.com/events?")
        );
    }

    #[tokio::test]
    async fn aborts_on_duplicate_next_page_token() {
        let page = r#"{"nextPageToken":"stuck","items":[]}"#.to_string();
        let (base_url, _) =
            spawn_mock_server(vec![(200, vec![], page.clone()), (200, vec![], page)]).await;

        let api = GoogleApi::with_base_url_and_backoff(&base_url, "tok", Duration::from_millis(1))
            .unwrap();
        let err = api.list_events("primary", "", "").await.unwrap_err();
        assert!(err.to_string().contains("duplicate nextPageToken"));
    }

    #[tokio::test]
    async fn post_does_not_retry_on_500() {
        let (base_url, seen) =
            spawn_mock_server(vec![(500, vec![], r#"{"error":"boom"}"#.to_string())]).await;

        let api = GoogleApi::with_base_url_and_backoff(&base_url, "tok", Duration::from_millis(1))
            .unwrap();
        let err = api
            .insert_event("primary", &SendUpdates::None, &serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("500"));
        assert_eq!(seen.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn delete_treats_404_and_410_as_ok_and_errors_on_403_forbidden() {
        let (base_url, _) = spawn_mock_server(vec![
            (404, vec![], String::new()),
            (410, vec![], String::new()),
            (
                403,
                vec![],
                r#"{"error":{"errors":[{"reason":"forbidden"}]}}"#.to_string(),
            ),
        ])
        .await;

        let api = GoogleApi::with_base_url_and_backoff(&base_url, "tok", Duration::from_millis(1))
            .unwrap();
        api.delete_event("primary", "e1", &SendUpdates::None)
            .await
            .unwrap();
        api.delete_event("primary", "e2", &SendUpdates::None)
            .await
            .unwrap();
        assert!(
            api.delete_event("primary", "e3", &SendUpdates::None)
                .await
                .is_err()
        );
    }
}
