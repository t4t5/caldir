use std::collections::HashMap;

use chrono::{DateTime, Duration, Local, NaiveDateTime, Utc};
use rrule::{RRuleSet, Tz as RTz};

use crate::Event;
use crate::event::time::{parse_tzid, resolve_local};
use crate::event::{EventTime, Recurrence, RecurrenceId, Status};

const MAX_OCCURRENCES: u16 = 50_000;
const MAX_INTERVAL: u64 = 1_000;

/// Expand a set of events into all occurrences overlapping `[from, to)`.
pub fn expand_in_range(
    events: impl IntoIterator<Item = Event>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<Event> {
    let mut singles: Vec<Event> = Vec::new();
    let mut masters: Vec<Event> = Vec::new();
    let mut overrides: HashMap<String, HashMap<RecurrenceId, Event>> = HashMap::new();

    for event in events {
        if event.recurrence.is_some() {
            masters.push(event);
        } else if let Some(rid) = event.recurrence_id.as_ref() {
            let uid = event.uid.as_str().to_string();
            overrides.entry(uid).or_default().insert(rid.clone(), event);
        } else {
            singles.push(event);
        }
    }

    let mut result: Vec<Event> = Vec::new();

    for event in singles {
        if event.occurs_in_range(from, to) {
            result.push(event);
        }
    }

    for master in &masters {
        let uid_overrides = overrides.remove(master.uid.as_str()).unwrap_or_default();
        result.extend(expand_master(master, from, to, &uid_overrides));
    }

    for (_uid, orphans) in overrides {
        for (_rid, event) in orphans {
            if event.occurs_in_range(from, to) {
                result.push(event);
            }
        }
    }

    result.sort_by_key(|e| e.start.to_utc());

    result
}

pub(crate) fn expand_master(
    master: &Event,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    overrides: &HashMap<RecurrenceId, Event>,
) -> Vec<Event> {
    expand_master_limited(master, from, to, overrides, usize::from(MAX_OCCURRENCES))
}

pub(crate) fn has_master_occurrence_in_range(
    master: &Event,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> bool {
    !expand_master_limited(master, from, to, &HashMap::new(), 1).is_empty()
}

fn expand_master_limited(
    master: &Event,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    overrides: &HashMap<RecurrenceId, Event>,
    max_results: usize,
) -> Vec<Event> {
    let Some(recurrence) = master.recurrence.as_ref() else {
        return Vec::new();
    };

    if is_unsafe_rrule(&recurrence.rrule) {
        return fallback_master(master, from, to);
    }

    let rrule_str = build_rrule_set_string(&master.start, recurrence);
    let Ok(rrule_set) = rrule_str.parse::<RRuleSet>() else {
        return fallback_master(master, from, to);
    };

    let duration = master_duration(master);
    let span = match (&master.start, &master.end) {
        (EventTime::Date(_), None) => Duration::days(1),
        _ => duration.max(Duration::zero()),
    };

    let (after, before) = if is_wall_clock(&master.start) {
        let pad = Duration::days(1);
        let pseudo = |utc: DateTime<Utc>| {
            wall_clock_of(&master.start, &EventTime::DateTimeUtc(utc)).and_utc()
        };
        (pseudo(from) - pad - span, pseudo(to) + pad)
    } else if master.start.is_date() {
        let pad = Duration::days(1);
        (from - pad - span, to + pad)
    } else {
        (from - span, to)
    };

    // `all()` is the only rrule API that applies `after`/`before`; iterating
    // the set directly walks from DTSTART and ignores the range.
    let tz: RTz = Utc.into();
    let dates = rrule_set
        .after(after.with_timezone(&tz))
        .before(before.with_timezone(&tz))
        .all(MAX_OCCURRENCES)
        .dates;

    let mut result: Vec<Event> = Vec::new();
    for occ in dates {
        let occ_time = occurrence_to_event_time(&occ, &master.start);
        let rid = RecurrenceId::from_event_time(occ_time.clone());

        if overrides.contains_key(&rid) {
            continue;
        }

        let instance = synthesize_instance(master, occ_time, duration);
        if !instance.occurs_in_range(from, to) {
            continue;
        }

        result.push(instance);
        if result.len() >= max_results {
            break;
        }
    }

    // Overrides have their own start time (possibly rescheduled outside their original slot)
    // so we range-check them like singles.
    for override_event in overrides.values() {
        if result.len() >= max_results {
            break;
        }
        if override_event.status != Status::Cancelled && override_event.occurs_in_range(from, to) {
            result.push(override_event.clone());
        }
    }

    result
}

fn fallback_master(master: &Event, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<Event> {
    if master.occurs_in_range(from, to) {
        vec![master.clone()]
    } else {
        Vec::new()
    }
}

/// Guard against pathological RRULEs (sub-hourly frequencies or huge intervals).
fn is_unsafe_rrule(rrule: &str) -> bool {
    for part in rrule.split(';') {
        let Some((key, val)) = part.split_once('=') else {
            continue;
        };
        if key.eq_ignore_ascii_case("FREQ")
            && (val.eq_ignore_ascii_case("SECONDLY") || val.eq_ignore_ascii_case("MINUTELY"))
        {
            return true;
        }
        if key.eq_ignore_ascii_case("INTERVAL")
            && val.parse::<u64>().is_ok_and(|n| n > MAX_INTERVAL)
        {
            return true;
        }
    }
    false
}

impl Event {
    /// Synthesize this recurring master's occurrence at `start` (a recurrence
    /// id) as a concrete, non-recurring event — the same shape `expand_*`
    /// produces for a non-overridden instance. Inherits the master's metadata
    /// and shifts the end by the master's duration.
    pub(crate) fn occurrence_at(&self, start: EventTime) -> Event {
        synthesize_instance(self, start, master_duration(self))
    }
}

fn master_duration(master: &Event) -> Duration {
    let start = master.start.to_utc();
    let end = master.end.as_ref().map(|e| e.to_utc()).unwrap_or(start);
    end - start
}

fn synthesize_instance(master: &Event, start: EventTime, duration: Duration) -> Event {
    let end = shift_end_time(&master.start, master.end.as_ref(), &start, duration);

    Event {
        recurrence: None,
        recurrence_id: Some(RecurrenceId::from_event_time(start.clone())),
        start,
        end,
        ..master.clone()
    }
}

fn shift_end_time(
    master_start: &EventTime,
    master_end: Option<&EventTime>,
    instance_start: &EventTime,
    duration: Duration,
) -> Option<EventTime> {
    let master_end = master_end?;

    let shifted = match (master_start, master_end, instance_start) {
        (EventTime::Date(s), EventTime::Date(e), EventTime::Date(new_start)) => {
            let day_diff = (*e - *s).num_days();
            EventTime::Date(*new_start + Duration::days(day_diff))
        }
        (_, _, EventTime::DateTimeUtc(dt)) => EventTime::DateTimeUtc(*dt + duration),
        (_, _, EventTime::DateTimeFloating(dt)) => EventTime::DateTimeFloating(*dt + duration),
        (_, _, EventTime::DateTimeZoned { datetime, tzid }) => {
            let shifted_end = match parse_tzid(tzid) {
                Some(tz) => (resolve_local(*datetime, &tz) + duration).naive_local(),
                None => *datetime + duration,
            };
            EventTime::DateTimeZoned {
                datetime: shifted_end,
                tzid: tzid.clone(),
            }
        }
        // Master is timed but instance came back as a Date — preserve master_end as-is.
        (_, _, EventTime::Date(_)) => master_end.clone(),
    };

    Some(shifted)
}

fn occurrence_to_event_time(occ: &DateTime<RTz>, master_start: &EventTime) -> EventTime {
    match master_start {
        EventTime::Date(_) => EventTime::Date(occ.date_naive()),
        EventTime::DateTimeUtc(_) => EventTime::DateTimeUtc(occ.with_timezone(&Utc)),
        EventTime::DateTimeFloating(_) => EventTime::DateTimeFloating(occ.naive_utc()),
        EventTime::DateTimeZoned { tzid, .. } => EventTime::DateTimeZoned {
            datetime: occ.naive_utc(),
            tzid: tzid.clone(),
        },
    }
}

/// Floating and zoned series expand over bare wall-clock times written as
/// UTC (no DST gaps), since rrule would otherwise resolve TZIDs with its own
/// bundled tz data. The zone is reattached per occurrence.
fn is_wall_clock(start: &EventTime) -> bool {
    matches!(
        start,
        EventTime::DateTimeFloating(_) | EventTime::DateTimeZoned { .. }
    )
}

/// `time` as a wall-clock reading in the zone of a floating or zoned `start`.
fn wall_clock_of(start: &EventTime, time: &EventTime) -> NaiveDateTime {
    match (start, time) {
        (EventTime::DateTimeZoned { tzid, .. }, EventTime::DateTimeZoned { datetime, tzid: t })
            if tzid == t =>
        {
            *datetime
        }
        (EventTime::DateTimeZoned { tzid, .. }, _) => match parse_tzid(tzid) {
            Some(tz) => time.to_local_tz(&tz).naive_local(),
            None => time.to_local_tz(&Local).naive_local(),
        },
        (_, EventTime::DateTimeFloating(datetime)) => *datetime,
        _ => time.to_local_tz(&Local).naive_local(),
    }
}

fn format_wall_clock(datetime: &NaiveDateTime) -> String {
    datetime.format("%Y%m%dT%H%M%SZ").to_string()
}

fn build_rrule_set_string(start: &EventTime, recurrence: &Recurrence) -> String {
    let mut lines = Vec::new();
    lines.push(format_dtstart(start));
    lines.push(format!(
        "RRULE:{}",
        normalize_until(&recurrence.rrule, start)
    ));
    for ex in &recurrence.exdates {
        lines.push(format_exdate_or_rdate("EXDATE", ex, start));
    }
    for rd in &recurrence.rdates {
        lines.push(format_exdate_or_rdate("RDATE", rd, start));
    }
    lines.join("\n")
}

fn format_dtstart(start: &EventTime) -> String {
    match start {
        EventTime::Date(d) => format!("DTSTART;VALUE=DATE:{}", d.format("%Y%m%d")),
        EventTime::DateTimeUtc(dt) => format!("DTSTART:{}", dt.format("%Y%m%dT%H%M%SZ")),
        EventTime::DateTimeFloating(datetime) | EventTime::DateTimeZoned { datetime, .. } => {
            format!("DTSTART:{}", format_wall_clock(datetime))
        }
    }
}

fn format_exdate_or_rdate(name: &str, time: &EventTime, start: &EventTime) -> String {
    match (start, time) {
        (_, EventTime::Date(d)) => format!("{};VALUE=DATE:{}", name, d.format("%Y%m%d")),
        (EventTime::Date(_), _) => {
            format!("{};VALUE=DATE:{}", name, time.to_utc().format("%Y%m%d"))
        }
        (EventTime::DateTimeUtc(_), _) => {
            format!("{}:{}", name, time.to_utc().format("%Y%m%dT%H%M%SZ"))
        }
        _ => format!(
            "{}:{}",
            name,
            format_wall_clock(&wall_clock_of(start, time))
        ),
    }
}

/// The `rrule` crate requires UNTIL to share DTSTART's timezone convention:
/// UTC and wall-clock DTSTART → UNTIL must end with `Z`; date DTSTART → no `Z`.
/// A UTC UNTIL on a wall-clock series is converted to that series' wall clock.
fn normalize_until(rrule: &str, start: &EventTime) -> String {
    rrule
        .split(';')
        .map(|part| {
            let Some(value) = part.strip_prefix("UNTIL=") else {
                return part.to_string();
            };

            match start {
                EventTime::DateTimeFloating(_) | EventTime::DateTimeZoned { .. } => {
                    if let Some(utc) = value
                        .strip_suffix('Z')
                        .and_then(|v| NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok())
                    {
                        let wall = wall_clock_of(start, &EventTime::DateTimeUtc(utc.and_utc()));
                        format!("UNTIL={}", format_wall_clock(&wall))
                    } else if value.ends_with('Z') || !value.contains('T') {
                        format!("UNTIL={}T235959Z", &value[..value.len().min(8)])
                    } else {
                        format!("UNTIL={value}Z")
                    }
                }
                EventTime::DateTimeUtc(_) => {
                    if value.ends_with('Z') {
                        part.to_string()
                    } else if value.contains('T') {
                        format!("UNTIL={value}Z")
                    } else {
                        format!("UNTIL={value}T235959Z")
                    }
                }
                EventTime::Date(_) => {
                    if let Some(stripped) = value.strip_suffix('Z') {
                        format!("UNTIL={stripped}")
                    } else {
                        part.to_string()
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Recurrence, RecurrenceId, Status};
    use chrono::{NaiveDate, TimeZone};
    use pretty_assertions::assert_eq;

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    fn timed_event(summary: &str, start: DateTime<Utc>) -> Event {
        let mut event = Event::new(summary, EventTime::DateTimeUtc(start));
        event.end = Some(EventTime::DateTimeUtc(start + Duration::hours(1)));
        event
    }

    fn recurring(summary: &str, start: DateTime<Utc>, rrule: &str) -> Event {
        let mut event = timed_event(summary, start);
        event.recurrence = Some(Recurrence::new(rrule));
        event
    }

    fn override_for(master: &Event, recurrence_id: EventTime) -> Event {
        let mut event = master.clone();
        event.uid = master.uid.clone();
        event.recurrence = None;
        event.recurrence_id = Some(RecurrenceId::from_event_time(recurrence_id));
        event
    }

    fn starts_at(event: &Event) -> DateTime<Utc> {
        event.start.to_utc()
    }

    #[test]
    fn returns_empty_when_no_events() {
        let from = utc(2026, 1, 1, 0, 0);
        let to = utc(2026, 2, 1, 0, 0);

        let result = expand_in_range(Vec::<Event>::new(), from, to);

        assert!(result.is_empty());
    }

    #[test]
    fn passes_through_single_event_in_range() {
        let event = timed_event("Lunch", utc(2026, 1, 15, 12, 0));
        let from = utc(2026, 1, 15, 0, 0);
        let to = utc(2026, 1, 16, 0, 0);

        let result = expand_in_range(vec![event.clone()], from, to);

        assert_eq!(result, vec![event]);
    }

    #[test]
    fn drops_single_event_outside_range() {
        let event = timed_event("Lunch", utc(2026, 2, 15, 12, 0));
        let from = utc(2026, 1, 1, 0, 0);
        let to = utc(2026, 2, 1, 0, 0);

        let result = expand_in_range(vec![event], from, to);

        assert!(result.is_empty());
    }

    #[test]
    fn expands_daily_recurrence_with_count() {
        let master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=3");
        let from = utc(2026, 1, 1, 0, 0);
        let to = utc(2026, 2, 1, 0, 0);

        let result = expand_in_range(vec![master], from, to);

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![
                utc(2026, 1, 5, 9, 0),
                utc(2026, 1, 6, 9, 0),
                utc(2026, 1, 7, 9, 0),
            ]
        );
    }

    #[test]
    fn expanded_instances_carry_recurrence_id_not_rrule() {
        let master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=2");

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        assert_eq!(result.len(), 2);
        for instance in &result {
            assert!(instance.recurrence.is_none());
            assert!(instance.recurrence_id.is_some());
        }
    }

    #[test]
    fn expanded_instances_preserve_duration() {
        let mut master = Event::new("Workshop", EventTime::DateTimeUtc(utc(2026, 1, 5, 9, 0)));
        master.end = Some(EventTime::DateTimeUtc(utc(2026, 1, 5, 11, 30)));
        master.recurrence = Some(Recurrence::new("FREQ=WEEKLY;COUNT=2"));

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        let ends: Vec<_> = result
            .iter()
            .map(|e| e.end.as_ref().unwrap().to_utc())
            .collect();
        assert_eq!(
            ends,
            vec![utc(2026, 1, 5, 11, 30), utc(2026, 1, 12, 11, 30)]
        );
    }

    #[test]
    fn filters_recurring_instances_to_range() {
        // Daily for a year, but only 3 days fall in the requested range.
        let master = recurring("Standup", utc(2026, 1, 1, 9, 0), "FREQ=DAILY;COUNT=365");
        let from = utc(2026, 6, 1, 0, 0);
        let to = utc(2026, 6, 4, 0, 0);

        let result = expand_in_range(vec![master], from, to);

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![
                utc(2026, 6, 1, 9, 0),
                utc(2026, 6, 2, 9, 0),
                utc(2026, 6, 3, 9, 0),
            ]
        );
    }

    #[test]
    fn rrule_until_bounds_expansion() {
        let mut master = recurring(
            "Daily",
            utc(2026, 1, 1, 9, 0),
            "FREQ=DAILY;UNTIL=20260103T090000Z",
        );

        // make sure normalize_until preserves a Z that's already there
        master.recurrence = Some(Recurrence::new("FREQ=DAILY;UNTIL=20260103T090000Z"));

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 1, 31, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![
                utc(2026, 1, 1, 9, 0),
                utc(2026, 1, 2, 9, 0),
                utc(2026, 1, 3, 9, 0),
            ]
        );
    }

    #[test]
    fn exdate_removes_specific_instance() {
        let mut master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=3");
        master.recurrence = Some(Recurrence {
            rrule: "FREQ=DAILY;COUNT=3".to_string(),
            exdates: vec![EventTime::DateTimeUtc(utc(2026, 1, 6, 9, 0))],
            rdates: vec![],
        });

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(starts, vec![utc(2026, 1, 5, 9, 0), utc(2026, 1, 7, 9, 0)]);
    }

    #[test]
    fn rdate_adds_extra_instance() {
        let mut master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=2");
        master.recurrence = Some(Recurrence {
            rrule: "FREQ=DAILY;COUNT=2".to_string(),
            exdates: vec![],
            rdates: vec![EventTime::DateTimeUtc(utc(2026, 1, 20, 9, 0))],
        });

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![
                utc(2026, 1, 5, 9, 0),
                utc(2026, 1, 6, 9, 0),
                utc(2026, 1, 20, 9, 0),
            ]
        );
    }

    #[test]
    fn recurrence_id_override_replaces_generated_instance() {
        let master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=3");
        let mut override_event =
            override_for(&master, EventTime::DateTimeUtc(utc(2026, 1, 6, 9, 0)));
        override_event.summary = Some("Standup (moved)".to_string());
        override_event.start = EventTime::DateTimeUtc(utc(2026, 1, 6, 14, 0));
        override_event.end = Some(EventTime::DateTimeUtc(utc(2026, 1, 6, 15, 0)));

        let result = expand_in_range(
            vec![master, override_event],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );

        let summaries: Vec<_> = result
            .iter()
            .map(|e| e.summary.as_deref().unwrap())
            .collect();
        assert_eq!(summaries, vec!["Standup", "Standup (moved)", "Standup"]);
        // The overridden instance carries the moved time.
        assert_eq!(starts_at(&result[1]), utc(2026, 1, 6, 14, 0));
    }

    #[test]
    fn recurrence_id_override_matches_generated_instance_across_timezones() {
        let stockholm = NaiveDate::from_ymd_opt(2026, 7, 14)
            .unwrap()
            .and_hms_opt(19, 0, 0)
            .unwrap();

        let london = NaiveDate::from_ymd_opt(2026, 7, 14)
            .unwrap()
            .and_hms_opt(18, 0, 0)
            .unwrap();

        // Master event uses Stockholm timezone:
        let mut master = Event::new(
            "Standup",
            EventTime::DateTimeZoned {
                datetime: stockholm,
                tzid: "Europe/Stockholm".to_string(),
            },
        );
        master.recurrence = Some(Recurrence::new("FREQ=DAILY;COUNT=2"));

        // Override uses London timezone:
        let mut override_event = override_for(
            &master,
            EventTime::DateTimeZoned {
                datetime: london,
                tzid: "Europe/London".to_string(),
            },
        );
        override_event.summary = Some("Standup (moved)".to_string());

        let result = expand_in_range(
            vec![master, override_event],
            utc(2026, 7, 14, 0, 0),
            utc(2026, 7, 16, 0, 0),
        );

        let summaries: Vec<_> = result
            .iter()
            .map(|e| e.summary.as_deref().unwrap())
            .collect();

        // "Standup (moved)" get treated as override of "Standup" instance
        // despite having different timezone
        assert_eq!(summaries, vec!["Standup (moved)", "Standup"]);
    }

    #[test]
    fn moved_override_is_found_by_its_start_date() {
        let master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=3");

        // Override the Jan 6 instance and move it to Jan 20 (recurring-id stays the same):
        let mut moved = override_for(&master, EventTime::DateTimeUtc(utc(2026, 1, 6, 9, 0)));

        moved.start = EventTime::DateTimeUtc(utc(2026, 1, 20, 9, 0));
        moved.end = Some(EventTime::DateTimeUtc(utc(2026, 1, 20, 10, 0)));

        // Find all events for Jan 20:
        let result = expand_in_range(
            vec![master, moved],
            utc(2026, 1, 20, 0, 0),
            utc(2026, 1, 21, 0, 0),
        );

        // The event should be there!
        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(starts, vec![utc(2026, 1, 20, 9, 0)]);
    }

    #[test]
    fn override_moved_out_of_range_is_not_returned_for_its_original_slot() {
        // Jan 6 instance rescheduled to Jan 20; query only covers Jan 6.
        let master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=3");
        let mut moved = override_for(&master, EventTime::DateTimeUtc(utc(2026, 1, 6, 9, 0)));
        moved.start = EventTime::DateTimeUtc(utc(2026, 1, 20, 9, 0));
        moved.end = Some(EventTime::DateTimeUtc(utc(2026, 1, 20, 10, 0)));

        let result = expand_in_range(
            vec![master, moved],
            utc(2026, 1, 6, 0, 0),
            utc(2026, 1, 7, 0, 0),
        );

        assert!(result.is_empty());
    }

    #[test]
    fn cancelled_override_drops_instance() {
        let master = recurring("Standup", utc(2026, 1, 5, 9, 0), "FREQ=DAILY;COUNT=3");
        let mut cancelled = override_for(&master, EventTime::DateTimeUtc(utc(2026, 1, 6, 9, 0)));
        cancelled.status = Status::Cancelled;

        let result = expand_in_range(
            vec![master, cancelled],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(starts, vec![utc(2026, 1, 5, 9, 0), utc(2026, 1, 7, 9, 0)]);
    }

    #[test]
    fn orphan_override_passes_through_if_in_range() {
        // Override with no master in the input.
        let mut event = timed_event("Adhoc instance", utc(2026, 1, 15, 10, 0));
        event.recurrence_id = Some(RecurrenceId::from_event_time(EventTime::DateTimeUtc(utc(
            2026, 1, 15, 10, 0,
        ))));

        let result = expand_in_range(
            vec![event.clone()],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );

        assert_eq!(result, vec![event]);
    }

    #[test]
    fn unparseable_rrule_falls_back_to_single_master_in_range() {
        let mut master = timed_event("Broken", utc(2026, 1, 15, 9, 0));
        master.recurrence = Some(Recurrence::new("THIS-IS-NOT-A-VALID-RRULE"));

        let result = expand_in_range(
            vec![master.clone()],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );

        assert_eq!(result, vec![master]);
    }

    #[test]
    fn unparseable_rrule_returns_nothing_when_master_out_of_range() {
        let mut master = timed_event("Broken", utc(2026, 6, 15, 9, 0));
        master.recurrence = Some(Recurrence::new("garbage"));

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        assert!(result.is_empty());
    }

    #[test]
    fn sorts_mixed_events_by_start_time() {
        let single_late = timed_event("Single late", utc(2026, 1, 20, 9, 0));
        let single_early = timed_event("Single early", utc(2026, 1, 2, 9, 0));
        let master = recurring("Recurring", utc(2026, 1, 10, 9, 0), "FREQ=DAILY;COUNT=2");

        let result = expand_in_range(
            vec![single_late, single_early, master],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![
                utc(2026, 1, 2, 9, 0),
                utc(2026, 1, 10, 9, 0),
                utc(2026, 1, 11, 9, 0),
                utc(2026, 1, 20, 9, 0),
            ]
        );
    }

    #[test]
    fn expands_zoned_recurring_event() {
        let datetime = NaiveDate::from_ymd_opt(2026, 1, 5)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap();
        let mut master = Event::new(
            "Standup",
            EventTime::DateTimeZoned {
                datetime,
                tzid: "Europe/Stockholm".to_string(),
            },
        );
        master.end = Some(EventTime::DateTimeZoned {
            datetime: datetime + Duration::minutes(30),
            tzid: "Europe/Stockholm".to_string(),
        });
        master.recurrence = Some(Recurrence::new("FREQ=DAILY;COUNT=2"));

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        assert_eq!(result.len(), 2);
        for instance in &result {
            assert!(matches!(
                instance.start,
                EventTime::DateTimeZoned { ref tzid, .. } if tzid == "Europe/Stockholm"
            ));
        }
        // Stockholm is UTC+1 in January, so 09:00 local = 08:00 UTC.
        assert_eq!(starts_at(&result[0]), utc(2026, 1, 5, 8, 0));
        assert_eq!(starts_at(&result[1]), utc(2026, 1, 6, 8, 0));
    }

    #[test]
    fn all_day_recurring_event_keeps_date_variant() {
        let mut master = Event::new(
            "Holiday",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()),
        );
        master.recurrence = Some(Recurrence::new("FREQ=WEEKLY;COUNT=2"));

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        let dates: Vec<_> = result
            .iter()
            .filter_map(|e| match e.start {
                EventTime::Date(d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(
            dates,
            vec![
                NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
                NaiveDate::from_ymd_opt(2026, 1, 12).unwrap(),
            ]
        );
    }

    #[test]
    fn all_day_exdate_removes_specific_instance() {
        // Regression: an all-day series emits `EXDATE;VALUE=DATE:...`, which
        // rrule 0.14 reinterprets as a DATE-TIME (logging a WARN). This asserts
        // the excluded all-day instance is actually dropped despite that fallback.
        let mut master = Event::new(
            "Holiday",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()),
        );
        master.recurrence = Some(Recurrence {
            rrule: "FREQ=WEEKLY;COUNT=3".to_string(),
            exdates: vec![EventTime::Date(
                NaiveDate::from_ymd_opt(2026, 1, 12).unwrap(),
            )],
            rdates: vec![],
        });

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        let dates: Vec<_> = result
            .iter()
            .filter_map(|e| match e.start {
                EventTime::Date(d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(
            dates,
            vec![
                NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
                NaiveDate::from_ymd_opt(2026, 1, 19).unwrap(),
            ]
        );
    }

    #[test]
    fn master_without_rrule_treated_as_single() {
        // Defensive: shouldn't happen in practice, but if we get a master with
        // an empty Recurrence we shouldn't crash — it just yields no instances.
        let event = timed_event("Plain", utc(2026, 1, 15, 9, 0));

        let result = expand_in_range(
            vec![event.clone()],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );

        assert_eq!(result, vec![event]);
    }

    #[test]
    fn expands_recurring_event_parsed_from_windows_tzid_ics() {
        // rrule rejects non-IANA TZIDs, so Windows zone names in DTSTART
        // would silently collapse expansion to zero (or one) instances.
        let ics = "BEGIN:VCALENDAR\r\n\
                   VERSION:2.0\r\n\
                   BEGIN:VEVENT\r\n\
                   UID:windows-tzid-regression@caldir\r\n\
                   SUMMARY:Daily standup from Outlook\r\n\
                   DTSTART;TZID=E. South America Standard Time:20260601T090000\r\n\
                   DTEND;TZID=E. South America Standard Time:20260601T093000\r\n\
                   RRULE:FREQ=DAILY;COUNT=3\r\n\
                   END:VEVENT\r\n\
                   END:VCALENDAR\r\n";

        let master = Event::parse_single_ics(ics);

        match &master.start {
            EventTime::DateTimeZoned { tzid, .. } => assert_eq!(tzid, "America/Sao_Paulo"),
            other => panic!("expected DateTimeZoned start, got {other:?}"),
        }

        let result = expand_in_range(vec![master], utc(2026, 6, 1, 0, 0), utc(2026, 6, 5, 0, 0));

        // São Paulo is UTC-3 (no DST), so 09:00 local = 12:00 UTC.
        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![
                utc(2026, 6, 1, 12, 0),
                utc(2026, 6, 2, 12, 0),
                utc(2026, 6, 3, 12, 0),
            ]
        );
    }

    fn zoned_at(tzid: &str, y: i32, m: u32, d: u32, h: u32) -> EventTime {
        EventTime::DateTimeZoned {
            datetime: NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, 0, 0)
                .unwrap(),
            tzid: tzid.to_string(),
        }
    }

    #[test]
    fn zoned_recurrence_keeps_wall_clock_across_dst() {
        let mut master = Event::new("Standup", zoned_at("Europe/Stockholm", 2026, 3, 28, 9));
        master.recurrence = Some(Recurrence::new("FREQ=DAILY;COUNT=2"));

        let result = expand_in_range(vec![master], utc(2026, 3, 1, 0, 0), utc(2026, 4, 1, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(starts, vec![utc(2026, 3, 28, 8, 0), utc(2026, 3, 29, 7, 0)]);
    }

    #[test]
    fn zoned_recurrence_uses_current_tz_rules() {
        // BC stays on UTC-7 from 2026-11-01 (tzdata 2026c+)
        let mut master = Event::new("Dinner", zoned_at("America/Vancouver", 2026, 10, 25, 18));
        master.recurrence = Some(Recurrence::new("FREQ=WEEKLY;COUNT=2"));

        let result = expand_in_range(vec![master], utc(2026, 10, 1, 0, 0), utc(2026, 12, 1, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![utc(2026, 10, 26, 1, 0), utc(2026, 11, 2, 1, 0)]
        );
    }

    #[test]
    fn zoned_recurrence_filters_to_exact_range() {
        let mut master = Event::new("Standup", zoned_at("Asia/Tokyo", 2026, 1, 1, 9));
        master.recurrence = Some(Recurrence::new("FREQ=DAILY;COUNT=10"));

        // 09:00 JST = 00:00 UTC; range is half-open [from, to)
        let result = expand_in_range(vec![master], utc(2026, 1, 3, 0, 0), utc(2026, 1, 5, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(starts, vec![utc(2026, 1, 3, 0, 0), utc(2026, 1, 4, 0, 0)]);
    }

    #[test]
    fn expands_more_than_366_daily_occurrences() {
        // Sync window is ±365 days (730 days); a daily series must not truncate at 366.
        let master = recurring("Standup", utc(2026, 1, 1, 9, 0), "FREQ=DAILY");
        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2028, 1, 1, 0, 0));

        assert_eq!(result.len(), 730);
    }

    #[test]
    fn expands_long_running_series_from_the_range_not_from_dtstart() {
        // ~70k hourly occurrences precede the range; counting from DTSTART would exhaust the cap.
        let master = recurring("Ping", utc(2018, 1, 1, 0, 0), "FREQ=HOURLY");
        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 1, 2, 0, 0));

        assert_eq!(result.len(), 24);
        assert_eq!(starts_at(&result[0]), utc(2026, 1, 1, 0, 0));
    }

    #[test]
    fn includes_recurring_occurrence_starting_before_range_and_overlapping_from() {
        // 3-day event starting Jan 1 overlaps [Jan 2, Jan 3).
        let mut master = Event::new("Conference", EventTime::DateTimeUtc(utc(2026, 1, 1, 9, 0)));
        master.end = Some(EventTime::DateTimeUtc(utc(2026, 1, 4, 9, 0)));
        master.recurrence = Some(Recurrence::new("FREQ=MONTHLY;COUNT=2"));

        let result = expand_in_range(vec![master], utc(2026, 1, 2, 0, 0), utc(2026, 1, 3, 0, 0));

        assert_eq!(result.len(), 1);
        assert_eq!(starts_at(&result[0]), utc(2026, 1, 1, 9, 0));
    }

    #[test]
    fn zoned_recurrence_preserves_elapsed_duration_across_dst_transition() {
        // Weekly 2-hour event at 01:00 Europe/Stockholm.
        // On 2026-03-29 (spring forward 02:00 -> 03:00), 01:00 CET + 2h = 04:00 CEST.
        let mut master = Event::new("Maintenance", zoned_at("Europe/Stockholm", 2026, 3, 22, 1));
        master.end = Some(zoned_at("Europe/Stockholm", 2026, 3, 22, 3));
        master.recurrence = Some(Recurrence::new("FREQ=WEEKLY;COUNT=2"));

        let result = expand_in_range(vec![master], utc(2026, 3, 20, 0, 0), utc(2026, 4, 1, 0, 0));

        assert_eq!(result.len(), 2);
        assert_eq!(
            result[1].end,
            Some(zoned_at("Europe/Stockholm", 2026, 3, 29, 4))
        );
    }

    #[test]
    fn guards_against_pathological_rrule_frequencies_and_intervals() {
        let secondly = recurring("Spam", utc(2026, 1, 15, 9, 0), "FREQ=SECONDLY");
        let res = expand_in_range(
            vec![secondly.clone()],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );
        assert_eq!(res, vec![secondly]);

        let huge_interval = recurring("Sparse", utc(2026, 1, 15, 9, 0), "FREQ=DAILY;INTERVAL=5000");
        let res = expand_in_range(
            vec![huge_interval.clone()],
            utc(2026, 1, 1, 0, 0),
            utc(2026, 2, 1, 0, 0),
        );
        assert_eq!(res, vec![huge_interval]);
    }

    #[test]
    fn zoned_recurrence_converts_utc_until_to_wall_clock() {
        let mut master = Event::new("Standup", zoned_at("Europe/Stockholm", 2026, 1, 5, 9));
        master.recurrence = Some(Recurrence::new("FREQ=DAILY;UNTIL=20260107T080000Z"));

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(
            starts,
            vec![
                utc(2026, 1, 5, 8, 0),
                utc(2026, 1, 6, 8, 0),
                utc(2026, 1, 7, 8, 0)
            ]
        );
    }

    #[test]
    fn zoned_recurrence_honours_exdates_in_other_zones() {
        let mut master = Event::new("Standup", zoned_at("Europe/Stockholm", 2026, 1, 5, 9));
        master.recurrence = Some(Recurrence {
            rrule: "FREQ=DAILY;COUNT=4".to_string(),
            exdates: vec![
                EventTime::DateTimeUtc(utc(2026, 1, 6, 8, 0)),
                zoned_at("Europe/London", 2026, 1, 7, 8),
            ],
            rdates: vec![],
        });

        let result = expand_in_range(vec![master], utc(2026, 1, 1, 0, 0), utc(2026, 2, 1, 0, 0));

        let starts: Vec<_> = result.iter().map(starts_at).collect();
        assert_eq!(starts, vec![utc(2026, 1, 5, 8, 0), utc(2026, 1, 8, 8, 0)]);
    }
}
