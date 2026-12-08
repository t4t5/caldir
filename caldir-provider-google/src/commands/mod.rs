pub mod connect;
pub mod create_event;
pub mod delete_event;
pub(crate) mod invite;
pub mod list_calendars;
pub mod list_events;
pub mod update_event;

use anyhow::Result;
use caldir_core::Event;

use crate::google_api::GoogleApi;
use crate::google_event::{FromGoogle, needs_calendar_zone};

/// Convert a single Google event response, looking up the calendar's default
/// timezone only when Google omitted `timeZone` on a timed field.
pub(crate) async fn from_google_with_calendar_tz(
    api: &GoogleApi,
    calendar_id: &str,
    google_event: google_calendar::types::Event,
) -> Result<Event> {
    let calendar_tz = if needs_calendar_zone(&google_event) {
        api.get_calendar_time_zone(calendar_id).await.ok().flatten()
    } else {
        None
    };
    Event::from_google_with_tz(google_event, calendar_tz.as_deref())
}
