//! Convert caldir Event to a Microsoft Graph event.

use caldir_core::{Availability, Event, EventTime, ParticipationStatus, Visibility, tz_normalize};
use chrono::{Datelike, Duration, NaiveDateTime, NaiveTime, TimeZone, Utc, Weekday};

use crate::constants::HTML_DESC_PROPERTY;
use crate::graph_api::types::{
    DateTimeTimeZone, EmailAddress, GraphAttendee, GraphBody, GraphEvent, GraphLocation,
    PatternedRecurrence, RecurrencePattern, RecurrenceRange, ResponseStatus,
};
use crate::outlook_event::from_outlook::html_to_plaintext;

pub fn to_outlook(event: &Event) -> GraphEvent {
    let body = build_body(event);

    let location = Some(GraphLocation {
        display_name: event.location.clone().unwrap_or_default(),
    });

    let show_as = match event.availability {
        Availability::Free => "free",
        Availability::Busy => "busy",
    }
    .to_string();

    // None → empty (Graph keeps its current sensitivity, e.g. "personal").
    // Some(Public) → "normal", Graph's nearest equivalent (no "public" value).
    let sensitivity = match event.visibility {
        None => String::new(),
        Some(Visibility::Public) => "normal".to_string(),
        Some(Visibility::Private) => "private".to_string(),
        Some(Visibility::Confidential) => "confidential".to_string(),
    };

    let (reminder_minutes, is_reminder_on) = match event
        .reminders
        .iter()
        .max_by_key(|r| r.minutes_before_start)
    {
        Some(r) => (r.minutes_before_start, true),
        None => (0, false),
    };

    let attendees = event
        .attendees
        .iter()
        .map(|a| GraphAttendee {
            email_address: EmailAddress {
                name: a.name.clone().unwrap_or_default(),
                address: a.email.clone(),
            },
            status: Some(ResponseStatus {
                response: a
                    .status
                    .map(participation_status_to_outlook)
                    .unwrap_or("none")
                    .to_string(),
            }),
            attendee_type: "required".to_string(),
        })
        .collect();

    let recurrence = event
        .recurrence
        .as_ref()
        .and_then(|rec| rrule_to_outlook(&rec.rrule, &event.start));

    GraphEvent {
        id: String::new(),
        i_cal_uid: String::new(),
        subject: Some(event.summary.clone().unwrap_or_default()),
        body,
        start: Some(event_time_to_graph(&event.start)),
        end: event.end.as_ref().map(event_time_to_graph),
        location,
        original_start_time_zone: None,
        original_end_time_zone: None,
        is_all_day: event.start.is_date(),
        is_cancelled: false,
        recurrence,
        attendees,
        organizer: None,
        reminder_minutes_before_start: reminder_minutes,
        is_reminder_on,
        show_as,
        sensitivity,
        last_modified_date_time: None,
        online_meeting: None,
        original_start: None,
        response_status: None,
        event_type: String::new(),
        series_master_id: None,
        cancelled_occurrences: Vec::new(),
    }
}

/// Pick the right body for Graph: HTML when we have an X-ALT-DESC that still
/// matches DESCRIPTION (faithful round-trip of an Outlook event we pulled),
/// otherwise plain text — so a local edit to DESCRIPTION wins over the stale
/// HTML and the user's intent reaches Outlook.
fn build_body(event: &Event) -> Option<GraphBody> {
    let html = event.x_property(HTML_DESC_PROPERTY);

    match (html, event.description.as_deref()) {
        (Some(html), Some(desc)) if html_to_plaintext(html) == desc => Some(GraphBody {
            content: html.to_string(),
            content_type: "html".to_string(),
        }),
        (Some(html), None) if html_to_plaintext(html).is_empty() => Some(GraphBody {
            content: html.to_string(),
            content_type: "html".to_string(),
        }),
        (_, Some(desc)) => Some(GraphBody {
            content: desc.to_string(),
            content_type: "text".to_string(),
        }),
        (_, None) => Some(GraphBody {
            content: String::new(),
            content_type: "text".to_string(),
        }),
    }
}

