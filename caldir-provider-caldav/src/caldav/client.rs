//! CalDAV client helpers using libdav.
//!
//! Provides utilities for creating libdav CalDav clients with basic auth.

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use http::Uri;
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use libdav::CalDavClient;
use libdav::caldav::service_for_url;
use libdav::dav::WebDavClient;
use tower::ServiceBuilder;
use tower_http::{
    auth::AddAuthorization,
    follow_redirect::{
        FollowRedirect, FollowRedirectLayer,
        policy::{Action, Attempt, Policy},
    },
};

const MAX_REDIRECTS: usize = 5;

/// Type alias for the authenticated HTTP client, without redirect following.
type AuthClient = AddAuthorization<
    Client<
        hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>,
        String,
    >,
>;

/// Type alias for the HTTP client with auth and redirect following.
type HttpClient = FollowRedirect<AuthClient, SafeRedirectPolicy>;

/// Type alias for our CalDAV client.
pub type CalDavClient_ = CalDavClient<HttpClient>;

/// Follow up to `MAX_REDIRECTS` redirects only on the same origin or a same-host
/// HTTP -> HTTPS upgrade, so Basic Auth credentials never leak cross-origin or
/// over a plaintext downgrade.
#[derive(Clone, Copy, Debug)]
pub struct SafeRedirectPolicy {
    remaining: usize,
}

impl Default for SafeRedirectPolicy {
    fn default() -> Self {
        Self {
            remaining: MAX_REDIRECTS,
        }
    }
}

impl<E> Policy<String, E> for SafeRedirectPolicy {
    fn redirect(&mut self, attempt: &Attempt<'_>) -> Result<Action, E> {
        if self.remaining == 0 {
            return Ok(Action::Stop);
        }
        if is_safe_redirect(attempt.previous(), attempt.location()) {
            self.remaining -= 1;
            Ok(Action::Follow)
        } else {
            Ok(Action::Stop)
        }
    }

    fn clone_body(&self, body: &String) -> Option<String> {
        Some(body.clone())
    }
}

fn is_safe_redirect(previous: &Uri, location: &Uri) -> bool {
    let Some(prev_scheme) = previous.scheme_str() else {
        return false;
    };
    let Some(next_scheme) = location.scheme_str() else {
        return false;
    };
    let Some(prev_host) = previous.host() else {
        return false;
    };
    let Some(next_host) = location.host() else {
        return false;
    };

    if !prev_host.eq_ignore_ascii_case(next_host) {
        return false;
    }

    let prev_port = effective_port(prev_scheme, previous.port_u16());
    let next_port = effective_port(next_scheme, location.port_u16());

    if prev_scheme.eq_ignore_ascii_case(next_scheme) {
        prev_port.is_some() && prev_port == next_port
    } else {
        // Allow same-host HTTP -> HTTPS upgrade on default ports only.
        prev_scheme.eq_ignore_ascii_case("http")
            && next_scheme.eq_ignore_ascii_case("https")
            && prev_port == Some(80)
            && next_port == Some(443)
    }
}

fn effective_port(scheme: &str, port: Option<u16>) -> Option<u16> {
    if let Some(port) = port {
        return Some(port);
    }
    if scheme.eq_ignore_ascii_case("https") {
        Some(443)
    } else if scheme.eq_ignore_ascii_case("http") {
        Some(80)
    } else {
        None
    }
}

/// Check whether sending credentials to `target_url` is allowed given `origin_url`:
/// either same origin, or an `https://` target (e.g. iCloud's shard hosts).
pub(crate) fn is_trusted_discovered_url(origin_url: &str, target_url: &str) -> bool {
    let (Ok(origin), Ok(target)) = (origin_url.parse::<Uri>(), target_url.parse::<Uri>()) else {
        return false;
    };
    if target
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("https"))
    {
        return true;
    }
    is_safe_redirect(&origin, &target)
}

/// Create a libdav CalDavClient configured with basic auth and safe redirect following.
pub fn create_caldav_client(
    base_url: &str,
    username: &str,
    password: &str,
) -> Result<CalDavClient_> {
    let uri = parse_base_url(base_url)?;

    let client = ServiceBuilder::new()
        .layer(FollowRedirectLayer::with_policy(
            SafeRedirectPolicy::default(),
        ))
        .service(create_auth_client(username, password)?);

    let webdav = WebDavClient::new(uri, client);
    Ok(CalDavClient::new(webdav))
}

