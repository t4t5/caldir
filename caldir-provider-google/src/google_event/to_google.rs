use anyhow::{Result, ensure};
use caldir_core::{
    Attendee, Availability, Event, EventTime, Organizer, ParticipationStatus, Recurrence, Status,
    Visibility,
};
use serde_json::{Map, Value, json};

use crate::constants::{
    GOOGLE_COLOR_ID_PROPERTY, GOOGLE_DEFAULT_REMINDERS_PROPERTY, GOOGLE_EVENT_TYPE_PROPERTY,
};

/// Build a clean Google Calendar POST (`insert` / `import`) JSON body.
///
/// Serializes only fields we actually own — never `google-calendar`'s
/// `Default::default()` booleans (`guestsCanInviteOthers: false`, etc.),
/// and preserves literal `"minutes": 0` reminders.
pub fn to_google_create_body(event: &Event, organizer: Option<&Organizer>) -> Result<Value> {
    let mut body = Map::new();
    body.insert("iCalUID".into(), json!(event.uid.as_str()));

    if let Some(summary) = event.summary.as_deref().filter(|s| !s.is_empty()) {
        body.insert("summary".into(), json!(summary));
    }
    if let Some(description) = event.description.as_deref().filter(|s| !s.is_empty()) {
        body.insert("description".into(), json!(description));
    }
    if let Some(location) = event.location.as_deref().filter(|s| !s.is_empty()) {
        body.insert("location".into(), json!(location));
    }

    body.insert(
        "start".into(),
        event_time_to_google_value(&event.start, false),
    );
    body.insert(
        "end".into(),
        event_time_to_google_value(event.end.as_ref().unwrap_or(&event.start), false),
    );
    body.insert("status".into(), json!(status_to_google(event.status)));
    body.insert(
        "transparency".into(),
        json!(availability_to_google(event.availability)),
    );
    body.insert(
        "visibility".into(),
        json!(visibility_to_google(event.visibility)),
    );
    body.insert("reminders".into(), validated_reminders_value(event, None)?);

    if !event.attendees.is_empty() {
        let attendees: Vec<Value> = event
            .attendees
            .iter()
            .map(attendee_to_google_value)
            .collect();
        body.insert("attendees".into(), Value::Array(attendees));
    }
    if let Some(ref rec) = event.recurrence {
        body.insert("recurrence".into(), json!(recurrence_to_google(rec)));
    }
    if let Some(ref rid) = event.recurrence_id {
        body.insert(
            "originalStartTime".into(),
            event_time_to_google_value(rid.as_event_time(), false),
        );
    }
    if event.sequence != 0 {
        body.insert("sequence".into(), json!(event.sequence));
    }
    if let Some(color_id) = event
        .x_property(GOOGLE_COLOR_ID_PROPERTY)
        .filter(|c| !c.is_empty())
    {
        body.insert("colorId".into(), json!(color_id));
    }
    if let Some(conference_data) = conference_data_value(event)? {
        body.insert("conferenceData".into(), conference_data);
    }
    if let Some(organizer) = organizer {
        body.insert("organizer".into(), organizer_to_google_value(organizer));
    }

    Ok(Value::Object(body))
}