fn event_time_to_graph(time: &EventTime) -> DateTimeTimeZone {
    match time {
        EventTime::Date(d) => DateTimeTimeZone {
            date_time: format!("{}T00:00:00.0000000", d),
            time_zone: "UTC".to_string(),
        },
        EventTime::DateTimeUtc(dt) => DateTimeTimeZone {
            date_time: dt.format("%Y-%m-%dT%H:%M:%S.0000000").to_string(),
            time_zone: "UTC".to_string(),
        },
        EventTime::DateTimeFloating(dt) => DateTimeTimeZone {
            date_time: dt.format("%Y-%m-%dT%H:%M:%S.0000000").to_string(),
            time_zone: "UTC".to_string(),
        },
        EventTime::DateTimeZoned { datetime, tzid } => DateTimeTimeZone {
            date_time: datetime.format("%Y-%m-%dT%H:%M:%S.0000000").to_string(),
            // Graph expects Windows names; pass IANA through if no mapping.
            time_zone: tz_normalize::from_iana(tzid)
                .map(String::from)
                .unwrap_or_else(|| tzid.clone()),
        },
    }
}

fn participation_status_to_outlook(status: ParticipationStatus) -> &'static str {
    match status {
        ParticipationStatus::Accepted => "accepted",
        ParticipationStatus::Declined => "declined",
        ParticipationStatus::Tentative => "tentativelyAccepted",
        ParticipationStatus::NeedsAction => "none",
    }
}

/// Build a `PatternedRecurrence` from an RRULE string, picking the variant
/// whose required fields match the FREQ. Each variant only carries the fields
/// its pattern type uses, so unrelated fields can't leak into the request.
fn rrule_to_outlook(rrule: &str, start: &EventTime) -> Option<PatternedRecurrence> {
    let mut freq = "";
    let mut interval = 1i32;
    let mut byday: Vec<&str> = Vec::new();
    let mut bymonthday: Vec<i32> = Vec::new();
    let mut bymonth = 0i32;
    let mut bysetpos: Option<&str> = None;
    let mut wkst: Option<&str> = None;
    let mut until = String::new();
    let mut count = 0i32;

    for part in rrule.split(';') {
        let (key, value) = part.split_once('=')?;
        match key {
            "FREQ" => freq = value,
            "INTERVAL" => interval = value.parse().unwrap_or(1),
            "BYDAY" => byday = value.split(',').collect(),
            "BYMONTHDAY" => {
                bymonthday = value
                    .split(',')
                    .filter_map(|v| v.trim().parse::<i32>().ok())
                    .collect();
            }
            "BYMONTH" => bymonth = value.parse().unwrap_or(0),
            "BYSETPOS" => bysetpos = Some(value.trim()),
            "WKST" => wkst = Some(value.trim()),
            "UNTIL" => until = value.to_string(),
            "COUNT" => count = value.parse().unwrap_or(0),
            _ => {}
        }
    }

    let pattern = match freq {
        "DAILY" => RecurrencePattern::Daily { interval },
        "WEEKLY" => {
            let mut days_of_week: Vec<String> = byday
                .iter()
                .filter_map(|d| {
                    rrule_day_to_outlook(
                        d.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-'),
                    )
                })
                .map(String::from)
                .collect();
            if days_of_week.is_empty() {
                days_of_week.push(extract_weekday(start).to_string());
            }
            let first_day_of_week = wkst
                .and_then(rrule_day_to_outlook)
                .unwrap_or("monday")
                .to_string();
            RecurrencePattern::Weekly {
                interval,
                days_of_week,
                first_day_of_week,
            }
        }
        "MONTHLY" if !byday.is_empty() => {
            let (index, days_of_week) = parse_relative_byday(&byday, bysetpos);
            RecurrencePattern::RelativeMonthly {
                interval,
                days_of_week,
                index: index.to_string(),
            }
        }
        "MONTHLY" => RecurrencePattern::AbsoluteMonthly {
            interval,
            day_of_month: resolve_day_of_month(&bymonthday, bysetpos, start),
        },
        "YEARLY" if !byday.is_empty() => {
            let (index, days_of_week) = parse_relative_byday(&byday, bysetpos);
            RecurrencePattern::RelativeYearly {
                interval,
                days_of_week,
                index: index.to_string(),
                month: if bymonth > 0 {
                    bymonth
                } else {
                    extract_month(start)
                },
            }
        }
        "YEARLY" => RecurrencePattern::AbsoluteYearly {
            interval,
            day_of_month: resolve_day_of_month(&bymonthday, bysetpos, start),
            month: if bymonth > 0 {
                bymonth
            } else {
                extract_month(start)
            },
        },
        _ => return None,
    };

    let start_date = match start {
        EventTime::Date(d) => d.format("%Y-%m-%d").to_string(),
        EventTime::DateTimeUtc(dt) => dt.format("%Y-%m-%d").to_string(),
        EventTime::DateTimeFloating(dt) => dt.format("%Y-%m-%d").to_string(),
        EventTime::DateTimeZoned { datetime, .. } => datetime.format("%Y-%m-%d").to_string(),
    };
    let recurrence_time_zone = Some(event_time_to_graph(start).time_zone);

    let range = if !until.is_empty() {
        let end_date = until_to_end_date(&until, start)?;
        RecurrenceRange::EndDate {
            start_date,
            end_date,
            recurrence_time_zone,
        }
    } else if count > 0 {
        RecurrenceRange::Numbered {
            start_date,
            number_of_occurrences: count,
            recurrence_time_zone,
        }
    } else {
        RecurrenceRange::NoEnd {
            start_date,
            recurrence_time_zone,
        }
    };

    Some(PatternedRecurrence { pattern, range })
}