/// Resolve a server's CalDAV context path via its well-known URI (RFC 6764).
///
/// Returns `None` when `/.well-known/caldav` does not redirect anywhere.
/// Follows same-origin hops itself; a cross-origin `https://` hop is returned as
/// the context URL, and anything else is refused.
pub async fn find_well_known_context_url(
    base_url: &str,
    username: &str,
    password: &str,
) -> Result<Option<String>> {
    let uri = parse_base_url(base_url)?;
    let service =
        service_for_url(&uri).with_context(|| format!("Invalid base URL: {}", base_url))?;
    let host = uri
        .host()
        .with_context(|| format!("Base URL has no host: {}", base_url))?;
    let authority = match uri.port_u16() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let mut current: Uri = Uri::builder()
        .scheme(service.scheme())
        .authority(authority)
        .path_and_query(service.well_known_path())
        .build()
        .context("Failed to build well-known CalDAV URL")?;

    // Deliberately not the redirect-following client: we validate each hop ourselves.
    let webdav = WebDavClient::new(uri, create_auth_client(username, password)?);

    for hop in 0..MAX_REDIRECTS {
        let request = http::Request::builder()
            .method(http::Method::GET)
            .uri(&current)
            .body(String::new())
            .context("Failed to build well-known CalDAV request")?;
        let (head, _) = webdav
            .request_raw(request)
            .await
            .context("Failed to resolve the well-known CalDAV URL")?;

        if !head.status.is_redirection() {
            return Ok(if hop == 0 {
                None
            } else {
                Some(current.to_string())
            });
        }

        let location = head
            .headers
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .context("Well-known CalDAV redirect missing Location header")?;
        let resolved = resolve_href(&current.to_string(), location);
        let next: Uri = resolved
            .parse()
            .context("Well-known CalDAV redirect returned invalid Location URL")?;
        if is_safe_redirect(&current, &next) {
            current = next;
            continue;
        }
        // Custom domains often point at a hosted server; take an https target as
        // the context without requesting it here.
        if next
            .scheme_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("https"))
        {
            return Ok(Some(next.to_string()));
        }
        anyhow::bail!("Refusing to follow insecure well-known CalDAV redirect");
    }

    anyhow::bail!("Too many redirects resolving well-known CalDAV URL")
}

fn parse_base_url(base_url: &str) -> Result<Uri> {
    base_url
        .parse()
        .with_context(|| format!("Invalid base URL: {}", base_url))
}

fn create_auth_client(username: &str, password: &str) -> Result<AuthClient> {
    let https_connector = build_https_connector()?;

    let http_client = Client::builder(TokioExecutor::new()).build(https_connector);

    Ok(AddAuthorization::basic(http_client, username, password))
}

fn build_https_connector()
-> Result<hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>> {
    // On mobile (iOS/Android), `rustls-native-certs` cannot load OS root stores,
    // so validate against Mozilla's bundled WebPKI roots instead without weakening
    // certificate verification. Desktop builds keep OS native roots so local/enterprise
    // CAs continue to work.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        Ok(build_webpki_https_connector())
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let connector = HttpsConnectorBuilder::new()
            .with_native_roots()
            .context("Failed to load native TLS roots")?
            .https_or_http()
            .enable_http1()
            .build();
        Ok(connector)
    }
}

#[cfg(any(target_os = "ios", target_os = "android", test))]
fn build_webpki_https_connector()
-> hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector> {
    HttpsConnectorBuilder::new()
        .with_webpki_roots()
        .https_or_http()
        .enable_http1()
        .build()
}

/// Resolve a relative or absolute href against a client's base URL.
pub fn absolute_url(client: &CalDavClient_, href: &str) -> String {
    resolve_href(&client.base_url().to_string(), href)
}

/// Resolve an href (relative path or full URL) against a base URL.
pub(crate) fn resolve_href(base_url: &str, href: &str) -> String {
    if let Ok(base) = url::Url::parse(base_url)
        && let Ok(resolved) = base.join(href)
    {
        return resolved.to_string();
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    format!("{}{}", base_url.trim_end_matches('/'), href)
}

/// Build the URL for an event resource, percent-encoding the UID path segment.
pub fn event_url(calendar_url: &str, event_uid: &str) -> String {
    let filename = format!("{event_uid}.ics");
    if let Ok(mut url) = url::Url::parse(calendar_url) {
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.pop_if_empty().push(&filename);
        }
        return url.to_string();
    }
    let base = calendar_url.trim_end_matches('/');
    format!("{base}/{filename}")
}

/// Extract the href path from a full URL.
///
/// Converts "https://server.com/123/calendars/abc/" to "/123/calendars/abc/"
pub fn url_to_href(url: &str) -> String {
    if let Ok(uri) = url.parse::<Uri>() {
        uri.path().to_string()
    } else {
        url.to_string()
    }
}

/// Format a date string as a UTC CalDAV time-range timestamp (`YYYYMMDDTHHMMSSZ`).
///
/// Input: RFC3339 format (e.g., "2025-01-01T00:00:00Z", "2025-01-01T00:00:00+02:00", or "2025-01-01")
/// Output: CalDAV UTC format (e.g., "20250101T000000Z")
pub fn format_caldav_datetime(datetime: &str) -> String {
    format_caldav_datetime_shifted(datetime, Duration::zero())
}

