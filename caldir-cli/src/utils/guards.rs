use caldir_core::{CalendarDiff, EventChange};
use owo_colors::OwoColorize;

/// Number of pending deletions that triggers the safeguard.
const MASS_DELETE_THRESHOLD: usize = 10;

/// Number of pending creations that triggers the safeguard.
const MASS_CREATE_THRESHOLD: usize = 10;

/// Refuses a push that would create or delete a large number of remote events.
/// Prints a warning and returns `false` when blocked; callers should skip
/// pushing the calendar in that case.
pub fn allow_push(diff: &CalendarDiff, force: bool) -> bool {
    if force {
        return true;
    }

    let warnings = mass_push_warnings(diff.outgoing());
    if warnings.is_empty() {
        return true;
    }

    for warning in warnings {
        println!("   {}", warning.red());
    }
    false
}

fn mass_push_warnings(outgoing: &[EventChange]) -> Vec<String> {
    let mut warnings = Vec::new();

    let delete_count = outgoing
        .iter()
        .filter(|c| matches!(c, EventChange::Delete(_)))
        .count();
    if delete_count >= MASS_DELETE_THRESHOLD {
        warnings.push(format!(
            "You are about to delete {delete_count} events! If you're sure, re-run with --force. Otherwise, run \"caldir discard\" to restore from remote."
        ));
    }

    let mut create_count = 0;
    let mut create_with_attendees = 0;
    for change in outgoing {
        if let EventChange::Create(event) = change {
            create_count += 1;
            if !event.attendees.is_empty() {
                create_with_attendees += 1;
            }
        }
    }

    if create_count >= MASS_CREATE_THRESHOLD {
        if create_with_attendees > 0 {
            warnings.push(format!(
                "You are about to create {create_count} events ({create_with_attendees} with attendees, which may send invitations)! If you're sure, re-run with --force. Otherwise, run \"caldir discard\" to undo local changes."
            ));
        } else {
            warnings.push(format!(
                "You are about to create {create_count} events! If you're sure, re-run with --force. Otherwise, run \"caldir discard\" to undo local changes."
            ));
        }
    }

    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use caldir_core::{Attendee, Event, EventTime};
    use chrono::NaiveDate;

    fn sample_event(with_attendee: bool) -> Event {
        let mut event = Event::new(
            "Event",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 6, 1).unwrap()),
        );
        if with_attendee {
            event.attendees = vec![Attendee::new("guest@example.com")];
        }
        event
    }

    #[test]
    fn allows_below_threshold() {
        let outgoing: Vec<_> = (0..9)
            .map(|_| EventChange::Create(sample_event(true)))
            .chain((0..9).map(|_| EventChange::Delete(sample_event(false))))
            .collect();

        assert!(mass_push_warnings(&outgoing).is_empty());
    }

    #[test]
    fn warns_on_mass_delete() {
        let outgoing: Vec<_> = (0..10)
            .map(|_| EventChange::Delete(sample_event(false)))
            .collect();

        let warnings = mass_push_warnings(&outgoing);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("delete 10 events"));
    }

    #[test]
    fn warns_on_mass_create_without_attendees() {
        let outgoing: Vec<_> = (0..12)
            .map(|_| EventChange::Create(sample_event(false)))
            .collect();

        let warnings = mass_push_warnings(&outgoing);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("create 12 events!"));
        assert!(!warnings[0].contains("attendees"));
    }

    #[test]
    fn warns_on_mass_create_with_attendees() {
        let outgoing: Vec<_> = (0..10)
            .map(|i| EventChange::Create(sample_event(i < 3)))
            .collect();

        let warnings = mass_push_warnings(&outgoing);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("create 10 events (3 with attendees"));
    }

    #[test]
    fn warns_on_both_mass_delete_and_mass_create() {
        let outgoing: Vec<_> = (0..10)
            .map(|_| EventChange::Delete(sample_event(false)))
            .chain((0..10).map(|_| EventChange::Create(sample_event(false))))
            .collect();

        let warnings = mass_push_warnings(&outgoing);
        assert_eq!(warnings.len(), 2);
    }
}