/// Build a Google Calendar PATCH JSON body for organizer/own events.
///
/// Explicitly sends `null` for cleared scalar fields (`summary`, `description`,
/// `location`, `colorId`) and `[]` when clearing recurrence on a non-override
/// event, omits `attendees` and `guestsCan*`, and preserves remote reminder
/// methods (`email` vs `popup`) when `remote_reminders` is provided.
pub fn to_google_patch_body(
    event: &Event,
    remote_reminders: Option<&google_calendar::types::Reminders>,
) -> Result<Value> {
    let reminders = validated_reminders_value(event, remote_reminders)?;

    if event.x_property(GOOGLE_EVENT_TYPE_PROPERTY) == Some("birthday") {
        let mut body = Map::new();
        body.insert(
            "summary".into(),
            event
                .summary
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| json!(s))
                .unwrap_or(Value::Null),
        );
        body.insert(
            "colorId".into(),
            event
                .x_property(GOOGLE_COLOR_ID_PROPERTY)
                .filter(|c| !c.is_empty())
                .map(|c| json!(c))
                .unwrap_or(Value::Null),
        );
        body.insert("reminders".into(), reminders);
        return Ok(Value::Object(body));
    }

    let mut body = Map::new();
    body.insert(
        "summary".into(),
        event
            .summary
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    body.insert(
        "description".into(),
        event
            .description
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    body.insert(
        "location".into(),
        event
            .location
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    body.insert(
        "start".into(),
        event_time_to_google_value(&event.start, true),
    );
    body.insert(
        "end".into(),
        event_time_to_google_value(event.end.as_ref().unwrap_or(&event.start), true),
    );
    body.insert("status".into(), json!(status_to_google(event.status)));
    body.insert(
        "transparency".into(),
        json!(availability_to_google(event.availability)),
    );
    body.insert(
        "visibility".into(),
        json!(visibility_to_google(event.visibility)),
    );
    body.insert("reminders".into(), reminders);
    body.insert("sequence".into(), json!(event.sequence));
    body.insert(
        "colorId".into(),
        event
            .x_property(GOOGLE_COLOR_ID_PROPERTY)
            .filter(|c| !c.is_empty())
            .map(|c| json!(c))
            .unwrap_or(Value::Null),
    );

    if let Some(ref rec) = event.recurrence {
        body.insert("recurrence".into(), json!(recurrence_to_google(rec)));
    } else if event.recurrence_id.is_none() {
        body.insert("recurrence".into(), json!([]));
    }

    if let Some(conference_data) = conference_data_value(event)? {
        body.insert("conferenceData".into(), conference_data);
    }

    Ok(Value::Object(body))
}

pub fn organizer_to_google_value(organizer: &Organizer) -> Value {
    let mut map = Map::new();
    map.insert("email".into(), json!(organizer.email));
    if let Some(name) = organizer.name.as_deref().filter(|s| !s.is_empty()) {
        map.insert("displayName".into(), json!(name));
    }
    Value::Object(map)
}

/// Validate Google's reminder limits (≤ 5 overrides, 0..=40320 minutes) and
/// serialize `reminders`, preserving remote `email`/`popup` methods on match.
pub fn validated_reminders_value(
    event: &Event,
    remote: Option<&google_calendar::types::Reminders>,
) -> Result<Value> {
    let offsets = validate_reminder_offsets(event)?;
    let use_default = offsets.is_empty() && uses_default_reminders(event);
    if use_default {
        return Ok(json!({ "useDefault": true }));
    }

    let mut remote_overrides: Vec<_> = remote
        .into_iter()
        .flat_map(|reminders| &reminders.overrides)
        .collect();
    remote_overrides.sort_by_key(|reminder| (reminder.minutes, &reminder.method));

    let overrides: Vec<Value> = offsets
        .into_iter()
        .map(|minutes| {
            let method = remote_overrides
                .iter()
                .position(|reminder| reminder.minutes == minutes)
                .map(|index| remote_overrides.remove(index).method.as_str())
                .unwrap_or("popup");
            json!({ "method": method, "minutes": minutes })
        })
        .collect();

    Ok(json!({
        "useDefault": false,
        "overrides": overrides,
    }))
}

pub(crate) fn validate_reminder_offsets(event: &Event) -> Result<Vec<i64>> {
    let mut offsets: Vec<_> = event
        .reminders
        .iter()
        .map(|reminder| reminder.minutes_before_start)
        .collect();
    ensure!(
        offsets.len() <= 5,
        "Google supports at most 5 reminder overrides; remove {} reminder(s)",
        offsets.len().saturating_sub(5)
    );
    for minutes in &offsets {
        ensure!(
            (0..=40320).contains(minutes),
            "Google reminder offset {minutes} is unsupported; use 0 to 40320 minutes before the event"
        );
    }
    offsets.sort_unstable();
    Ok(offsets)
}

pub(crate) fn uses_default_reminders(event: &Event) -> bool {
    event
        .x_property(GOOGLE_DEFAULT_REMINDERS_PROPERTY)
        .is_some_and(|value| value.eq_ignore_ascii_case("TRUE"))
}

fn status_to_google(status: Status) -> &'static str {
    match status {
        Status::Confirmed => "confirmed",
        Status::Tentative => "tentative",
        Status::Cancelled => "cancelled",
    }
}

fn availability_to_google(availability: Availability) -> &'static str {
    match availability {
        Availability::Busy => "opaque",
        Availability::Free => "transparent",
    }
}

