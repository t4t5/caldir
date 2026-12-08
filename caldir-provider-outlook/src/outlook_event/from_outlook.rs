//! Convert Microsoft Graph event types to caldir Event.

use anyhow::Result;
use caldir_core::Tz;
use caldir_core::{
    Attendee, Availability, Event, EventTime, EventUid, Organizer, ParticipationStatus, Recurrence,
    RecurrenceId, Reminder, Status, Visibility, XProperty, tz_normalize,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

use crate::constants::{
    HTML_DESC_PROPERTY, OUTLOOK_CONFERENCE_PROPERTY, OUTLOOK_EVENT_ID_PROPERTY,
};
use crate::graph_api::types::{
    GraphEvent, PatternedRecurrence, RecurrencePattern, RecurrenceRange,
};

pub fn from_outlook(event: GraphEvent, account_email: &str) -> Result<Event> {
    let start = parse_event_time(
        event.start.as_ref(),
        event.original_start_time_zone.as_deref(),
        event.is_all_day,
        "start",
    )?;
    let end_original_tz = event
        .original_end_time_zone
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(event.original_start_time_zone.as_deref());
    let end = parse_event_time(event.end.as_ref(), end_original_tz, event.is_all_day, "end")?;

    let status = if event.is_cancelled {
        Status::Cancelled
    } else {
        Status::Confirmed
    };

    let availability = match event.show_as.as_str() {
        "free" => Availability::Free,
        _ => Availability::Busy,
    };

    // Graph has four sensitivity values; CLASS has three. `personal` collapses
    // to PRIVATE (don't leak content). "normal"/unknown is Graph's default →
    // None; Graph has no "public", so Some(Public) never arises here.
    let visibility = match event.sensitivity.as_str() {
        "private" | "personal" => Some(Visibility::Private),
        "confidential" => Some(Visibility::Confidential),
        _ => None,
    };

    let recurrence = event
        .recurrence
        .as_ref()
        .map(|rec| recurrence_from_outlook(rec, &start))
        .transpose()?
        .map(|mut rec| {
            rec.exdates = event
                .cancelled_occurrences
                .iter()
                .filter_map(|id| cancelled_occurrence_exdate(id, &start))
                .collect();
            rec
        });

    // For exception instances, original_start serves as recurrence_id.
    // Microsoft Graph returns this as a UTC RFC3339 timestamp.
    let recurrence_id = event
        .original_start
        .as_deref()
        .map(|s| {
            parse_original_start(
                s,
                event.original_start_time_zone.as_deref(),
                event.is_all_day,
            )
        })
        .transpose()?
        .map(RecurrenceId::from_event_time);

    // Graph keeps `reminderMinutesBeforeStart` at its last value (typically
    // the mailbox default of 15) even when the user turns the reminder off,
    // so the bool is the only reliable signal. A 0-minute reminder with
    // `isReminderOn: true` ("fire at event start") is also a legitimate state
    // that must round-trip.
    let reminders: Vec<Reminder> = if event.is_reminder_on {
        vec![Reminder {
            minutes_before_start: event.reminder_minutes_before_start,
        }]
    } else {
        Vec::new()
    };

    let organizer = event.organizer.as_ref().map(|o| Organizer {
        email: o.email_address.address.clone(),
        name: if o.email_address.name.is_empty() {
            None
        } else {
            Some(o.email_address.name.clone())
        },
    });

    // The top-level responseStatus reflects the calendar owner's actual response,
    // which is more reliable than the per-attendee status in the attendees array
    // (the Graph API often returns "none" for all attendees there).
    let owner_status = event
        .response_status
        .as_ref()
        .and_then(|s| outlook_to_participation_status(&s.response));

    let attendees: Vec<Attendee> = event
        .attendees
        .iter()
        .map(|a| {
            let is_owner = a.email_address.address.eq_ignore_ascii_case(account_email);
            Attendee {
                email: a.email_address.address.clone(),
                name: if a.email_address.name.is_empty() {
                    None
                } else {
                    Some(a.email_address.name.clone())
                },
                status: if is_owner {
                    owner_status
                } else {
                    a.status
                        .as_ref()
                        .and_then(|s| outlook_to_participation_status(&s.response))
                },
            }
        })
        .collect();

    let conference_url = event
        .online_meeting
        .as_ref()
        .and_then(|m| m.join_url.clone());

    // Outlook bodies arrive as HTML by default. We keep the original markup
    // in an X-ALT-DESC custom property so it round-trips back to Outlook,
    // and store a normalized plaintext version in DESCRIPTION for `ls` /
    // grep / LLM-friendliness. `to_outlook` only re-sends the HTML if the
    // plaintext still matches — so a local edit to DESCRIPTION wins.
    let (description, html_body) = match event.body.as_ref() {
        Some(b) if !b.content.is_empty() => {
            if b.content_type == "html" {
                let text = html_to_plaintext(&b.content);
                if text.is_empty() {
                    // Image-only bodies have no text but must survive a PATCH.
                    let html = has_embedded_content(&b.content).then(|| b.content.clone());
                    (None, html)
                } else {
                    (Some(text), Some(b.content.clone()))
                }
            } else {
                (Some(b.content.clone()), None)
            }
        }
        _ => (None, None),
    };

    let location = event.location.as_ref().and_then(|l| {
        if l.display_name.is_empty() {
            None
        } else {
            Some(l.display_name.clone())
        }
    });

    let last_modified = event
        .last_modified_date_time
        .as_ref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));

    let mut x_properties = vec![XProperty::new(OUTLOOK_EVENT_ID_PROPERTY, event.id)];
    if let Some(url) = conference_url {
        x_properties.push(XProperty::new(OUTLOOK_CONFERENCE_PROPERTY, url));
    }
    if let Some(html) = html_body {
        // FMTTYPE=text/html identifies the alternate description as HTML per
        // the Outlook/IBM convention. VALUE=TEXT routes the value through
        // RFC 5545 text escaping when written to .ics, so embedded `\r\n`
        // and `;` survive line folding without breaking the file.
        x_properties.push(XProperty {
            name: HTML_DESC_PROPERTY.to_string(),
            value: html,
            params: vec![
                ("FMTTYPE".to_string(), "text/html".to_string()),
                ("VALUE".to_string(), "TEXT".to_string()),
            ],
        });
    }

    Ok(Event {
        uid: EventUid::new(event.i_cal_uid),
        summary: event.subject.filter(|s| !s.is_empty()),
        description,
        location,
        start,
        end: Some(end),
        status,
        availability,
        visibility,
        recurrence,
        recurrence_id,
        organizer,
        attendees,
        reminders,
        url: None,
        attachments: Vec::new(),
        x_properties,
        last_modified,
        sequence: 0,
    })
}

