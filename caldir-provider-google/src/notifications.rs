use caldir_core::Event;
use chrono::{DateTime, Utc};
use google_calendar::types::SendUpdates;

/// Only email guests about events we organize that haven't ended yet.
pub fn send_updates(event: &Event, account_email: &str, calendar_id: &str) -> SendUpdates {
    if should_notify(event, account_email, calendar_id, Utc::now()) {
        SendUpdates::All
    } else {
        SendUpdates::None
    }
}

/// Use `events.import` (private copy) for events organized by someone else,
/// or past events with attendees (since `insert` with `sendUpdates=none` still
/// adds them to Google guests' calendars).
pub fn should_import(event: &Event, account_email: &str, calendar_id: &str) -> bool {
    should_import_at(event, account_email, calendar_id, Utc::now())
}

/// True if someone other than this account or calendar organizes the event.
fn is_organized_by_other(event: &Event, account_email: &str, calendar_id: &str) -> bool {
    event.organizer.is_some()
        && !event.is_organizer(account_email)
        && !event.is_organizer(calendar_id)
}

fn should_notify(
    event: &Event,
    account_email: &str,
    calendar_id: &str,
    now: DateTime<Utc>,
) -> bool {
    !is_organized_by_other(event, account_email, calendar_id) && !event.has_ended(now)
}

fn should_import_at(
    event: &Event,
    account_email: &str,
    calendar_id: &str,
    now: DateTime<Utc>,
) -> bool {
    is_organized_by_other(event, account_email, calendar_id)
        || (event.has_ended(now) && !event.attendees.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use caldir_core::{Attendee, EventTime, Organizer};
    use chrono::TimeZone;

    const ACCOUNT: &str = "me@example.com";
    const PRIMARY: &str = "primary";
    const SECONDARY: &str = "c_team123@group.calendar.google.com";

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap()
    }

    fn event_on(year: i32, organizer: Option<&str>) -> Event {
        let start = Utc.with_ymd_and_hms(year, 6, 1, 15, 0, 0).unwrap();
        let mut event = Event::new("Meeting", EventTime::DateTimeUtc(start));
        event.end = Some(EventTime::DateTimeUtc(start + chrono::Duration::hours(1)));
        event.organizer = organizer.map(Organizer::new);
        event
    }

    #[test]
    fn notifies_for_upcoming_event_we_organize() {
        assert!(should_notify(
            &event_on(2026, Some(ACCOUNT)),
            ACCOUNT,
            PRIMARY,
            now()
        ));
    }

    #[test]
    fn notifies_for_upcoming_event_on_secondary_calendar_we_organize() {
        assert!(should_notify(
            &event_on(2026, Some(SECONDARY)),
            ACCOUNT,
            SECONDARY,
            now()
        ));
    }

    #[test]
    fn notifies_for_upcoming_event_without_organizer() {
        assert!(should_notify(
            &event_on(2026, None),
            ACCOUNT,
            PRIMARY,
            now()
        ));
    }

    #[test]
    fn organizer_match_ignores_case() {
        let event = event_on(2026, Some("Me@Example.com"));

        assert!(should_notify(&event, ACCOUNT, PRIMARY, now()));
    }

    #[test]
    fn does_not_notify_for_past_event() {
        assert!(!should_notify(
            &event_on(2019, Some(ACCOUNT)),
            ACCOUNT,
            PRIMARY,
            now()
        ));
    }

    #[test]
    fn does_not_notify_for_event_organized_by_someone_else() {
        let event = event_on(2026, Some("old-account@work.example"));

        assert!(!should_notify(&event, ACCOUNT, PRIMARY, now()));
    }

    #[test]
    fn does_not_notify_for_event_from_another_secondary_calendar() {
        let event = event_on(2026, Some("c_other@group.calendar.google.com"));

        assert!(!should_notify(&event, ACCOUNT, SECONDARY, now()));
    }

    #[test]
    fn imports_event_organized_by_other() {
        let event = event_on(2026, Some("old-account@work.example"));

        assert!(should_import_at(&event, ACCOUNT, PRIMARY, now()));
    }

    #[test]
    fn imports_past_event_with_attendees() {
        let mut event = event_on(2019, Some(ACCOUNT));
        event.attendees = vec![Attendee::new("guest@example.com")];

        assert!(should_import_at(&event, ACCOUNT, PRIMARY, now()));
    }

    #[test]
    fn does_not_import_past_solo_event() {
        let event = event_on(2019, Some(ACCOUNT));

        assert!(!should_import_at(&event, ACCOUNT, PRIMARY, now()));
    }

    #[test]
    fn does_not_import_upcoming_secondary_calendar_event() {
        let mut event = event_on(2026, Some(SECONDARY));
        event.attendees = vec![Attendee::new("guest@example.com")];

        assert!(!should_import_at(&event, ACCOUNT, SECONDARY, now()));
    }
}