/// Convert an RRULE `UNTIL` value to a Graph `endDate` string ("YYYY-MM-DD").
///
/// Graph's `recurrenceRange.endDate` is day-level and inclusive, interpreted
/// in the event's start timezone. RFC 5545 `UNTIL` is an inclusive datetime,
/// often produced as `split_start - 1s` when truncating a series. Naively
/// taking the date portion of UNTIL keeps the would-be occurrence on that day
/// in the series — the bug that produced two events on the split day.
///
/// We detect that case by comparing UNTIL's local time-of-day to the start's
/// time-of-day. If UNTIL falls before the would-be occurrence on its date,
/// we step back a day so Outlook excludes that occurrence too.
fn until_to_end_date(until: &str, start: &EventTime) -> Option<String> {
    if !until.contains('T') {
        if until.len() < 8 {
            return None;
        }
        return Some(format!("{}-{}-{}", &until[..4], &until[4..6], &until[6..8]));
    }

    let local = until_local(until, start)?;
    let start_time_of_day = start_time_of_day(start);
    let occurrence_on_until_date = local.date().and_time(start_time_of_day);

    let end_date = if local < occurrence_on_until_date {
        local.date() - Duration::days(1)
    } else {
        local.date()
    };

    Some(end_date.format("%Y-%m-%d").to_string())
}

/// Interpret UNTIL in the start's timezone, returning the corresponding naive
/// local datetime. UNTIL with a `Z` suffix is UTC; without it, it's floating
/// (used as-is, since there's no timezone to convert through).
fn until_local(until: &str, start: &EventTime) -> Option<NaiveDateTime> {
    let trimmed = until.trim_end_matches('Z');
    let naive = NaiveDateTime::parse_from_str(trimmed, "%Y%m%dT%H%M%S").ok()?;

    if !until.ends_with('Z') {
        return Some(naive);
    }

    let utc = Utc.from_utc_datetime(&naive);
    let local = match start {
        EventTime::DateTimeZoned { tzid, .. } => {
            let tz: caldir_core::Tz = tzid.parse().ok()?;
            utc.with_timezone(&tz).naive_local()
        }
        _ => utc.naive_utc(),
    };
    Some(local)
}

fn start_time_of_day(start: &EventTime) -> NaiveTime {
    let midnight = NaiveTime::from_hms_opt(0, 0, 0).unwrap();
    match start {
        EventTime::Date(_) => midnight,
        EventTime::DateTimeUtc(dt) => dt.time(),
        EventTime::DateTimeFloating(dt) => dt.time(),
        EventTime::DateTimeZoned { datetime, .. } => datetime.time(),
    }
}

/// Parse BYDAY values with numeric prefixes (e.g. `2MO`, `-1FR`) or plain
/// weekdays combined with `BYSETPOS` (e.g. `BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1`).
fn parse_relative_byday(byday: &[&str], bysetpos: Option<&str>) -> (&'static str, Vec<String>) {
    let mut index = bysetpos.map(number_to_outlook_index).unwrap_or("first");
    let mut days = Vec::new();

    for entry in byday {
        let entry = entry.trim();
        let (num_str, day_str) = split_byday_prefix(entry);
        if !num_str.is_empty() {
            index = number_to_outlook_index(num_str);
        }
        if let Some(day) = rrule_day_to_outlook(day_str) {
            days.push(day.to_string());
        }
    }

    (index, days)
}

