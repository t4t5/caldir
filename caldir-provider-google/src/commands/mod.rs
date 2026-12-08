pub mod connect;
pub mod create_event;
pub mod delete_event;
pub(crate) mod invite;
pub mod list_calendars;
pub mod list_events;
pub mod update_event;

use anyhow::{Result, bail};
use caldir_core::{Event, Status};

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

/// Convert a PATCH result, falling back to `local` when Google returned a bare
/// cancelled tombstone (no `start` or `iCalUID`) after a skipped PATCH.
pub(crate) async fn convert_patched_event(
    api: &GoogleApi,
    calendar_id: &str,
    google_event: google_calendar::types::Event,
    local: &Event,
) -> Result<Event> {
    if google_event.status == "cancelled"
        && local.status == Status::Cancelled
        && (google_event.start.is_none() || google_event.i_cal_uid.is_empty())
    {
        return Ok(local.clone());
    }
    from_google_with_calendar_tz(api, calendar_id, google_event).await
}

/// Decide whether a PATCH may go ahead when Google reports the event cancelled.
/// `Ok(true)` means skip the PATCH: both sides already agree it is cancelled.
/// With `allow_restore`, a cancelled occurrence of a series may be un-cancelled;
/// a whole deleted event is never revived.
pub(crate) fn skip_patch_for_cancelled(
    remote: &google_calendar::types::Event,
    local: &Event,
    allow_restore: bool,
) -> Result<bool> {
    if remote.status != "cancelled" {
        return Ok(false);
    }
    if local.status == Status::Cancelled {
        return Ok(true);
    }
    if allow_restore && !remote.recurring_event_id.is_empty() {
        return Ok(false);
    }
    bail!(
        "cannot update event {}: it was deleted on Google Calendar",
        remote.id
    )
}