/// Map a `cancelledOccurrences` entry (`OID.{masterId}.YYYY-MM-DD`) to an
/// EXDATE. The date is local to the series, so reuse the master's start time.
fn cancelled_occurrence_exdate(occurrence_id: &str, start: &EventTime) -> Option<EventTime> {
    let (_, date) = occurrence_id.rsplit_once('.')?;
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;

    Some(match start {
        EventTime::Date(_) => EventTime::Date(date),
        EventTime::DateTimeUtc(dt) => EventTime::DateTimeUtc(date.and_time(dt.time()).and_utc()),
        EventTime::DateTimeFloating(dt) => EventTime::DateTimeFloating(date.and_time(dt.time())),
        EventTime::DateTimeZoned { datetime, tzid } => EventTime::DateTimeZoned {
            datetime: date.and_time(datetime.time()),
            tzid: tzid.clone(),
        },
    })
}

fn parse_original_start(
    s: &str,
    original_timezone: Option<&str>,
    is_all_day: bool,
) -> Result<EventTime> {
    if is_all_day {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            let utc = dt.with_timezone(&Utc).naive_utc();
            let tz = original_timezone.and_then(resolve_non_utc_tz);
            return Ok(EventTime::Date(all_day_date(utc, tz)));
        }
        let date = NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map_err(|e| anyhow::anyhow!("Failed to parse all-day originalStart '{}': {}", s, e))?;
        return Ok(EventTime::Date(date));
    }
    let dt = DateTime::parse_from_rfc3339(s)
        .map_err(|e| anyhow::anyhow!("Failed to parse originalStart '{}': {}", s, e))?
        .with_timezone(&Utc);
    Ok(EventTime::DateTimeUtc(dt))
}

/// Date of an all-day boundary Graph returned in UTC. Shifted values (e.g.
/// `22:00Z` for a UTC+2 midnight) convert back to `original_tz`; an unshifted
/// UTC midnight is taken as-is.
pub(crate) fn all_day_date(utc: NaiveDateTime, original_tz: Option<Tz>) -> NaiveDate {
    match original_tz {
        Some(tz) if utc.time() != NaiveTime::MIN => {
            Utc.from_utc_datetime(&utc).with_timezone(&tz).date_naive()
        }
        _ => utc.date(),
    }
}

/// Resolve a Graph timezone name to a non-UTC `Tz` if possible.
pub(crate) fn resolve_non_utc_tz(zone: &str) -> Option<Tz> {
    if is_utc_zone(zone) {
        return None;
    }
    tz_normalize::normalize(zone.to_string()).parse::<Tz>().ok()
}

pub(crate) fn is_utc_zone(zone: &str) -> bool {
    zone.is_empty() || zone == "UTC" || zone == "tzone://Microsoft/Utc"
}

fn parse_event_time(
    dtz: Option<&crate::graph_api::types::DateTimeTimeZone>,
    original_timezone: Option<&str>,
    is_all_day: bool,
    field: &str,
) -> Result<EventTime> {
    let dtz = dtz.ok_or_else(|| anyhow::anyhow!("Event has no {field} time"))?;
    parse_datetime_timezone(
        &dtz.date_time,
        &dtz.time_zone,
        original_timezone,
        is_all_day,
    )
}

fn parse_datetime_timezone(
    datetime_str: &str,
    timezone: &str,
    original_timezone: Option<&str>,
    is_all_day: bool,
) -> Result<EventTime> {
    let dt = match parse_graph_datetime(datetime_str) {
        Ok(dt) => dt,
        Err(_) if is_all_day => {
            let date = NaiveDate::parse_from_str(datetime_str, "%Y-%m-%d").map_err(|e| {
                anyhow::anyhow!("Failed to parse all-day date '{}': {}", datetime_str, e)
            })?;
            return Ok(EventTime::Date(date));
        }
        Err(e) => return Err(e),
    };

    if is_all_day {
        if is_utc_zone(timezone) {
            let tz = original_timezone.and_then(resolve_non_utc_tz);
            return Ok(EventTime::Date(all_day_date(dt, tz)));
        }
        return Ok(EventTime::Date(dt.date()));
    }

    if is_utc_zone(timezone) {
        // Graph defaults `start.timeZone` to UTC on read, so recover the
        // creation zone from `originalStartTimeZone`.
        if let Some(original) = original_timezone
            && !is_utc_zone(original)
        {
            let tzid = tz_normalize::normalize(original.to_string());
            if let Ok(tz) = tzid.parse::<Tz>() {
                let local = Utc.from_utc_datetime(&dt).with_timezone(&tz).naive_local();
                return Ok(EventTime::DateTimeZoned {
                    datetime: local,
                    tzid,
                });
            }
        }
        Ok(EventTime::DateTimeUtc(dt.and_utc()))
    } else {
        Ok(EventTime::DateTimeZoned {
            datetime: dt,
            tzid: tz_normalize::normalize(timezone.to_string()),
        })
    }
}

/// Parse Graph datetime strings like "2025-03-20T15:00:00.0000000"
pub(crate) fn parse_graph_datetime(s: &str) -> Result<NaiveDateTime> {
    // Try various formats Graph API might return
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S"))
        .map_err(|e| anyhow::anyhow!("Failed to parse datetime '{}': {}", s, e))
}