fn resolve_day_of_month(bymonthday: &[i32], bysetpos: Option<&str>, start: &EventTime) -> i32 {
    if bymonthday.len() > 1
        && bysetpos == Some("-1")
        && let Some(&last) = bymonthday.last()
        && last > 28
        && last <= 31
        && bymonthday.iter().copied().eq(28..=last)
    {
        return last;
    }
    bymonthday
        .first()
        .copied()
        .filter(|&d| d > 0)
        .unwrap_or_else(|| extract_day_of_month(start))
}

fn extract_weekday(time: &EventTime) -> &'static str {
    let wd = match time {
        EventTime::Date(d) => d.weekday(),
        EventTime::DateTimeUtc(dt) => dt.weekday(),
        EventTime::DateTimeFloating(dt) => dt.date().weekday(),
        EventTime::DateTimeZoned { datetime, .. } => datetime.date().weekday(),
    };
    match wd {
        Weekday::Sun => "sunday",
        Weekday::Mon => "monday",
        Weekday::Tue => "tuesday",
        Weekday::Wed => "wednesday",
        Weekday::Thu => "thursday",
        Weekday::Fri => "friday",
        Weekday::Sat => "saturday",
    }
}

fn split_byday_prefix(s: &str) -> (&str, &str) {
    let pos = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    (&s[..pos], &s[pos..])
}

fn number_to_outlook_index(n: &str) -> &'static str {
    match n {
        "1" => "first",
        "2" => "second",
        "3" => "third",
        "4" => "fourth",
        "-1" => "last",
        _ => "first",
    }
}

fn rrule_day_to_outlook(day: &str) -> Option<&'static str> {
    match day {
        "SU" => Some("sunday"),
        "MO" => Some("monday"),
        "TU" => Some("tuesday"),
        "WE" => Some("wednesday"),
        "TH" => Some("thursday"),
        "FR" => Some("friday"),
        "SA" => Some("saturday"),
        _ => None,
    }
}

fn extract_day_of_month(time: &EventTime) -> i32 {
    match time {
        EventTime::Date(d) => d.day() as i32,
        EventTime::DateTimeUtc(dt) => dt.day() as i32,
        EventTime::DateTimeFloating(dt) => dt.date().day() as i32,
        EventTime::DateTimeZoned { datetime, .. } => datetime.date().day() as i32,
    }
}

