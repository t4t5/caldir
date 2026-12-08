//! List calendars under a CalDAV calendar home URL.

use anyhow::{Context, Result};
use http::{Method, Request, Uri};
use libdav::dav::make_relative_url;
use libdav::requests::{DavRequest, ParseResponseError};

use crate::caldav::client::resolve_href;
use crate::caldav::{create_caldav_client, url_to_href};

const DAV_NS: &str = "DAV:";
const CALDAV_NS: &str = "urn:ietf:params:xml:ns:caldav";
const APPLE_NS: &str = "http://apple.com/ns/ical/";

/// A raw calendar entry returned by CalDAV discovery.
pub struct RawCalendar {
    /// The href path of the calendar collection.
    pub href: String,
    /// Display name of the calendar.
    pub name: String,
    /// Calendar color in `#RRGGBB` format when provided by the server.
    pub color: Option<String>,
    /// Absolute URL of the calendar.
    pub url: String,
    /// Whether the authenticated user lacks write access to this calendar,
    /// derived from `DAV:current-user-privilege-set`. `None` if the server
    /// did not return a privilege set (assume writable).
    pub read_only: Option<bool>,
}

/// List all VEVENT-capable calendars under a calendar home URL in a single PROPFIND.
pub async fn list_calendars_raw(
    username: &str,
    password: &str,
    calendar_home_url: &str,
) -> Result<Vec<RawCalendar>> {
    let caldav = create_caldav_client(calendar_home_url, username, password)?;

    let calendar_home_uri: http::Uri = calendar_home_url
        .parse()
        .context("Invalid calendar home URL")?;

    let calendars = caldav
        .request(ListCalendarsPropfind::new(
            calendar_home_uri.path(),
            calendar_home_url,
        ))
        .await
        .context("Failed to list calendars")?;

    if calendars.is_empty() {
        anyhow::bail!("No calendars found for this account");
    }

    Ok(calendars)
}

/// Decide whether a calendar is writable from `DAV:current-user-privilege-set`.
fn is_writable_privilege_set(privileges: &[String]) -> bool {
    privileges
        .iter()
        .any(|p| matches!(p.as_str(), "all" | "write" | "write-content" | "bind"))
}

/// Strip `#RRGGBBAA` alpha suffixes to `#RRGGBB`.
pub(crate) fn normalize_calendar_color(color: &str) -> String {
    let trimmed = color.trim();
    if trimmed.len() == 9
        && trimmed.starts_with('#')
        && trimmed[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        trimmed[..7].to_string()
    } else {
        trimmed.to_string()
    }
}

fn fallback_name_from_href(href: &str) -> String {
    let segment = href
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Calendar");
    percent_decode(segment)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn propstat_is_ok(propstat: roxmltree::Node<'_, '_>) -> bool {
    propstat
        .children()
        .find(|n| n.has_tag_name((DAV_NS, "status")))
        .and_then(|n| n.text())
        .and_then(|s| s.split_whitespace().nth(1))
        == Some("200")
}

fn parse_calendars_multistatus(
    xml: &str,
    calendar_home_url: &str,
) -> std::result::Result<Vec<RawCalendar>, ParseResponseError> {
    let doc = roxmltree::Document::parse(xml)?;
    let root = doc.root_element();
    let mut calendars = Vec::new();

    for response in root
        .children()
        .filter(|n| n.has_tag_name((DAV_NS, "response")))
    {
        let Some(raw_href) = response
            .children()
            .find(|n| n.has_tag_name((DAV_NS, "href")))
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let ok_props: Vec<roxmltree::Node<'_, '_>> = response
            .children()
            .filter(|n| n.has_tag_name((DAV_NS, "propstat")) && propstat_is_ok(*n))
            .flat_map(|ps| ps.children().filter(|n| n.has_tag_name((DAV_NS, "prop"))))
            .flat_map(|prop| prop.children().filter(|n| n.is_element()))
            .collect();

        let is_calendar = ok_props.iter().any(|p| {
            p.has_tag_name((DAV_NS, "resourcetype"))
                && p.children()
                    .any(|c| c.has_tag_name((CALDAV_NS, "calendar")))
        });
        if !is_calendar {
            continue;
        }

        // Per RFC 4791 §5.2.3, absent supported-calendar-component-set means all components.
        if let Some(comp_set) = ok_props
            .iter()
            .find(|p| p.has_tag_name((CALDAV_NS, "supported-calendar-component-set")))
        {
            let supports_vevent = comp_set.children().any(|c| {
                c.has_tag_name((CALDAV_NS, "comp"))
                    && c.attribute("name")
                        .is_some_and(|name| name.eq_ignore_ascii_case("VEVENT"))
            });
            if !supports_vevent {
                continue;
            }
        }

        let url = resolve_href(calendar_home_url, raw_href);
        let href = url_to_href(&url);

        let name = ok_props
            .iter()
            .find(|p| p.has_tag_name((DAV_NS, "displayname")))
            .and_then(|p| p.text())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback_name_from_href(&href));

        let color = ok_props
            .iter()
            .find(|p| p.has_tag_name((APPLE_NS, "calendar-color")))
            .and_then(|p| p.text())
            .map(normalize_calendar_color)
            .filter(|s| !s.is_empty());

        let read_only = ok_props
            .iter()
            .find(|p| p.has_tag_name((DAV_NS, "current-user-privilege-set")))
            .map(|set| {
                let privileges: Vec<String> = set
                    .children()
                    .filter(|n| n.has_tag_name((DAV_NS, "privilege")))
                    .flat_map(|p| p.children().filter(|n| n.is_element()))
                    .filter(|n| n.tag_name().namespace() == Some(DAV_NS))
                    .map(|n| n.tag_name().name().to_string())
                    .collect();
                !is_writable_privilege_set(&privileges)
            });

        calendars.push(RawCalendar {
            href,
            name,
            color,
            url,
            read_only,
        });
    }

    Ok(calendars)
}

