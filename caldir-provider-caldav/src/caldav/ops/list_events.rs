//! Fetch every logical event in CalDAV resources within a time range.

use anyhow::{Context, Result};
use caldir_core::Event;
use chrono::Duration;

use crate::caldav::client::format_caldav_datetime_shifted;
use crate::caldav::create_caldav_client;

use super::resource::{parse_listed_events, query};

/// Fetch masters and overrides without discarding recurrence components.
pub async fn fetch_events(
    username: &str,
    password: &str,
    calendar_url: &str,
    from: &str,
    to: &str,
) -> Result<Vec<Event>> {
    let caldav = create_caldav_client(calendar_url, username, password)?;
    // Pad by +/- 1 day so servers evaluating floating/all-day times in their own
    // timezone don't drop events near range boundaries.
    let filter = format!(
        r#"<C:time-range start="{}" end="{}"/>"#,
        format_caldav_datetime_shifted(from, Duration::days(-1)),
        format_caldav_datetime_shifted(to, Duration::days(1))
    );
    let mut events = Vec::new();
    for resource in query(&caldav, calendar_url, &filter).await? {
        events.extend(
            parse_listed_events(&resource.data)
                .with_context(|| format!("Invalid CalDAV resource {}", resource.href))?,
        );
    }
    Ok(events)
}