// None → "default" (inherit calendar visibility); Some(Public) → "public".
fn visibility_to_google(visibility: Option<Visibility>) -> &'static str {
    match visibility {
        None => "default",
        Some(Visibility::Public) => "public",
        Some(Visibility::Private) => "private",
        Some(Visibility::Confidential) => "confidential",
    }
}

fn attendee_to_google_value(attendee: &Attendee) -> Value {
    let mut map = Map::new();
    map.insert("email".into(), json!(attendee.email));
    if let Some(name) = attendee.name.as_deref().filter(|s| !s.is_empty()) {
        map.insert("displayName".into(), json!(name));
    }
    map.insert(
        "responseStatus".into(),
        json!(
            attendee
                .status
                .map(participation_status_to_google)
                .unwrap_or("needsAction")
        ),
    );
    Value::Object(map)
}

fn conference_data_value(event: &Event) -> Result<Option<Value>> {
    let Some(cd) = event.x_property("X-GOOGLE-CONFERENCE").and_then(|url| {
        google_meet_conference_data(url, &format!("{}-{}", event.uid.as_str(), event.sequence))
    }) else {
        return Ok(None);
    };
    Ok(Some(serde_json::to_value(cd)?))
}

fn google_meet_conference_data(
    url: &str,
    request_id: &str,
) -> Option<google_calendar::types::ConferenceData> {
    if url.trim().is_empty() {
        return Some(google_calendar::types::ConferenceData {
            conference_id: String::new(),
            conference_solution: None,
            entry_points: Vec::new(),
            create_request: Some(google_calendar::types::CreateConferenceRequest {
                conference_solution_key: Some(google_calendar::types::ConferenceSolutionKey {
                    type_: "hangoutsMeet".to_string(),
                }),
                request_id: request_id.to_string(),
                status: None,
            }),
            notes: String::new(),
            parameters: None,
            signature: String::new(),
        });
    }

    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("meet.google.com") {
        return None;
    }

    let mut path_segments = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty());
    let conference_id = path_segments.next()?;
    if path_segments.next().is_some() {
        return None;
    }

    Some(google_calendar::types::ConferenceData {
        conference_id: conference_id.to_string(),
        conference_solution: Some(google_calendar::types::ConferenceSolution {
            icon_uri: String::new(),
            key: Some(google_calendar::types::ConferenceSolutionKey {
                type_: "hangoutsMeet".to_string(),
            }),
            name: String::new(),
        }),
        entry_points: vec![google_calendar::types::EntryPoint {
            access_code: String::new(),
            entry_point_features: Vec::new(),
            entry_point_type: "video".to_string(),
            label: String::new(),
            meeting_code: String::new(),
            passcode: String::new(),
            password: String::new(),
            pin: String::new(),
            region_code: String::new(),
            uri: url.to_string(),
        }],
        create_request: None,
        notes: String::new(),
        parameters: None,
        signature: String::new(),
    })
}

fn event_time_to_google_value(time: &EventTime, clear_other: bool) -> Value {
    match time {
        EventTime::Date(d) => {
            if clear_other {
                json!({
                    "date": d.format("%Y-%m-%d").to_string(),
                    "dateTime": Value::Null,
                    "timeZone": Value::Null,
                })
            } else {
                json!({ "date": d.format("%Y-%m-%d").to_string() })
            }
        }
        EventTime::DateTimeUtc(dt) => {
            if clear_other {
                json!({
                    "dateTime": dt.to_rfc3339(),
                    "date": Value::Null,
                    "timeZone": Value::Null,
                })
            } else {
                json!({ "dateTime": dt.to_rfc3339() })
            }
        }
        EventTime::DateTimeFloating(dt) => {
            if clear_other {
                json!({
                    "dateTime": dt.and_utc().to_rfc3339(),
                    "date": Value::Null,
                    "timeZone": Value::Null,
                })
            } else {
                json!({ "dateTime": dt.and_utc().to_rfc3339() })
            }
        }
        EventTime::DateTimeZoned { tzid, .. } => {
            let utc = time.to_utc().to_rfc3339();
            if clear_other {
                json!({
                    "dateTime": utc,
                    "timeZone": tzid,
                    "date": Value::Null,
                })
            } else {
                json!({
                    "dateTime": utc,
                    "timeZone": tzid,
                })
            }
        }
    }
}