struct ListCalendarsPropfind<'a> {
    path: &'a str,
    calendar_home_url: &'a str,
}

impl<'a> ListCalendarsPropfind<'a> {
    fn new(path: &'a str, calendar_home_url: &'a str) -> Self {
        Self {
            path,
            calendar_home_url,
        }
    }
}

impl DavRequest for ListCalendarsPropfind<'_> {
    type Response = Vec<RawCalendar>;
    type ParseError = ParseResponseError;
    type Error<E> = libdav::dav::WebDavError<E>;

    fn prepare_request(&self, base_url: Uri) -> std::result::Result<Request<String>, http::Error> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="{DAV_NS}" xmlns:C="{CALDAV_NS}" xmlns:A="{APPLE_NS}"><D:prop><D:resourcetype/><D:displayname/><D:current-user-privilege-set/><C:supported-calendar-component-set/><A:calendar-color/></D:prop></D:propfind>"#
        );

        Request::builder()
            .method(Method::from_bytes(b"PROPFIND")?)
            .uri(make_relative_url(base_url, self.path)?)
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body)
    }

    fn parse_response(
        &self,
        parts: &http::response::Parts,
        body: &[u8],
    ) -> std::result::Result<Self::Response, ParseResponseError> {
        if !parts.status.is_success() {
            return Err(ParseResponseError::BadStatusCode(parts.status));
        }

        let text = std::str::from_utf8(body)?;
        parse_calendars_multistatus(text, self.calendar_home_url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_when_privilege_set_contains_all_write_write_content_or_bind() {
        for priv_name in ["all", "write", "write-content", "bind"] {
            assert!(is_writable_privilege_set(&[
                "read".to_string(),
                priv_name.to_string()
            ]));
        }
    }

    #[test]
    fn not_writable_when_only_read_privileges() {
        assert!(!is_writable_privilege_set(&[
            "read".to_string(),
            "read-current-user-privilege-set".to_string()
        ]));
    }

    #[test]
    fn not_writable_when_privilege_set_empty() {
        assert!(!is_writable_privilege_set(&[]));
    }

    #[test]
    fn parses_single_propfind_filters_vtodo_and_ignores_404_propstats() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:A="http://apple.com/ns/ical/">
  <D:response>
    <D:href>/dav/calendars/user/</D:href>
    <D:propstat>
      <D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/calendars/user/Work%20Calendar/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/><C:calendar/></D:resourcetype>
        <A:calendar-color>#0099FFAA</A:calendar-color>
        <C:supported-calendar-component-set><C:comp name="VEVENT"/></C:supported-calendar-component-set>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
    <D:propstat>
      <D:prop><D:displayname/><D:current-user-privilege-set/></D:prop>
      <D:status>HTTP/1.1 404 Not Found</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/calendars/user/tasks/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/><C:calendar/></D:resourcetype>
        <D:displayname>Tasks</D:displayname>
        <C:supported-calendar-component-set><C:comp name="VTODO"/></C:supported-calendar-component-set>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/calendars/user/holidays/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/><C:calendar/></D:resourcetype>
        <D:displayname>Holidays</D:displayname>
        <D:current-user-privilege-set>
          <D:privilege><D:read/></D:privilege>
        </D:current-user-privilege-set>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>"#;

        let calendars =
            parse_calendars_multistatus(xml, "https://dav.example.com/dav/calendars/user/")
                .unwrap();

        assert_eq!(calendars.len(), 2);

        // Work Calendar: fallback name percent-decoded, color stripped to 6 hex, 404 privilege set -> None.
        assert_eq!(calendars[0].name, "Work Calendar");
        assert_eq!(calendars[0].color.as_deref(), Some("#0099FF"));
        assert_eq!(calendars[0].read_only, None);
        assert_eq!(
            calendars[0].url,
            "https://dav.example.com/dav/calendars/user/Work%20Calendar/"
        );

        // Holidays: no supported-calendar-component-set -> kept; read-only privileges -> Some(true).
        assert_eq!(calendars[1].name, "Holidays");
        assert_eq!(calendars[1].read_only, Some(true));
    }
}