fn outlook_to_participation_status(status: &str) -> Option<ParticipationStatus> {
    match status {
        "accepted" | "organizer" => Some(ParticipationStatus::Accepted),
        "declined" => Some(ParticipationStatus::Declined),
        "tentativelyAccepted" => Some(ParticipationStatus::Tentative),
        "none" | "notResponded" => Some(ParticipationStatus::NeedsAction),
        _ => None,
    }
}

/// Convert Graph PatternedRecurrence to an RRULE string.
fn recurrence_from_outlook(rec: &PatternedRecurrence, start: &EventTime) -> Result<Recurrence> {
    let mut parts = Vec::new();

    let freq = match &rec.pattern {
        RecurrencePattern::Daily { .. } => "DAILY",
        RecurrencePattern::Weekly { .. } => "WEEKLY",
        RecurrencePattern::AbsoluteMonthly { .. } | RecurrencePattern::RelativeMonthly { .. } => {
            "MONTHLY"
        }
        RecurrencePattern::AbsoluteYearly { .. } | RecurrencePattern::RelativeYearly { .. } => {
            "YEARLY"
        }
    };
    parts.push(format!("FREQ={freq}"));

    let interval = match &rec.pattern {
        RecurrencePattern::Daily { interval }
        | RecurrencePattern::Weekly { interval, .. }
        | RecurrencePattern::AbsoluteMonthly { interval, .. }
        | RecurrencePattern::RelativeMonthly { interval, .. }
        | RecurrencePattern::AbsoluteYearly { interval, .. }
        | RecurrencePattern::RelativeYearly { interval, .. } => *interval,
    };
    if interval > 1 {
        parts.push(format!("INTERVAL={interval}"));
    }

    match &rec.pattern {
        RecurrencePattern::Weekly {
            days_of_week,
            first_day_of_week,
            ..
        } => {
            let days: Vec<&str> = days_of_week
                .iter()
                .filter_map(|d| outlook_day_to_rrule(d))
                .collect();
            if !days.is_empty() {
                parts.push(format!("BYDAY={}", days.join(",")));
            }
            // Without WKST the push defaults to Monday (RFC 5545), so any other
            // week start must be explicit to round-trip unchanged.
            if (interval > 1 || !first_day_of_week.eq_ignore_ascii_case("monday"))
                && let Some(wkst) = outlook_day_to_rrule(first_day_of_week)
            {
                parts.push(format!("WKST={wkst}"));
            }
        }
        RecurrencePattern::RelativeMonthly {
            days_of_week,
            index,
            ..
        }
        | RecurrencePattern::RelativeYearly {
            days_of_week,
            index,
            ..
        } => {
            let days: Vec<&str> = days_of_week
                .iter()
                .filter_map(|d| outlook_day_to_rrule(d))
                .collect();
            if days.len() == 1 {
                let index_num = outlook_index_to_number(index);
                parts.push(format!("BYDAY={index_num}{}", days[0]));
            } else if days.len() > 1 {
                let index_num = outlook_index_to_number(index);
                parts.push(format!("BYDAY={}", days.join(",")));
                parts.push(format!("BYSETPOS={index_num}"));
            }
        }
        _ => {}
    }

    let day_and_min = match &rec.pattern {
        RecurrencePattern::AbsoluteMonthly { day_of_month, .. } => Some((*day_of_month, 28)),
        RecurrencePattern::AbsoluteYearly {
            day_of_month,
            month,
            ..
        } => {
            let min_days = match *month {
                2 => 28,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            Some((*day_of_month, min_days))
        }
        _ => None,
    };

    if let Some((day_of_month, min_days)) = day_and_min
        && day_of_month > 0
    {
        if day_of_month > min_days {
            // Outlook clamps overflow days to the month's last day instead of skipping short months.
            let days: Vec<String> = (min_days..=day_of_month.min(31))
                .map(|d| d.to_string())
                .collect();
            parts.push(format!("BYMONTHDAY={}", days.join(",")));
            parts.push("BYSETPOS=-1".to_string());
        } else {
            parts.push(format!("BYMONTHDAY={day_of_month}"));
        }
    }

    if let RecurrencePattern::AbsoluteYearly { month, .. }
    | RecurrencePattern::RelativeYearly { month, .. } = &rec.pattern
        && *month > 0
    {
        parts.push(format!("BYMONTH={month}"));
    }

    match &rec.range {
        RecurrenceRange::EndDate { end_date, .. } if !end_date.is_empty() => {
            if let Some(until) = format_until(end_date, start) {
                parts.push(format!("UNTIL={until}"));
            }
        }
        RecurrenceRange::Numbered {
            number_of_occurrences,
            ..
        } if *number_of_occurrences > 0 => {
            parts.push(format!("COUNT={number_of_occurrences}"));
        }
        _ => {}
    }

    let rrule = parts.join(";");
    Ok(Recurrence {
        rrule,
        exdates: Vec::new(),
        rdates: Vec::new(),
    })
}

/// Format Graph's day-level `endDate` as an RFC 5545 `UNTIL` matching `start`'s value type.
fn format_until(end_date: &str, start: &EventTime) -> Option<String> {
    let date = NaiveDate::parse_from_str(end_date, "%Y-%m-%d").ok()?;
    Some(match start {
        EventTime::Date(_) => date.format("%Y%m%d").to_string(),
        EventTime::DateTimeUtc(dt) => date
            .and_time(dt.time())
            .and_utc()
            .format("%Y%m%dT%H%M%SZ")
            .to_string(),
        EventTime::DateTimeFloating(dt) => {
            date.and_time(dt.time()).format("%Y%m%dT%H%M%S").to_string()
        }
        EventTime::DateTimeZoned { datetime, tzid } => {
            let occ = EventTime::DateTimeZoned {
                datetime: date.and_time(datetime.time()),
                tzid: tzid.clone(),
            };
            occ.to_utc().format("%Y%m%dT%H%M%SZ").to_string()
        }
    })
}

fn outlook_day_to_rrule(day: &str) -> Option<&'static str> {
    match day {
        "sunday" => Some("SU"),
        "monday" => Some("MO"),
        "tuesday" => Some("TU"),
        "wednesday" => Some("WE"),
        "thursday" => Some("TH"),
        "friday" => Some("FR"),
        "saturday" => Some("SA"),
        _ => None,
    }
}