/// Convert a typed Recurrence into Google's Vec<String> format.
fn recurrence_to_google(rec: &Recurrence) -> Vec<String> {
    let mut result = vec![format!("RRULE:{}", rec.rrule)];
    for exdate in &rec.exdates {
        result.push(format_recurrence_date_for_google("EXDATE", exdate));
    }
    for rdate in &rec.rdates {
        result.push(format_recurrence_date_for_google("RDATE", rdate));
    }
    result
}

/// Format a single EventTime as an EXDATE or RDATE string for Google Calendar API.
fn format_recurrence_date_for_google(prop: &str, time: &EventTime) -> String {
    match time {
        EventTime::Date(d) => format!("{prop};VALUE=DATE:{}", d.format("%Y%m%d")),
        EventTime::DateTimeUtc(dt) => format!("{prop}:{}", dt.format("%Y%m%dT%H%M%SZ")),
        EventTime::DateTimeFloating(dt) => format!("{prop}:{}", dt.format("%Y%m%dT%H%M%S")),
        EventTime::DateTimeZoned { datetime, tzid } => {
            format!("{prop};TZID={tzid}:{}", datetime.format("%Y%m%dT%H%M%S"))
        }
    }
}

pub(crate) fn participation_status_to_google(status: ParticipationStatus) -> &'static str {
    match status {
        ParticipationStatus::Accepted => "accepted",
        ParticipationStatus::Declined => "declined",
        ParticipationStatus::Tentative => "tentative",
        ParticipationStatus::NeedsAction => "needsAction",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caldir_core::{Event, EventTime, RecurrenceId, Reminder, Visibility, XProperty};
    use chrono::{NaiveDate, TimeZone, Utc};

    fn sample_event() -> Event {
        Event::new(
            "Test",
            EventTime::DateTimeFloating(
                NaiveDate::from_ymd_opt(2026, 1, 1)
                    .unwrap()
                    .and_hms_opt(12, 0, 0)
                    .unwrap(),
            ),
        )
    }

    #[test]
    fn create_body_preserves_literal_zero_minute_reminder() {
        let mut event = sample_event();
        event.reminders = vec![
            Reminder {
                minutes_before_start: 0,
            },
            Reminder {
                minutes_before_start: 15,
            },
        ];

        let body = to_google_create_body(&event, None).unwrap();
        let serialized = serde_json::to_string(&body).unwrap();

        assert!(serialized.contains("\"minutes\":0"), "{serialized}");
        assert_eq!(
            body["reminders"],
            json!({
                "useDefault": false,
                "overrides": [
                    {"method": "popup", "minutes": 0},
                    {"method": "popup", "minutes": 15},
                ]
            })
        );
    }

    #[test]
    fn create_and_patch_bodies_omit_default_guest_permission_booleans() {
        let event = sample_event();

        for body in [
            to_google_create_body(&event, None).unwrap(),
            to_google_patch_body(&event, None).unwrap(),
        ] {
            assert!(body.get("guestsCanInviteOthers").is_none());
            assert!(body.get("guestsCanModify").is_none());
            assert!(body.get("guestsCanSeeOtherGuests").is_none());
            assert!(body.get("anyoneCanAddSelf").is_none());
            assert!(body.get("locked").is_none());
        }
    }

    #[test]
    fn patch_body_explicitly_clears_removed_fields_with_null_and_empty_recurrence() {
        let mut event = sample_event();
        event.summary = None;
        event.description = None;
        event.location = None;
        event.recurrence = None;

        let body = to_google_patch_body(&event, None).unwrap();

        assert_eq!(body.get("summary"), Some(&Value::Null));
        assert_eq!(body.get("description"), Some(&Value::Null));
        assert_eq!(body.get("location"), Some(&Value::Null));
        assert_eq!(body.get("colorId"), Some(&Value::Null));
        assert_eq!(body.get("recurrence"), Some(&json!([])));
        assert!(body.get("conferenceData").is_none());
    }

    #[test]
    fn patch_body_for_recurring_override_omits_recurrence() {
        let start = EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 7, 10, 9, 0, 0).unwrap());
        let mut event = Event::new("Override", start.clone());
        event.recurrence_id = Some(RecurrenceId::from_event_time(start));

        let body = to_google_patch_body(&event, None).unwrap();

        assert!(body.get("recurrence").is_none());
    }

    #[test]
    fn patch_body_preserves_remote_email_reminder_methods() {
        let mut event = sample_event();
        event.reminders = vec![Reminder::from_minutes(0), Reminder::from_minutes(30)];
        let remote = google_calendar::types::Reminders {
            use_default: false,
            overrides: vec![google_calendar::types::EventReminder {
                method: "email".into(),
                minutes: 30,
            }],
        };

        let body = to_google_patch_body(&event, Some(&remote)).unwrap();

        assert_eq!(
            body["reminders"],
            json!({
                "useDefault": false,
                "overrides": [
                    {"method": "popup", "minutes": 0},
                    {"method": "email", "minutes": 30},
                ]
            })
        );
    }

    #[test]
    fn create_and_patch_reject_invalid_reminder_limits() {
        for offsets in [vec![-1], vec![40321], vec![5; 6]] {
            let mut event = sample_event();
            event.reminders = offsets.into_iter().map(Reminder::from_minutes).collect();
            assert!(to_google_create_body(&event, None).is_err());
            assert!(to_google_patch_body(&event, None).is_err());
        }
    }

    #[test]
    fn recurrence_round_trips_rdates() {
        let mut rec = Recurrence::new("FREQ=WEEKLY;BYDAY=FR");
        rec.exdates = vec![EventTime::Date(
            NaiveDate::from_ymd_opt(2026, 1, 23).unwrap(),
        )];
        rec.rdates = vec![
            EventTime::DateTimeZoned {
                datetime: NaiveDate::from_ymd_opt(2026, 1, 26)
                    .unwrap()
                    .and_hms_opt(16, 0, 0)
                    .unwrap(),
                tzid: "Europe/Oslo".into(),
            },
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 2, 1).unwrap()),
        ];
        let mut event = sample_event();
        event.recurrence = Some(rec);

        let body = to_google_create_body(&event, None).unwrap();

        assert_eq!(
            body["recurrence"],
            json!([
                "RRULE:FREQ=WEEKLY;BYDAY=FR",
                "EXDATE;VALUE=DATE:20260123",
                "RDATE;TZID=Europe/Oslo:20260126T160000",
                "RDATE;VALUE=DATE:20260201",
            ])
        );
    }

    #[test]
    fn nonzero_reminder_is_sent_to_google() {
        let mut event = sample_event();
        event.reminders = vec![Reminder {
            minutes_before_start: 30,
        }];

        let body = to_google_create_body(&event, None).unwrap();

        assert_eq!(
            body["reminders"],
            json!({
                "useDefault": false,
                "overrides": [{"method": "popup", "minutes": 30}],
            })
        );
    }

    #[test]
    fn no_valarm_and_no_marker_sends_no_reminders() {
        let event = sample_event();
        assert!(event.reminders.is_empty());

        let body = to_google_create_body(&event, None).unwrap();

        assert_eq!(
            body["reminders"],
            json!({"useDefault": false, "overrides": []})
        );
    }

    #[test]
    fn default_reminders_marker_sends_use_default_true() {
        let mut event = sample_event();
        event.x_properties = vec![XProperty::new(GOOGLE_DEFAULT_REMINDERS_PROPERTY, "TRUE")];

        let body = to_google_create_body(&event, None).unwrap();

        assert_eq!(body["reminders"], json!({"useDefault": true}));
    }

    #[test]
    fn marker_false_sends_no_reminders() {
        let mut event = sample_event();
        event.x_properties = vec![XProperty::new(GOOGLE_DEFAULT_REMINDERS_PROPERTY, "FALSE")];

        let body = to_google_create_body(&event, None).unwrap();

        assert_eq!(
            body["reminders"],
            json!({"useDefault": false, "overrides": []})
        );
    }

    #[test]
    fn marker_value_is_case_insensitive() {
        let mut event = sample_event();
        event.x_properties = vec![XProperty::new(GOOGLE_DEFAULT_REMINDERS_PROPERTY, "true")];

        let body = to_google_create_body(&event, None).unwrap();

        assert_eq!(body["reminders"], json!({"useDefault": true}));
    }

    #[test]
    fn valarms_win_over_default_reminders_marker() {
        let mut event = sample_event();
        event.reminders = vec![Reminder {
            minutes_before_start: 20,
        }];
        event.x_properties = vec![XProperty::new(GOOGLE_DEFAULT_REMINDERS_PROPERTY, "TRUE")];

        let body = to_google_create_body(&event, None).unwrap();

        assert_eq!(
            body["reminders"],
            json!({
                "useDefault": false,
                "overrides": [{"method": "popup", "minutes": 20}],
            })
        );
    }

    #[test]
    fn no_reminders_serialise_with_explicit_use_default_false() {
        let event = sample_event();
        let reminders = validated_reminders_value(&event, None).unwrap();

        assert_eq!(reminders, json!({"useDefault": false, "overrides": []}));
    }

    #[test]
    fn google_meet_x_property_populates_conference_data() {
        let url = "https://meet.google.com/abc-defg-hij";
        let mut event = sample_event();
        event.x_properties = vec![XProperty::new("X-GOOGLE-CONFERENCE", url)];

        let body = to_google_create_body(&event, None).unwrap();
        let conference = &body["conferenceData"];

        assert_eq!(conference["conferenceId"], "abc-defg-hij");
        assert_eq!(
            conference["conferenceSolution"]["key"]["type"],
            "hangoutsMeet"
        );
        assert_eq!(conference["entryPoints"][0]["entryPointType"], "video");
        assert_eq!(conference["entryPoints"][0]["uri"], url);
        assert!(conference.get("createRequest").is_none());
    }

    #[test]
    fn empty_google_meet_x_property_requests_conference_creation() {
        let mut event = sample_event();
        event.sequence = 3;
        event.x_properties = vec![XProperty::new("X-GOOGLE-CONFERENCE", "")];
        let expected_request_id = format!("{}-3", event.uid.as_str());

        let body = to_google_create_body(&event, None).unwrap();
        let request = &body["conferenceData"]["createRequest"];

        assert_eq!(request["requestId"], expected_request_id);
        assert_eq!(request["conferenceSolutionKey"]["type"], "hangoutsMeet");
    }

    #[test]
    fn whitespace_google_meet_x_property_requests_conference_creation() {
        let mut event = sample_event();
        event.x_properties = vec![XProperty::new("X-GOOGLE-CONFERENCE", " \t ")];

        let body = to_google_create_body(&event, None).unwrap();

        assert!(body["conferenceData"].get("createRequest").is_some());
    }

    #[test]
    fn non_google_meet_x_property_does_not_populate_conference_data() {
        let mut event = sample_event();
        event.x_properties = vec![XProperty::new(
            "X-GOOGLE-CONFERENCE",
            "https://zoom.us/j/123456789",
        )];

        assert!(
            to_google_create_body(&event, None)
                .unwrap()
                .get("conferenceData")
                .is_none()
        );
    }

    #[test]
    fn event_without_conference_x_property_has_no_conference_data() {
        assert!(
            to_google_create_body(&sample_event(), None)
                .unwrap()
                .get("conferenceData")
                .is_none()
        );
    }

    #[test]
    fn private_visibility_serializes_as_private() {
        let mut event = sample_event();
        event.visibility = Some(Visibility::Private);

        assert_eq!(
            to_google_create_body(&event, None).unwrap()["visibility"],
            "private"
        );
    }

    #[test]
    fn confidential_visibility_serializes_as_confidential() {
        let mut event = sample_event();
        event.visibility = Some(Visibility::Confidential);

        assert_eq!(
            to_google_create_body(&event, None).unwrap()["visibility"],
            "confidential"
        );
    }

    #[test]
    fn unspecified_visibility_serializes_as_default() {
        let mut event = sample_event();
        event.visibility = None;

        assert_eq!(
            to_google_create_body(&event, None).unwrap()["visibility"],
            "default"
        );
    }

    #[test]
    fn public_visibility_serializes_as_public() {
        let mut event = sample_event();
        event.visibility = Some(Visibility::Public);

        assert_eq!(
            to_google_create_body(&event, None).unwrap()["visibility"],
            "public"
        );
    }
}