fn extract_month(time: &EventTime) -> i32 {
    match time {
        EventTime::Date(d) => d.month() as i32,
        EventTime::DateTimeUtc(dt) => dt.month() as i32,
        EventTime::DateTimeFloating(dt) => dt.date().month() as i32,
        EventTime::DateTimeZoned { datetime, .. } => datetime.date().month() as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caldir_core::{Availability, Event, EventTime, EventUid, Status, XProperty};
    use chrono::NaiveDate;

    fn make_event(start: EventTime, end: Option<EventTime>) -> Event {
        Event {
            uid: EventUid::new("u".to_string()),
            summary: Some("x".to_string()),
            description: None,
            location: None,
            start,
            end,
            status: Status::Confirmed,
            availability: Availability::Busy,
            visibility: Default::default(),
            recurrence: None,
            recurrence_id: None,
            organizer: None,
            attendees: vec![],
            reminders: vec![],
            url: None,
            attachments: vec![],
            x_properties: vec![],
            last_modified: None,
            sequence: 0,
        }
    }

    fn html_event() -> Event {
        let html = "<html><body><div>Here's a <b>fun</b>&nbsp;little tricky thing to <span style=\"color:red\">decode</span>!</div></body></html>";
        let start = EventTime::DateTimeUtc(
            NaiveDate::from_ymd_opt(2026, 4, 29)
                .unwrap()
                .and_hms_opt(7, 0, 0)
                .unwrap()
                .and_utc(),
        );
        let end = EventTime::DateTimeUtc(
            NaiveDate::from_ymd_opt(2026, 4, 29)
                .unwrap()
                .and_hms_opt(8, 0, 0)
                .unwrap()
                .and_utc(),
        );
        let mut e = make_event(start, Some(end));
        e.summary = Some("Event with HTML".to_string());
        e.description = Some("Here's a fun little tricky thing to decode!".to_string());
        e.x_properties = vec![XProperty {
            name: HTML_DESC_PROPERTY.to_string(),
            value: html.to_string(),
            params: vec![
                ("FMTTYPE".to_string(), "text/html".to_string()),
                ("VALUE".to_string(), "TEXT".to_string()),
            ],
        }];
        e
    }

    #[test]
    fn untouched_html_event_pushes_html_body() {
        // Pulled an Outlook HTML event, didn't edit it locally — push must
        // preserve the original markup so bold/color/&nbsp; don't get
        // flattened on round-trip.
        let body = build_body(&html_event()).expect("body must be present");
        assert_eq!(body.content_type, "html");
        assert!(body.content.contains("<b>fun</b>"));
    }

    #[test]
    fn edited_description_drops_stale_html() {
        // User edited DESCRIPTION locally — the X-ALT-DESC carries the
        // pre-edit HTML, so trusting it would silently revert the edit.
        // The plaintext must win and the body goes back as text.
        let mut e = html_event();
        e.description = Some("totally rewritten body".into());
        let body = build_body(&e).expect("body must be present");
        assert_eq!(body.content_type, "text");
        assert_eq!(body.content, "totally rewritten body");
    }

    #[test]
    fn cleared_description_with_html_still_treated_as_empty() {
        // Treat "no description" as empty when the HTML strips to empty —
        // matches how `from_outlook` drops Outlook's auto-generated
        // whitespace-only HTML bodies.
        let start = EventTime::DateTimeUtc(
            NaiveDate::from_ymd_opt(2026, 4, 29)
                .unwrap()
                .and_hms_opt(7, 0, 0)
                .unwrap()
                .and_utc(),
        );
        let end = EventTime::DateTimeUtc(
            NaiveDate::from_ymd_opt(2026, 4, 29)
                .unwrap()
                .and_hms_opt(8, 0, 0)
                .unwrap()
                .and_utc(),
        );
        let mut e = make_event(start, Some(end));
        // No description, no html → empty text body so PATCH clears Outlook's body
        let empty_body = build_body(&e).expect("empty text body clears remote description");
        assert_eq!(empty_body.content_type, "text");
        assert!(empty_body.content.is_empty());
        // Empty-stripping HTML + no description → still send the empty html
        e.x_properties = vec![XProperty::new(
            HTML_DESC_PROPERTY,
            "<html><body><div>&nbsp;</div></body></html>",
        )];
        let body = build_body(&e).expect("empty html still produces a body");
        assert_eq!(body.content_type, "html");
    }

    fn start_on(year: i32, month: u32, day: u32) -> EventTime {
        EventTime::DateTimeUtc(
            NaiveDate::from_ymd_opt(year, month, day)
                .unwrap()
                .and_hms_opt(16, 0, 0)
                .unwrap()
                .and_utc(),
        )
    }

    // Make sure our different event times get converted properly:
    #[test]
    fn event_time_to_graph_renders_every_variant() {
        let date = EventTime::Date(NaiveDate::from_ymd_opt(2026, 5, 5).unwrap());
        let utc = EventTime::DateTimeUtc(
            NaiveDate::from_ymd_opt(2026, 5, 5)
                .unwrap()
                .and_hms_opt(11, 0, 0)
                .unwrap()
                .and_utc(),
        );
        let floating = EventTime::DateTimeFloating(
            NaiveDate::from_ymd_opt(2026, 5, 5)
                .unwrap()
                .and_hms_opt(11, 0, 0)
                .unwrap(),
        );
        let zoned = EventTime::DateTimeZoned {
            datetime: NaiveDate::from_ymd_opt(2026, 5, 5)
                .unwrap()
                .and_hms_opt(11, 0, 0)
                .unwrap(),
            tzid: "Europe/London".to_string(),
        };

        assert_eq!(
            event_time_to_graph(&date).date_time,
            "2026-05-05T00:00:00.0000000"
        );
        assert_eq!(
            event_time_to_graph(&utc).date_time,
            "2026-05-05T11:00:00.0000000"
        );
        assert_eq!(
            event_time_to_graph(&floating).date_time,
            "2026-05-05T11:00:00.0000000"
        );
        let zoned_graph = event_time_to_graph(&zoned);
        assert_eq!(zoned_graph.date_time, "2026-05-05T11:00:00.0000000");
        assert_eq!(zoned_graph.time_zone, "GMT Standard Time");
    }

    #[test]
    fn private_visibility_sends_sensitivity_private() {
        let mut event = make_event(start_on(2026, 1, 1), None);
        event.visibility = Some(Visibility::Private);

        let graph = to_outlook(&event);

        assert_eq!(graph.sensitivity, "private");
    }

    #[test]
    fn confidential_visibility_sends_sensitivity_confidential() {
        let mut event = make_event(start_on(2026, 1, 1), None);
        event.visibility = Some(Visibility::Confidential);

        let graph = to_outlook(&event);

        assert_eq!(graph.sensitivity, "confidential");
    }

    // Unspecified → empty sensitivity (which `skip_serializing_if` strips from
    // the JSON), so Graph keeps whatever it already had — important because we
    // can't distinguish "normal event" from "never touched the field".
    #[test]
    fn unspecified_visibility_omits_sensitivity_from_payload() {
        let mut event = make_event(start_on(2026, 1, 1), None);
        event.visibility = None;

        let graph = to_outlook(&event);

        assert!(graph.sensitivity.is_empty());
        let json = serde_json::to_value(&graph).unwrap();
        assert!(json.get("sensitivity").is_none());
    }

    // An explicit Some(Public) is sent as "normal" — Graph's nearest equivalent,
    // distinct from the untouched (unspecified) case above.
    #[test]
    fn public_visibility_sends_sensitivity_normal() {
        let mut event = make_event(start_on(2026, 1, 1), None);
        event.visibility = Some(Visibility::Public);

        let graph = to_outlook(&event);

        assert_eq!(graph.sensitivity, "normal");
    }

    #[test]
    fn daily_pattern_serializes_without_unrelated_fields() {
        // Regression: a `daily` pattern that included an empty `index` field
        // got rejected by Microsoft Graph as
        //   "Cannot parse 'null' as a value of type 'microsoft.graph.weekIndex'".
        // The tagged-enum encoding guarantees only the variant's own fields
        // appear in the JSON.
        let rec = rrule_to_outlook("FREQ=DAILY;UNTIL=20260801", &start_on(2026, 5, 1)).unwrap();
        assert!(matches!(
            rec.pattern,
            RecurrencePattern::Daily { interval: 1 }
        ));
        assert!(matches!(
            rec.range,
            RecurrenceRange::EndDate { ref start_date, ref end_date, .. }
                if start_date == "2026-05-01" && end_date == "2026-08-01"
        ));

        let json = serde_json::to_value(&rec).unwrap();
        let pattern = json.get("pattern").unwrap().as_object().unwrap();
        assert_eq!(pattern.get("type").unwrap(), "daily");
        assert_eq!(pattern.get("interval").unwrap(), 1);
        assert!(!pattern.contains_key("index"));
        assert!(!pattern.contains_key("daysOfWeek"));
        assert!(!pattern.contains_key("dayOfMonth"));
        assert!(!pattern.contains_key("month"));
        assert!(!pattern.contains_key("firstDayOfWeek"));

        let range = json.get("range").unwrap().as_object().unwrap();
        assert!(!range.contains_key("numberOfOccurrences"));
    }

    #[test]
    fn weekly_pattern_emits_days_and_first_day_of_week() {
        let rec = rrule_to_outlook("FREQ=WEEKLY;BYDAY=MO,WE", &start_on(2026, 5, 4)).unwrap();
        match rec.pattern {
            RecurrencePattern::Weekly {
                ref days_of_week,
                ref first_day_of_week,
                ..
            } => {
                assert_eq!(days_of_week, &vec!["monday", "wednesday"]);
                assert_eq!(first_day_of_week, "monday");
            }
            other => panic!("expected Weekly variant, got {other:?}"),
        }
    }

    #[test]
    fn weekly_without_byday_defaults_to_start_weekday_and_honors_wkst() {
        // 2026-05-04 is a Monday.
        let rec =
            rrule_to_outlook("FREQ=WEEKLY;INTERVAL=2;WKST=SU", &start_on(2026, 5, 4)).unwrap();
        match rec.pattern {
            RecurrencePattern::Weekly {
                interval,
                ref days_of_week,
                ref first_day_of_week,
            } => {
                assert_eq!(interval, 2);
                assert_eq!(days_of_week, &vec!["monday"]);
                assert_eq!(first_day_of_week, "sunday");
            }
            other => panic!("expected Weekly variant, got {other:?}"),
        }
    }

    #[test]
    fn relative_monthly_with_bysetpos_maps_multi_day_last_weekday() {
        let rec = rrule_to_outlook(
            "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
            &start_on(2026, 5, 29),
        )
        .unwrap();
        match rec.pattern {
            RecurrencePattern::RelativeMonthly {
                ref days_of_week,
                ref index,
                ..
            } => {
                assert_eq!(
                    days_of_week,
                    &vec!["monday", "tuesday", "wednesday", "thursday", "friday"]
                );
                assert_eq!(index, "last");
            }
            other => panic!("expected RelativeMonthly variant, got {other:?}"),
        }
    }

    #[test]
    fn clamped_bymonthday_with_bysetpos_maps_to_day_of_month() {
        let rec = rrule_to_outlook(
            "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1",
            &start_on(2026, 5, 31),
        )
        .unwrap();
        match rec.pattern {
            RecurrencePattern::AbsoluteMonthly { day_of_month, .. } => {
                assert_eq!(day_of_month, 31);
            }
            other => panic!("expected AbsoluteMonthly variant, got {other:?}"),
        }
    }

    #[test]
    fn recurrence_range_sets_windows_recurrence_time_zone() {
        let zoned = EventTime::DateTimeZoned {
            datetime: NaiveDate::from_ymd_opt(2026, 5, 1)
                .unwrap()
                .and_hms_opt(10, 0, 0)
                .unwrap(),
            tzid: "America/New_York".to_string(),
        };
        let rec = rrule_to_outlook("FREQ=DAILY", &zoned).unwrap();
        match rec.range {
            RecurrenceRange::NoEnd {
                recurrence_time_zone,
                ..
            } => assert_eq!(
                recurrence_time_zone.as_deref(),
                Some("Eastern Standard Time")
            ),
            other => panic!("expected NoEnd, got {other:?}"),
        }
    }

    #[test]
    fn patch_payload_explicitly_clears_fields_and_reminders() {
        let mut event = make_event(start_on(2026, 5, 1), Some(start_on(2026, 5, 1)));
        event.summary = None;
        event.description = None;
        event.location = None;
        event.attendees.clear();
        event.reminders.clear();

        let json = serde_json::to_value(to_outlook(&event)).unwrap();
        assert_eq!(json.get("subject").and_then(|v| v.as_str()), Some(""));
        assert_eq!(
            json.pointer("/body/content").and_then(|v| v.as_str()),
            Some("")
        );
        assert_eq!(
            json.pointer("/location/displayName")
                .and_then(|v| v.as_str()),
            Some("")
        );
        assert_eq!(
            json.get("attendees")
                .and_then(|v| v.as_array())
                .map(Vec::len),
            Some(0)
        );
        assert_eq!(
            json.get("isReminderOn").and_then(|v| v.as_bool()),
            Some(false)
        );
        assert_eq!(
            json.get("reminderMinutesBeforeStart")
                .and_then(|v| v.as_i64()),
            Some(0)
        );
    }

    #[test]
    fn zero_minute_and_multiple_reminders_serialize_properly() {
        use caldir_core::Reminder;

        let mut event = make_event(start_on(2026, 5, 1), Some(start_on(2026, 5, 1)));
        event.reminders = vec![Reminder {
            minutes_before_start: 0,
        }];
        let json = serde_json::to_value(to_outlook(&event)).unwrap();
        assert_eq!(
            json.get("isReminderOn").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            json.get("reminderMinutesBeforeStart")
                .and_then(|v| v.as_i64()),
            Some(0)
        );

        // Multiple reminders pick the earliest (largest minutes_before_start).
        event.reminders = vec![
            Reminder {
                minutes_before_start: 5,
            },
            Reminder {
                minutes_before_start: 30,
            },
            Reminder {
                minutes_before_start: 15,
            },
        ];
        let json = serde_json::to_value(to_outlook(&event)).unwrap();
        assert_eq!(
            json.get("reminderMinutesBeforeStart")
                .and_then(|v| v.as_i64()),
            Some(30)
        );
    }

    #[test]
    fn relative_monthly_pattern_carries_index_and_days() {
        let rec = rrule_to_outlook("FREQ=MONTHLY;BYDAY=2MO", &start_on(2026, 5, 11)).unwrap();
        match rec.pattern {
            RecurrencePattern::RelativeMonthly {
                ref days_of_week,
                ref index,
                ..
            } => {
                assert_eq!(days_of_week, &vec!["monday"]);
                assert_eq!(index, "second");
            }
            other => panic!("expected RelativeMonthly variant, got {other:?}"),
        }
    }

    #[test]
    fn absolute_monthly_pattern_uses_day_of_month_from_start() {
        // No BYMONTHDAY in RRULE, so we extract it from the start date (15th).
        let rec = rrule_to_outlook("FREQ=MONTHLY", &start_on(2026, 5, 15)).unwrap();
        match rec.pattern {
            RecurrencePattern::AbsoluteMonthly { day_of_month, .. } => {
                assert_eq!(day_of_month, 15);
            }
            other => panic!("expected AbsoluteMonthly variant, got {other:?}"),
        }
    }

    #[test]
    fn count_range_uses_numbered_variant() {
        let rec = rrule_to_outlook("FREQ=DAILY;COUNT=10", &start_on(2026, 5, 1)).unwrap();
        assert!(matches!(
            rec.range,
            RecurrenceRange::Numbered {
                number_of_occurrences: 10,
                ..
            }
        ));
    }

    #[test]
    fn no_end_range_uses_no_end_variant() {
        let rec = rrule_to_outlook("FREQ=DAILY", &start_on(2026, 5, 1)).unwrap();
        assert!(matches!(rec.range, RecurrenceRange::NoEnd { .. }));
    }

    /// Regression: splitting a daily series at May 6 18:00 used to send
    /// `endDate = 2026-05-06`, leaving the May 6 occurrence in the truncated
    /// series — so both old and new masters showed up on May 6 in Outlook.
    /// UNTIL = `split_start - 1s` is before the would-be occurrence on its
    /// own date, so endDate should step back a day.
    #[test]
    fn until_just_before_occurrence_steps_end_date_back_one_day() {
        let rec = rrule_to_outlook(
            "FREQ=DAILY;UNTIL=20260506T175959Z",
            &EventTime::DateTimeUtc(
                NaiveDate::from_ymd_opt(2026, 5, 1)
                    .unwrap()
                    .and_hms_opt(18, 0, 0)
                    .unwrap()
                    .and_utc(),
            ),
        )
        .unwrap();
        match rec.range {
            RecurrenceRange::EndDate { end_date, .. } => assert_eq!(end_date, "2026-05-05"),
            other => panic!("expected EndDate, got {other:?}"),
        }
    }

    #[test]
    fn until_after_occurrence_keeps_end_date_same_day() {
        // UNTIL is later in the day than the start time-of-day, so the
        // occurrence on UNTIL's date is included.
        let rec = rrule_to_outlook(
            "FREQ=DAILY;UNTIL=20260506T235959Z",
            &EventTime::DateTimeUtc(
                NaiveDate::from_ymd_opt(2026, 5, 1)
                    .unwrap()
                    .and_hms_opt(8, 0, 0)
                    .unwrap()
                    .and_utc(),
            ),
        )
        .unwrap();
        match rec.range {
            RecurrenceRange::EndDate { end_date, .. } => assert_eq!(end_date, "2026-05-06"),
            other => panic!("expected EndDate, got {other:?}"),
        }
    }

    #[test]
    fn date_only_until_passes_through() {
        // Date-only UNTIL (from all-day events) is already at day-level,
        // so we just reformat without shifting.
        let rec = rrule_to_outlook(
            "FREQ=DAILY;UNTIL=20260801",
            &EventTime::Date(NaiveDate::from_ymd_opt(2026, 5, 1).unwrap()),
        )
        .unwrap();
        match rec.range {
            RecurrenceRange::EndDate { end_date, .. } => assert_eq!(end_date, "2026-08-01"),
            other => panic!("expected EndDate, got {other:?}"),
        }
    }

    /// Zoned start: UNTIL is in UTC but endDate must be in the start's local
    /// timezone. A NY 10:00 daily series split at May 6 → UNTIL = 13:59:59Z
    /// (= 09:59:59 NY) on May 6. The May 6 occurrence at 10:00 NY is excluded.
    #[test]
    fn until_zoned_start_compares_in_local_timezone() {
        let rec = rrule_to_outlook(
            "FREQ=DAILY;UNTIL=20260506T135959Z",
            &EventTime::DateTimeZoned {
                datetime: NaiveDate::from_ymd_opt(2026, 5, 1)
                    .unwrap()
                    .and_hms_opt(10, 0, 0)
                    .unwrap(),
                tzid: "America/New_York".to_string(),
            },
        )
        .unwrap();
        match rec.range {
            RecurrenceRange::EndDate { end_date, .. } => assert_eq!(end_date, "2026-05-05"),
            other => panic!("expected EndDate, got {other:?}"),
        }
    }
}