fn outlook_index_to_number(index: &str) -> &'static str {
    match index {
        "first" => "1",
        "second" => "2",
        "third" => "3",
        "fourth" => "4",
        "last" => "-1",
        _ => "1",
    }
}

/// Render an Outlook HTML body as the plaintext we store in DESCRIPTION.
///
/// We use html2text's `TrivialDecorator` to get clean plaintext (no
/// markdown markup like `**bold**` or `[link][1]` references), then trim —
/// trailing newlines and the non-breaking spaces Outlook auto-inserts for
/// empty bodies are both `is_whitespace`, so trim collapses them away.
/// Empty HTML maps to "" so the caller can treat that as "no description".
///
/// The result is also used by `to_outlook` to detect a local edit to
/// DESCRIPTION (compare stripped HTML with the current description); both
/// sides go through this same function so they stay byte-equal.
pub(super) fn html_to_plaintext(html: &str) -> String {
    let cfg = html2text::config::with_decorator(html2text::render::TrivialDecorator::new());
    // Outlook freely sprinkles `&nbsp;` between words (Word-ism). Those
    // arrive as U+00A0 from html2text and look identical to spaces but
    // break grep and our edit-detection comparison — collapse to ASCII.
    cfg.string_from_read(html.as_bytes(), HTML_RENDER_WIDTH)
        .unwrap_or_default()
        .replace('\u{a0}', " ")
        .trim()
        .to_string()
}

/// Whether a text-less HTML body still carries something visible, as opposed
/// to the empty document skeleton Outlook sends for events without a body.
fn has_embedded_content(html: &str) -> bool {
    const TAGS: [&str; 9] = [
        "<img", "<table", "<hr", "<iframe", "<object", "<embed", "<svg", "<video", "<audio",
    ];
    let lower = html.to_ascii_lowercase();
    TAGS.iter().any(|tag| lower.contains(tag))
}

