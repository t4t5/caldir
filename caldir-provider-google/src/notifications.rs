use caldir_core::Event;
use chrono::{DateTime, Utc};
use google_calendar::types::SendUpdates;

/// Only email guests about events we organize that haven't ended yet.
pub fn send_updates(event: &Event, account_email: &str) -> SendUpdates {
    if should_notify(event, account_email, Utc::now()) {
        SendUpdates::All
    } else {
        SendUpdates::None
    }
}

/// True if someone other than the account organizes the event.
pub fn is_organized_by_other(event: &Event, account_email: &str) -> bool {
    event.organizer.is_some() && !event.is_organizer(account_email)
}

fn should_notify(event: &Event, account_email: &str, now: DateTime<Utc>) -> bool {
    !is_organized_by_other(event, account_email) && !event.has_ended(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use caldir_core::{EventTime, Organizer};
    use chrono::TimeZone;

    const ACCOUNT: &str = "me@example.com";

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
            now()
        ));
    }

    #[test]
    fn notifies_for_upcoming_event_without_organizer() {
        assert!(should_notify(&event_on(2026, None), ACCOUNT, now()));
    }

    #[test]
    fn organizer_match_ignores_case() {
        let event = event_on(2026, Some("Me@Example.com"));

        assert!(should_notify(&event, ACCOUNT, now()));
    }

    #[test]
    fn does_not_notify_for_past_event() {
        assert!(!should_notify(
            &event_on(2019, Some(ACCOUNT)),
            ACCOUNT,
            now()
        ));
    }

    #[test]
    fn does_not_notify_for_event_organized_by_someone_else() {
        let event = event_on(2026, Some("old-account@work.example"));

        assert!(!should_notify(&event, ACCOUNT, now()));
    }
}