/// Format a date or RFC3339 timestamp shifted by `shift` as a UTC CalDAV timestamp.
pub(crate) fn format_caldav_datetime_shifted(datetime: &str, shift: Duration) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(datetime) {
        return (dt.with_timezone(&Utc) + shift)
            .format("%Y%m%dT%H%M%SZ")
            .to_string();
    }

    if let Ok(date) = NaiveDate::parse_from_str(datetime, "%Y-%m-%d")
        && let Some(midnight) = date.and_hms_opt(0, 0, 0)
    {
        return (midnight.and_utc() + shift)
            .format("%Y%m%dT%H%M%SZ")
            .to_string();
    }

    let cleaned: String = datetime
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'T' || *c == 'Z')
        .collect();

    if cleaned.len() >= 8 {
        if cleaned.contains('T') {
            let base = &cleaned[..cleaned.len().min(15)];
            if base.ends_with('Z') {
                base.to_string()
            } else {
                format!("{base}Z")
            }
        } else {
            format!("{}T000000Z", &cleaned[..8])
        }
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_caldav_datetime_handles_rfc3339_zulu() {
        assert_eq!(
            format_caldav_datetime("2025-06-15T10:30:00Z"),
            "20250615T103000Z"
        );
    }

    #[test]
    fn format_caldav_datetime_converts_positive_offset_to_utc() {
        assert_eq!(
            format_caldav_datetime("2025-06-15T10:30:00+02:00"),
            "20250615T083000Z"
        );
    }

    #[test]
    fn format_caldav_datetime_converts_negative_offset_to_utc() {
        assert_eq!(
            format_caldav_datetime("2025-06-15T10:30:00-05:00"),
            "20250615T153000Z"
        );
    }

    #[test]
    fn format_caldav_datetime_pads_date_only_to_midnight() {
        assert_eq!(format_caldav_datetime("2025-06-15"), "20250615T000000Z");
    }

    #[test]
    fn format_caldav_datetime_shifted_applies_day_padding() {
        assert_eq!(
            format_caldav_datetime_shifted("2025-06-15T00:00:00Z", Duration::days(-1)),
            "20250614T000000Z"
        );
        assert_eq!(
            format_caldav_datetime_shifted("2025-06-15", Duration::days(1)),
            "20250616T000000Z"
        );
    }

    #[test]
    fn event_url_joins_calendar_and_uid() {
        assert_eq!(
            event_url("https://server/dav/cal/1/", "abc123"),
            "https://server/dav/cal/1/abc123.ics"
        );
    }

    #[test]
    fn event_url_handles_trailing_slash() {
        assert_eq!(
            event_url("https://server/dav/cal/1", "x"),
            event_url("https://server/dav/cal/1/", "x")
        );
    }

    #[test]
    fn event_url_percent_encodes_reserved_uid_characters() {
        assert_eq!(
            event_url("https://server/dav/cal/1/", "a/b?c#d%20e f"),
            "https://server/dav/cal/1/a%2Fb%3Fc%23d%2520e%20f.ics"
        );
    }

    #[test]
    fn resolve_href_preserves_cross_host_url() {
        assert_eq!(
            resolve_href(
                "https://caldav.icloud.com/",
                "https://p01-caldav.icloud.com:443/123/calendars/"
            ),
            "https://p01-caldav.icloud.com/123/calendars/"
        );
    }

    #[test]
    fn resolve_href_joins_relative_path() {
        assert_eq!(
            resolve_href("https://caldav.fastmail.com/dav/", "/dav/calendars/jane/"),
            "https://caldav.fastmail.com/dav/calendars/jane/"
        );
    }

    #[test]
    fn safe_redirect_allows_same_origin_and_https_upgrade_only() {
        let https = |s: &str| s.parse::<Uri>().unwrap();
        assert!(is_safe_redirect(
            &https("https://dav.example.com/a"),
            &https("https://dav.example.com/b")
        ));
        assert!(is_safe_redirect(
            &https("https://dav.example.com:443/a"),
            &https("https://dav.example.com/b")
        ));
        assert!(is_safe_redirect(
            &https("http://dav.example.com/a"),
            &https("https://dav.example.com/b")
        ));
        assert!(!is_safe_redirect(
            &https("https://dav.example.com/a"),
            &https("http://dav.example.com/b")
        ));
        assert!(!is_safe_redirect(
            &https("https://dav.example.com/a"),
            &https("https://evil.example.net/b")
        ));
        assert!(!is_safe_redirect(
            &https("https://dav.example.com/a"),
            &https("https://dav.example.com:8443/b")
        ));
    }

    #[test]
    fn url_to_href_strips_scheme_and_host() {
        assert_eq!(
            url_to_href("https://caldav.fastmail.com/dav/calendars/1/"),
            "/dav/calendars/1/"
        );
    }

    #[test]
    fn url_to_href_passes_through_unparseable() {
        assert_eq!(url_to_href("not a url"), "not a url");
    }

    #[test]
    fn webpki_https_connector_initializes_cleanly() {
        let _connector = build_webpki_https_connector();
    }
}