/// Effectively-no-wrap width for html2text. Calendar bodies are short and
/// we don't want spurious line breaks in DESCRIPTION.
const HTML_RENDER_WIDTH: usize = 10_000;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph_api::types::*;

    fn minimal_graph_event() -> GraphEvent {
        GraphEvent {
            id: "test-id".to_string(),
            i_cal_uid: "test-uid".to_string(),
            subject: Some("Test Event".to_string()),
            body: None,
            start: Some(DateTimeTimeZone {
                date_time: "2025-03-20T15:00:00.0000000".to_string(),
                time_zone: "UTC".to_string(),
            }),
            end: Some(DateTimeTimeZone {
                date_time: "2025-03-20T16:00:00.0000000".to_string(),
                time_zone: "UTC".to_string(),
            }),
            original_start_time_zone: None,
            original_end_time_zone: None,
            location: None,
            is_all_day: false,
            is_cancelled: false,
            recurrence: None,
            attendees: vec![],
            organizer: None,
            reminder_minutes_before_start: 0,
            is_reminder_on: false,
            show_as: "busy".to_string(),
            sensitivity: String::new(),
            last_modified_date_time: None,
            online_meeting: None,
            original_start: None,
            response_status: None,
            event_type: String::new(),
            series_master_id: None,
            cancelled_occurrences: Vec::new(),
        }
    }

    /// Representative JSON of a recurring event instance returned by
    /// `calendarView`. `originalStart` is a UTC ISO-8601 string
    /// (Edm.DateTimeOffset), not a `dateTimeTimeZone` object — getting this
    /// wrong used to fail the entire pull with:
    ///   "invalid type: string \"...\", expected struct DateTimeTimeZone"
    const RECURRING_INSTANCE_JSON: &str = r#"{
        "id": "AAMkAD-instance-id",
        "iCalUId": "040000008200E00074C5B7101A82E00800000000abc@outlook.com",
        "subject": "Daily standup",
        "start": {"dateTime": "2026-05-01T16:00:00.0000000", "timeZone": "UTC"},
        "end":   {"dateTime": "2026-05-01T16:30:00.0000000", "timeZone": "UTC"},
        "isAllDay": false,
        "isCancelled": false,
        "showAs": "busy",
        "originalStart": "2026-05-01T16:00:00Z"
    }"#;

    #[test]
    fn graph_event_deserializes_with_original_start_as_string() {
        // Regression: Graph's `originalStart` is Edm.DateTimeOffset, a string —
        // not a `dateTimeTimeZone` struct. Any expanded recurring instance from
        // calendarView includes it, so a wrong type here breaks every pull on a
        // calendar that has a recurring event.
        let parsed: GraphEvent = serde_json::from_str(RECURRING_INSTANCE_JSON)
            .expect("recurring instance with string originalStart must parse");
        assert_eq!(
            parsed.original_start.as_deref(),
            Some("2026-05-01T16:00:00Z")
        );
    }

    // Graph sends an explicit `null` for untitled events (#80).
    const UNTITLED_EVENT_JSON: &str = r#"{
        "id": "AAMkAD-untitled-id",
        "iCalUId": "040000008200E00074C5B7101A82E00800000000untitled@outlook.com",
        "subject": null,
        "start": {"dateTime": "2026-05-01T16:00:00.0000000", "timeZone": "UTC"},
        "end":   {"dateTime": "2026-05-01T16:30:00.0000000", "timeZone": "UTC"},
        "isAllDay": false,
        "showAs": "busy",
        "type": "singleInstance"
    }"#;

    #[test]
    fn null_subject_maps_to_no_summary() {
        let parsed: GraphEvent =
            serde_json::from_str(UNTITLED_EVENT_JSON).expect("event with null subject must parse");
        let event = from_outlook(parsed, "me@example.com").unwrap();
        assert_eq!(event.summary, None);
    }

    // Microsoft Graph leaves `reminderMinutesBeforeStart` at its last value
    // (often the mailbox default of 15) when the user disables the reminder,
    // so gating on the number alone would create phantom reminders for events
    // the user explicitly turned reminders off on.
    #[test]
    fn reminder_off_with_default_minutes_emits_no_reminder() {
        let mut ge = minimal_graph_event();
        ge.is_reminder_on = false;
        ge.reminder_minutes_before_start = 15;

        let event = from_outlook(ge, "me@example.com").unwrap();

        assert!(
            event.reminders.is_empty(),
            "expected no reminder when isReminderOn=false, got {:?}",
            event.reminders
        );
    }

    // "Fire at event start" is a legitimate Outlook setting and must survive
    // the inbound conversion.
    #[test]
    fn reminder_on_with_zero_minutes_emits_zero_minute_reminder() {
        let mut ge = minimal_graph_event();
        ge.is_reminder_on = true;
        ge.reminder_minutes_before_start = 0;

        let event = from_outlook(ge, "me@example.com").unwrap();

        assert_eq!(event.reminders.len(), 1);
        assert_eq!(event.reminders[0].minutes_before_start, 0);
    }

    #[test]
    fn reminder_on_with_positive_minutes_round_trips() {
        let mut ge = minimal_graph_event();
        ge.is_reminder_on = true;
        ge.reminder_minutes_before_start = 30;

        let event = from_outlook(ge, "me@example.com").unwrap();

        assert_eq!(event.reminders.len(), 1);
        assert_eq!(event.reminders[0].minutes_before_start, 30);
    }

    #[test]
    fn private_sensitivity_maps_to_private() {
        let mut ge = minimal_graph_event();
        ge.sensitivity = "private".into();

        let event = from_outlook(ge, "me@example.com").unwrap();

        assert_eq!(event.visibility, Some(Visibility::Private));
    }

    #[test]
    fn confidential_sensitivity_maps_to_confidential() {
        let mut ge = minimal_graph_event();
        ge.sensitivity = "confidential".into();

        let event = from_outlook(ge, "me@example.com").unwrap();

        assert_eq!(event.visibility, Some(Visibility::Confidential));
    }

    // Graph's `personal` has no RFC 5545 equivalent; collapse to PRIVATE
    // rather than PUBLIC so a "personal" event isn't downgraded to fully
    // visible when it leaves Outlook.
    #[test]
    fn personal_sensitivity_collapses_to_private() {
        let mut ge = minimal_graph_event();
        ge.sensitivity = "personal".into();

        let event = from_outlook(ge, "me@example.com").unwrap();

        assert_eq!(event.visibility, Some(Visibility::Private));
    }

    #[test]
    fn normal_sensitivity_maps_to_none() {
        // "normal" is Graph's default — keep it unspecified rather than pinning
        // an explicit PUBLIC.
        let mut ge = minimal_graph_event();
        ge.sensitivity = "normal".into();

        let event = from_outlook(ge, "me@example.com").unwrap();

        assert_eq!(event.visibility, None);
    }

    #[test]
    fn empty_sensitivity_maps_to_none() {
        // Graph omits `sensitivity` when normal — treat absence as unspecified.
        let event = from_outlook(minimal_graph_event(), "me@example.com").unwrap();

        assert_eq!(event.visibility, None);
    }

    #[test]
    fn from_outlook_uses_original_start_as_recurrence_id() {
        let parsed: GraphEvent = serde_json::from_str(RECURRING_INSTANCE_JSON).unwrap();
        let event = from_outlook(parsed, "me@example.com").unwrap();
        let rid_time = event
            .recurrence_id
            .as_ref()
            .expect("recurrence_id should be set")
            .as_event_time();
        match rid_time {
            EventTime::DateTimeUtc(dt) => {
                assert_eq!(dt.to_rfc3339(), "2026-05-01T16:00:00+00:00");
            }
            other => panic!("expected DateTimeUtc recurrence_id, got {other:?}"),
        }
    }

    /// What `/me/calendars/{id}/events` returns for a daily recurring event:
    /// a single `seriesMaster` carrying its full recurrence pattern. Compare
    /// to `/calendarView`, which would return ~92 expanded `occurrence`s,
    /// each with its own synthetic `iCalUId`.
    const SERIES_MASTER_JSON: &str = r#"{
        "id": "AAMkAD-master-id",
        "iCalUId": "040000008200E00074C5B7101A82E008000000002F2E84387DD9DC0100000000000000001000000020abc",
        "subject": "Foo",
        "type": "seriesMaster",
        "start": {"dateTime": "2026-05-01T16:00:00.0000000", "timeZone": "UTC"},
        "end":   {"dateTime": "2026-05-01T16:30:00.0000000", "timeZone": "UTC"},
        "isAllDay": false,
        "isCancelled": false,
        "showAs": "busy",
        "originalStart": null,
        "recurrence": {
            "pattern": {
                "type": "daily",
                "interval": 1,
                "month": 0,
                "dayOfMonth": 0,
                "firstDayOfWeek": "sunday",
                "index": "first"
            },
            "range": {
                "type": "endDate",
                "startDate": "2026-05-01",
                "endDate": "2026-08-01",
                "recurrenceTimeZone": "GMT Standard Time",
                "numberOfOccurrences": 0
            }
        }
    }"#;

    #[test]
    fn series_master_becomes_one_event_with_rrule() {
        // Regression: when the provider used `/calendarView` instead of
        // `/events`, this same recurring meeting came back as ~92 expanded
        // occurrences with synthetic iCalUIds — one file per day.  The fix
        // (switch to `/events`) means a series master arrives as a single
        // event carrying its RRULE; caldir stores it as one .ics with a
        // RECURRENCE-RULE rather than 92 dated files.
        let parsed: GraphEvent = serde_json::from_str(SERIES_MASTER_JSON).unwrap();
        let event = from_outlook(parsed, "me@example.com").unwrap();

        assert!(
            event.recurrence_id.is_none(),
            "master must not have a recurrence_id"
        );
        let rec = event
            .recurrence
            .expect("series master must carry recurrence");
        assert_eq!(rec.rrule, "FREQ=DAILY;UNTIL=20260801T160000Z");
    }

    #[test]
    fn all_day_event_in_utc_plus_zone_keeps_local_date() {
        // An all-day event on 2026-05-10 created in Europe/Stockholm (UTC+2)
        // arrives from Graph as 2026-05-09T22:00:00Z with W. Europe Standard Time.
        let mut event = minimal_graph_event();
        event.is_all_day = true;
        event.start = Some(DateTimeTimeZone {
            date_time: "2026-05-09T22:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.end = Some(DateTimeTimeZone {
            date_time: "2026-05-10T22:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.original_start_time_zone = Some("W. Europe Standard Time".to_string());
        event.original_end_time_zone = None;

        let result = from_outlook(event, "me@example.com").unwrap();
        assert_eq!(
            result.start,
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 5, 10).unwrap())
        );
        assert_eq!(
            result.end,
            Some(EventTime::Date(
                NaiveDate::from_ymd_opt(2026, 5, 11).unwrap()
            ))
        );
    }

    #[test]
    fn all_day_exception_original_start_uses_original_timezone() {
        let mut event = minimal_graph_event();
        event.is_all_day = true;
        event.start = Some(DateTimeTimeZone {
            date_time: "2026-05-10T22:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.end = Some(DateTimeTimeZone {
            date_time: "2026-05-11T22:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.original_start = Some("2026-05-09T22:00:00Z".to_string());
        event.original_start_time_zone = Some("W. Europe Standard Time".to_string());

        let result = from_outlook(event, "me@example.com").unwrap();
        assert_eq!(
            result.recurrence_id.unwrap().as_event_time(),
            &EventTime::Date(NaiveDate::from_ymd_opt(2026, 5, 10).unwrap())
        );
    }

    #[test]
    fn all_day_event_at_utc_midnight_keeps_date_in_utc_minus_zone() {
        // Unshifted all-day value: converting 00:00Z to Pacific would land on the previous day.
        let mut event = minimal_graph_event();
        event.is_all_day = true;
        event.start = Some(DateTimeTimeZone {
            date_time: "2026-05-10T00:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.end = Some(DateTimeTimeZone {
            date_time: "2026-05-11T00:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.original_start = Some("2026-05-10T00:00:00Z".to_string());
        event.original_start_time_zone = Some("Pacific Standard Time".to_string());

        let result = from_outlook(event, "me@example.com").unwrap();
        let may_10 = EventTime::Date(NaiveDate::from_ymd_opt(2026, 5, 10).unwrap());
        assert_eq!(result.start, may_10);
        assert_eq!(
            result.end,
            Some(EventTime::Date(
                NaiveDate::from_ymd_opt(2026, 5, 11).unwrap()
            ))
        );
        assert_eq!(result.recurrence_id.unwrap().as_event_time(), &may_10);
    }

    #[test]
    fn relative_monthly_multi_day_emits_bysetpos() {
        let mut event = minimal_graph_event();
        event.recurrence = Some(PatternedRecurrence {
            pattern: RecurrencePattern::RelativeMonthly {
                interval: 1,
                days_of_week: vec![
                    "monday".into(),
                    "tuesday".into(),
                    "wednesday".into(),
                    "thursday".into(),
                    "friday".into(),
                ],
                index: "last".into(),
            },
            range: RecurrenceRange::NoEnd {
                start_date: "2026-05-29".into(),
                recurrence_time_zone: None,
            },
        });

        let result = from_outlook(event, "me@example.com").unwrap();
        assert_eq!(
            result.recurrence.unwrap().rrule,
            "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1"
        );
    }

    #[test]
    fn absolute_monthly_day_31_emits_clamped_bysetpos() {
        let mut event = minimal_graph_event();
        event.recurrence = Some(PatternedRecurrence {
            pattern: RecurrencePattern::AbsoluteMonthly {
                interval: 1,
                day_of_month: 31,
            },
            range: RecurrenceRange::NoEnd {
                start_date: "2026-05-31".into(),
                recurrence_time_zone: None,
            },
        });

        let result = from_outlook(event, "me@example.com").unwrap();
        assert_eq!(
            result.recurrence.unwrap().rrule,
            "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1"
        );
    }

    #[test]
    fn weekly_interval_gt_1_emits_wkst() {
        let mut event = minimal_graph_event();
        event.recurrence = Some(PatternedRecurrence {
            pattern: RecurrencePattern::Weekly {
                interval: 2,
                days_of_week: vec!["sunday".into(), "monday".into()],
                first_day_of_week: "sunday".into(),
            },
            range: RecurrenceRange::NoEnd {
                start_date: "2026-05-03".into(),
                recurrence_time_zone: None,
            },
        });

        let result = from_outlook(event, "me@example.com").unwrap();
        assert_eq!(
            result.recurrence.unwrap().rrule,
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=SU,MO;WKST=SU"
        );
    }

    #[test]
    fn weekly_first_day_of_week_round_trips_at_interval_1() {
        for (first_day, rrule) in [
            ("sunday", "FREQ=WEEKLY;BYDAY=MO;WKST=SU"),
            ("monday", "FREQ=WEEKLY;BYDAY=MO"),
        ] {
            let mut event = minimal_graph_event();
            event.recurrence = Some(PatternedRecurrence {
                pattern: RecurrencePattern::Weekly {
                    interval: 1,
                    days_of_week: vec!["monday".into()],
                    first_day_of_week: first_day.into(),
                },
                range: RecurrenceRange::NoEnd {
                    start_date: "2026-05-04".into(),
                    recurrence_time_zone: None,
                },
            });

            let result = from_outlook(event, "me@example.com").unwrap();
            assert_eq!(result.recurrence.as_ref().unwrap().rrule, rrule);

            let pushed = crate::outlook_event::to_outlook::to_outlook(&result);
            let Some(RecurrencePattern::Weekly {
                first_day_of_week, ..
            }) = pushed.recurrence.map(|r| r.pattern)
            else {
                panic!("expected a weekly pattern");
            };
            assert_eq!(first_day_of_week, first_day);
        }
    }

    #[test]
    fn absolute_yearly_only_clamps_months_shorter_than_day() {
        let mut nye = minimal_graph_event();
        nye.recurrence = Some(PatternedRecurrence {
            pattern: RecurrencePattern::AbsoluteYearly {
                interval: 1,
                day_of_month: 31,
                month: 12,
            },
            range: RecurrenceRange::NoEnd {
                start_date: "2026-12-31".into(),
                recurrence_time_zone: None,
            },
        });
        let nye_event = from_outlook(nye, "me@example.com").unwrap();
        assert_eq!(
            nye_event.recurrence.unwrap().rrule,
            "FREQ=YEARLY;BYMONTHDAY=31;BYMONTH=12"
        );

        let mut leap = minimal_graph_event();
        leap.recurrence = Some(PatternedRecurrence {
            pattern: RecurrencePattern::AbsoluteYearly {
                interval: 1,
                day_of_month: 29,
                month: 2,
            },
            range: RecurrenceRange::NoEnd {
                start_date: "2028-02-29".into(),
                recurrence_time_zone: None,
            },
        });
        let leap_event = from_outlook(leap, "me@example.com").unwrap();
        assert_eq!(
            leap_event.recurrence.unwrap().rrule,
            "FREQ=YEARLY;BYMONTHDAY=28,29;BYSETPOS=-1;BYMONTH=2"
        );
    }

    #[test]
    fn organizer_response_maps_to_accepted() {
        assert_eq!(
            outlook_to_participation_status("organizer"),
            Some(ParticipationStatus::Accepted)
        );
    }

    // Graph omits deleted occurrences from `/instances`; only the master's
    // `cancelledOccurrences` records them (#82).
    #[test]
    fn cancelled_occurrences_become_exdates_in_series_timezone() {
        let mut parsed: GraphEvent = serde_json::from_str(SERIES_MASTER_JSON).unwrap();
        parsed.original_start_time_zone = Some("GMT Standard Time".to_string());
        parsed.cancelled_occurrences = vec![
            "OID.AAMkAD-master-id.2026-05-02".to_string(),
            "OID.AAMkAD-master-id.2026-11-05".to_string(),
            "garbage".to_string(),
        ];

        let event = from_outlook(parsed, "me@example.com").unwrap();
        let exdates = event.recurrence.unwrap().exdates;

        let zoned = |s: &str| EventTime::DateTimeZoned {
            datetime: NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").unwrap(),
            tzid: "Europe/London".to_string(),
        };
        // 16:00Z is 17:00 BST; the November EXDATE keeps 17:00 local (GMT).
        assert_eq!(
            exdates,
            vec![zoned("2026-05-02T17:00:00"), zoned("2026-11-05T17:00:00")]
        );
    }

    #[test]
    fn cancelled_all_day_occurrence_becomes_date_exdate() {
        let mut parsed: GraphEvent = serde_json::from_str(SERIES_MASTER_JSON).unwrap();
        parsed.is_all_day = true;
        parsed.cancelled_occurrences = vec!["OID.AAMkAD-master-id.2026-05-03".to_string()];

        let event = from_outlook(parsed, "me@example.com").unwrap();

        assert_eq!(
            event.recurrence.unwrap().exdates,
            vec![EventTime::Date(
                NaiveDate::from_ymd_opt(2026, 5, 3).unwrap()
            )]
        );
    }

    #[test]
    fn cancelled_occurrences_deserialize_from_series_master() {
        let json = SERIES_MASTER_JSON.replacen(
            r#""type": "seriesMaster","#,
            r#""type": "seriesMaster", "cancelledOccurrences": ["OID.AAMkAD-master-id.2026-05-02"],"#,
            1,
        );
        let parsed: GraphEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed.cancelled_occurrences,
            vec!["OID.AAMkAD-master-id.2026-05-02"]
        );
    }

    #[test]
    fn html_body_keeps_original_in_x_alt_desc_and_normalizes_description() {
        // Outlook bodies are HTML by default and arrive full of `\r\n`
        // between tags. We want a clean plaintext DESCRIPTION for ls/grep,
        // and the original markup preserved in X-ALT-DESC so a round-trip
        // back to Outlook keeps the formatting (bold, color, images).
        let mut event = minimal_graph_event();
        let html = "<html>\r\n<body>\r\n<div>Here's a <b>fun</b>&nbsp;little tricky thing to <span style=\"color:red\">decode</span>!</div>\r\n</body>\r\n</html>";
        event.body = Some(GraphBody {
            content: html.to_string(),
            content_type: "html".to_string(),
        });

        let result = from_outlook(event, "me@example.com").unwrap();

        assert_eq!(
            result.description.as_deref(),
            Some("Here's a fun little tricky thing to decode!"),
            "DESCRIPTION should be normalized plaintext"
        );
        let alt = result
            .x_properties
            .iter()
            .find(|p| p.name == "X-ALT-DESC")
            .expect("X-ALT-DESC must be set when body is HTML");
        assert_eq!(alt.value, html, "X-ALT-DESC must hold the unmodified HTML");
        assert!(
            alt.params
                .iter()
                .any(|(k, v)| k == "FMTTYPE" && v == "text/html"),
            "X-ALT-DESC must carry FMTTYPE=text/html"
        );
        assert!(
            alt.params.iter().any(|(k, v)| k == "VALUE" && v == "TEXT"),
            "X-ALT-DESC must carry VALUE=TEXT for proper escape on .ics write"
        );
    }

    #[test]
    fn html_body_with_only_whitespace_is_dropped() {
        // Outlook auto-generates a near-empty HTML body (just &nbsp; and
        // tags) for events created without a description. That should
        // collapse to no description at all rather than leaking a wall of
        // empty markup into X-ALT-DESC.
        let mut event = minimal_graph_event();
        event.body = Some(GraphBody {
            content: "<html><body><div>&nbsp;</div></body></html>".to_string(),
            content_type: "html".to_string(),
        });

        let result = from_outlook(event, "me@example.com").unwrap();
        assert!(result.description.is_none());
        assert!(
            result.x_properties.iter().all(|p| p.name != "X-ALT-DESC"),
            "no X-ALT-DESC should be set when the HTML body is empty"
        );
    }

    #[test]
    fn image_only_html_body_round_trips_through_patch() {
        let mut event = minimal_graph_event();
        let html = r#"<html><body><img src="cid:flyer"></body></html>"#;
        event.body = Some(GraphBody {
            content: html.to_string(),
            content_type: "html".to_string(),
        });

        let result = from_outlook(event, "me@example.com").unwrap();
        assert!(result.description.is_none());
        assert_eq!(result.x_property("X-ALT-DESC"), Some(html));

        let body = crate::outlook_event::to_outlook::to_outlook(&result)
            .body
            .unwrap();
        assert_eq!(body.content_type, "html");
        assert_eq!(body.content, html);
    }

    #[test]
    fn plain_text_body_does_not_set_x_alt_desc() {
        // If Outlook ever returns a `text` body, there's no HTML to preserve.
        let mut event = minimal_graph_event();
        event.body = Some(GraphBody {
            content: "just plain text".to_string(),
            content_type: "text".to_string(),
        });

        let result = from_outlook(event, "me@example.com").unwrap();
        assert_eq!(result.description.as_deref(), Some("just plain text"));
        assert!(result.x_properties.iter().all(|p| p.name != "X-ALT-DESC"));
    }

    #[test]
    fn owner_status_from_response_status_overrides_attendee_none() {
        // Graph API returns "none" for all attendees in the attendees array,
        // but the top-level responseStatus correctly reflects the owner's response.
        let mut event = minimal_graph_event();
        event.organizer = Some(GraphRecipient {
            email_address: EmailAddress {
                name: "Organizer".to_string(),
                address: "organizer@example.com".to_string(),
            },
        });
        event.attendees = vec![
            GraphAttendee {
                email_address: EmailAddress {
                    name: "Organizer".to_string(),
                    address: "organizer@example.com".to_string(),
                },
                status: Some(ResponseStatus {
                    response: "none".to_string(),
                }),
                attendee_type: String::new(),
            },
            GraphAttendee {
                email_address: EmailAddress {
                    name: "Me".to_string(),
                    address: "me@example.com".to_string(),
                },
                status: Some(ResponseStatus {
                    response: "none".to_string(),
                }),
                attendee_type: String::new(),
            },
        ];
        event.response_status = Some(ResponseStatus {
            response: "accepted".to_string(),
        });

        let result = from_outlook(event, "me@example.com").unwrap();

        // Owner's status should come from top-level responseStatus, not the attendee array
        let me = result
            .attendees
            .iter()
            .find(|a| a.email == "me@example.com")
            .unwrap();
        assert_eq!(me.status, Some(ParticipationStatus::Accepted));

        // Other attendees should still use their per-attendee status
        let organizer_attendee = result
            .attendees
            .iter()
            .find(|a| a.email == "organizer@example.com")
            .unwrap();
        assert_eq!(
            organizer_attendee.status,
            Some(ParticipationStatus::NeedsAction)
        );
    }

    #[test]
    fn utc_response_with_original_timezone_recovers_zoned_time() {
        // Regression: Graph defaults `start.timeZone` to UTC on read, but the
        // POST response echoes back the timezone we sent. Without using
        // `originalStartTimeZone` on read, an event created as
        // "12:00 Europe/London" lands locally as DateTimeZoned, then the next
        // status fetch sees DateTimeUtc(11:00Z) and the diff engine reports
        // a phantom "11:00 → 12:00" change.
        let mut event = minimal_graph_event();
        event.start = Some(DateTimeTimeZone {
            date_time: "2026-05-05T11:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.end = Some(DateTimeTimeZone {
            date_time: "2026-05-05T12:00:00.0000000".to_string(),
            time_zone: "UTC".to_string(),
        });
        event.original_start_time_zone = Some("GMT Standard Time".to_string());
        event.original_end_time_zone = Some("GMT Standard Time".to_string());

        let result = from_outlook(event, "me@example.com").unwrap();
        match result.start {
            EventTime::DateTimeZoned { datetime, tzid } => {
                assert_eq!(tzid, "Europe/London");
                assert_eq!(
                    datetime.format("%Y-%m-%dT%H:%M:%S").to_string(),
                    "2026-05-05T12:00:00"
                );
            }
            other => panic!("expected DateTimeZoned, got {other:?}"),
        }
        match result.end {
            Some(EventTime::DateTimeZoned { datetime, tzid }) => {
                assert_eq!(tzid, "Europe/London");
                assert_eq!(
                    datetime.format("%Y-%m-%dT%H:%M:%S").to_string(),
                    "2026-05-05T13:00:00"
                );
            }
            other => panic!("expected DateTimeZoned, got {other:?}"),
        }
    }

    #[test]
    fn utc_response_with_utc_original_stays_utc() {
        // If the event was actually created in UTC, keep it as DateTimeUtc.
        let mut event = minimal_graph_event();
        event.original_start_time_zone = Some("UTC".to_string());
        event.original_end_time_zone = Some("UTC".to_string());

        let result = from_outlook(event, "me@example.com").unwrap();
        assert!(matches!(result.start, EventTime::DateTimeUtc(_)));
    }

    #[test]
    fn utc_response_with_unknown_original_falls_back_to_utc() {
        // An unmappable Windows zone name (or a tzone://Microsoft/Custom
        // legacy value) shouldn't crash — fall back to UTC rather than
        // producing a DateTimeZoned with an unparseable tzid.
        let mut event = minimal_graph_event();
        event.original_start_time_zone = Some("tzone://Microsoft/Custom".to_string());
        event.original_end_time_zone = Some("tzone://Microsoft/Custom".to_string());

        let result = from_outlook(event, "me@example.com").unwrap();
        assert!(matches!(result.start, EventTime::DateTimeUtc(_)));
    }
}
