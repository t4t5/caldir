use anyhow::Result;
use caldir_core::{
    Attendee, Availability, Event, EventTime, EventUid, Organizer, ParticipationStatus, Recurrence,
    RecurrenceId, Reminder, Status, Visibility, XProperty,
};

use crate::constants::{
    GOOGLE_COLOR_ID_PROPERTY, GOOGLE_DEFAULT_REMINDERS_PROPERTY, GOOGLE_EVENT_ID_PROPERTY,
    GOOGLE_EVENT_TYPE_PROPERTY,
};

pub trait FromGoogle {
    fn from_google(event: google_calendar::types::Event) -> Result<Self>
    where
        Self: Sized,
    {
        Self::from_google_with_tz(event, None)
    }

    fn from_google_with_tz(
        event: google_calendar::types::Event,
        calendar_tz: Option<&str>,
    ) -> Result<Self>
    where
        Self: Sized;
}

impl FromGoogle for Event {
    fn from_google_with_tz(
        event: google_calendar::types::Event,
        calendar_tz: Option<&str>,
    ) -> Result<Self> {
        let start = google_dt_to_event_time_with_tz(event.start.as_ref(), calendar_tz).ok_or_else(
            || anyhow::anyhow!("Event has no start time ({})", describe_event(&event)),
        )?;

        let end = google_dt_to_event_time_with_tz(event.end.as_ref(), calendar_tz)
            .ok_or_else(|| anyhow::anyhow!("Event has no end time ({})", describe_event(&event)))?;

        let status = match event.status.as_str() {
            "tentative" => Status::Tentative,
            "cancelled" => Status::Cancelled,
            _ => Status::Confirmed,
        };

        let recurrence = parse_google_recurrence(&event.recurrence);

        let original_start_fallback = event
            .start
            .as_ref()
            .map(|s| s.time_zone.as_str())
            .filter(|tz| !tz.is_empty())
            .or(calendar_tz);
        let recurrence_id = google_dt_to_event_time_with_tz(
            event.original_start_time.as_ref(),
            original_start_fallback,
        )
        .map(RecurrenceId::from_event_time);

        // Overrides become VALARMs. The default state is carried separately so
        // the local file does not pin today's calendar defaults.
        let use_default_reminders = event.reminders.as_ref().is_some_and(|r| r.use_default);
        let reminders: Vec<Reminder> = if let Some(ref rem) = event.reminders {
            rem.overrides
                .iter()
                .map(|r| Reminder {
                    minutes_before_start: r.minutes,
                })
                .collect()
        } else {
            Vec::new()
        };

        let availability = if event.transparency == "transparent" {
            Availability::Free
        } else {
            Availability::Busy
        };

        // "default"/omitted = inherit calendar visibility → None (unspecified),
        // distinct from an explicit "public".
        let visibility = match event.visibility.as_str() {
            "public" => Some(Visibility::Public),
            "private" => Some(Visibility::Private),
            "confidential" => Some(Visibility::Confidential),
            _ => None,
        };

        let organizer = event.organizer.as_ref().map(|o| Organizer {
            email: o.email.clone(),
            name: if o.display_name.is_empty() {
                None
            } else {
                Some(o.display_name.clone())
            },
        });

        let attendees: Vec<Attendee> = event
            .attendees
            .iter()
            .map(|a| Attendee {
                email: a.email.clone(),
                name: if a.display_name.is_empty() {
                    None
                } else {
                    Some(a.display_name.clone())
                },
                status: google_to_participation_status(&a.response_status),
            })
            .collect();

        let conference_url = event
            .conference_data
            .as_ref()
            .and_then(|cd| {
                cd.entry_points
                    .iter()
                    .find(|ep| ep.entry_point_type == "video" && !ep.uri.is_empty())
                    .map(|ep| ep.uri.clone())
            })
            .or_else(|| (!event.hangout_link.is_empty()).then(|| event.hangout_link.clone()));

        let mut x_properties = Vec::new();
        // Store Google's event ID for API calls (updates, deletes)
        x_properties.push(XProperty::new(GOOGLE_EVENT_ID_PROPERTY, event.id));
        if let Some(ref url) = conference_url {
            x_properties.push(XProperty::new("X-GOOGLE-CONFERENCE", url));
        }
        if !event.color_id.is_empty() {
            x_properties.push(XProperty::new(GOOGLE_COLOR_ID_PROPERTY, event.color_id));
        }
        if !event.event_type.is_empty() && event.event_type != "default" {
            x_properties.push(XProperty::new(GOOGLE_EVENT_TYPE_PROPERTY, event.event_type));
        }
        if use_default_reminders {
            x_properties.push(XProperty::new(GOOGLE_DEFAULT_REMINDERS_PROPERTY, "TRUE"));
        }

        Ok(Event {
            uid: EventUid::new(event.i_cal_uid),
            summary: if event.summary.is_empty() {
                None
            } else {
                Some(event.summary)
            },
            description: if event.description.is_empty() {
                None
            } else {
                Some(event.description)
            },
            location: if event.location.is_empty() {
                None
            } else {
                Some(event.location)
            },
            start,
            end: Some(end),
            status,
            availability,
            visibility,
            recurrence,
            recurrence_id,
            last_modified: event.updated,
            sequence: event.sequence as i32,
            organizer,
            attendees,
            reminders,
            // Also mirrored in X-GOOGLE-CONFERENCE — kept here so local files
            // round-trip stably (Google's API has no writable URL field).
            url: conference_url,
            attachments: Vec::new(),
            x_properties,
        })
    }
}

/// Parse Google's recurrence Vec<String> into a typed Recurrence.
///
/// Google returns entries like:
/// - `"RRULE:FREQ=WEEKLY;BYDAY=MO"`
/// - `"EXDATE;TZID=America/New_York:20240108T100000"`
/// - `"RDATE:20240108T100000Z"`
fn parse_google_recurrence(entries: &[String]) -> Option<Recurrence> {
    let rrule = entries
        .iter()
        .find(|s| s.starts_with("RRULE:"))
        .map(|s| s.strip_prefix("RRULE:").unwrap().to_string())?;

    let exdates = parse_google_recurrence_dates(entries, "EXDATE");
    let rdates = parse_google_recurrence_dates(entries, "RDATE");

    Some(Recurrence {
        rrule,
        exdates,
        rdates,
    })
}

fn parse_google_recurrence_dates(entries: &[String], prop: &str) -> Vec<EventTime> {
    entries
        .iter()
        .filter(|s| {
            s.strip_prefix(prop)
                .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(';'))
        })
        .filter_map(|s| {
            // Format: "EXDATE;TZID=America/New_York:20240108T100000" or "RDATE:20240108T100000Z"
            let (params_part, value) = s.split_once(':')?;
            let params_str = params_part.strip_prefix(prop).unwrap_or("");
            let params_str = params_str.strip_prefix(';').unwrap_or(params_str);

            let tzid = params_str
                .split(';')
                .find_map(|p| p.strip_prefix("TZID=").map(|v| v.to_string()));

            let is_date = params_str.split(';').any(|p| p == "VALUE=DATE");

            Some(
                value
                    .split(',')
                    .filter_map(|s| parse_google_recurrence_date(s.trim(), &tzid, is_date))
                    .collect::<Vec<_>>(),
            )
        })
        .flatten()
        .collect()
}

/// Parse a single EXDATE/RDATE value string into an EventTime.
fn parse_google_recurrence_date(
    s: &str,
    tzid: &Option<String>,
    is_date: bool,
) -> Option<EventTime> {
    if is_date {
        chrono::NaiveDate::parse_from_str(s, "%Y%m%d")
            .ok()
            .map(EventTime::Date)
    } else if let Some(tz) = tzid {
        chrono::NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%S")
            .ok()
            .map(|dt| EventTime::DateTimeZoned {
                datetime: dt,
                tzid: tz.clone(),
            })
    } else if s.ends_with('Z') {
        let s = s.trim_end_matches('Z');
        chrono::NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%S")
            .ok()
            .map(|dt| EventTime::DateTimeUtc(dt.and_utc()))
    } else {
        chrono::NaiveDateTime::parse_from_str(s, "%Y%m%dT%H%M%S")
            .ok()
            .map(EventTime::DateTimeFloating)
    }
}

fn describe_event(event: &google_calendar::types::Event) -> String {
    serde_json::to_string(event).unwrap_or_else(|_| format!("id={}", event.id))
}

/// True when any timed field on `event` omits its own `timeZone`, so the
/// calendar's default timezone is needed to avoid falling back to UTC.
pub fn needs_calendar_zone(event: &google_calendar::types::Event) -> bool {
    [
        event.start.as_ref(),
        event.end.as_ref(),
        event.original_start_time.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|dt| dt.date_time.is_some() && dt.time_zone.is_empty())
}

/// Convert a Google `EventDateTime` (used for start/end/originalStartTime) into our `EventTime`.
/// Falls back to `fallback_tz` when Google omits `timeZone` on a timed event.
pub fn google_dt_to_event_time_with_tz(
    dt: Option<&google_calendar::types::EventDateTime>,
    fallback_tz: Option<&str>,
) -> Option<EventTime> {
    let dt = dt?;
    if let Some(d) = dt.date_time {
        Some(utc_to_zoned(d, &dt.time_zone, fallback_tz))
    } else {
        dt.date.map(EventTime::Date)
    }
}

/// Convert a UTC datetime to a zoned datetime using Google's timezone field,
/// falling back to `fallback_tz`, then `DateTimeUtc`.
fn utc_to_zoned(
    dt: chrono::DateTime<chrono::Utc>,
    time_zone: &str,
    fallback_tz: Option<&str>,
) -> EventTime {
    for candidate in [Some(time_zone), fallback_tz].into_iter().flatten() {
        if !candidate.is_empty()
            && let Ok(tz) = candidate.parse::<caldir_core::Tz>()
        {
            let zoned = dt.with_timezone(&tz);
            return EventTime::DateTimeZoned {
                datetime: zoned.naive_local(),
                tzid: candidate.to_string(),
            };
        }
    }
    EventTime::DateTimeUtc(dt)
}

fn google_to_participation_status(google_status: &str) -> Option<ParticipationStatus> {
    match google_status {
        "accepted" => Some(ParticipationStatus::Accepted),
        "declined" => Some(ParticipationStatus::Declined),
        "tentative" => Some(ParticipationStatus::Tentative),
        "needsAction" => Some(ParticipationStatus::NeedsAction),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google_event::to_google_create_body;
    use google_calendar::types as g;

    fn empty_event() -> g::Event {
        serde_json::from_value(serde_json::json!({})).unwrap()
    }

    fn empty_dt() -> g::EventDateTime {
        serde_json::from_value(serde_json::json!({})).unwrap()
    }

    fn minimal_event() -> g::Event {
        g::Event {
            id: "id1".into(),
            i_cal_uid: "uid1@google.com".into(),
            start: Some(g::EventDateTime {
                date_time: Some("2026-01-16T15:00:00Z".parse().unwrap()),
                time_zone: "Europe/Oslo".into(),
                ..empty_dt()
            }),
            end: Some(g::EventDateTime {
                date_time: Some("2026-01-16T15:45:00Z".parse().unwrap()),
                time_zone: "Europe/Oslo".into(),
                ..empty_dt()
            }),
            ..empty_event()
        }
    }

    #[test]
    fn confirmed_status_maps_to_confirmed() {
        let mut ge = minimal_event();
        ge.status = "confirmed".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.status, Status::Confirmed);
    }

    #[test]
    fn empty_status_maps_to_confirmed() {
        // Google omits `status` for events that haven't been explicitly set;
        // RFC 5545 says CONFIRMED is the default in that case.
        let mut ge = minimal_event();
        ge.status = String::new();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.status, Status::Confirmed);
    }

    #[test]
    fn tentative_status_maps_to_tentative() {
        let mut ge = minimal_event();
        ge.status = "tentative".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.status, Status::Tentative);
    }

    #[test]
    fn cancelled_status_maps_to_cancelled() {
        let mut ge = minimal_event();
        ge.status = "cancelled".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.status, Status::Cancelled);
    }

    #[test]
    fn opaque_transparency_maps_to_busy() {
        let mut ge = minimal_event();
        ge.transparency = "opaque".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.availability, Availability::Busy);
    }

    #[test]
    fn empty_transparency_maps_to_busy() {
        // Google omits `transparency` for events using the default availability;
        // RFC 5545 says OPAQUE is the default in that case.
        let mut ge = minimal_event();
        ge.transparency = String::new();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.availability, Availability::Busy);
    }

    #[test]
    fn transparent_transparency_maps_to_free() {
        let mut ge = minimal_event();
        ge.transparency = "transparent".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.availability, Availability::Free);
    }

    #[test]
    fn private_visibility_maps_to_private() {
        let mut ge = minimal_event();
        ge.visibility = "private".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.visibility, Some(Visibility::Private));
    }

    #[test]
    fn confidential_visibility_maps_to_confidential() {
        let mut ge = minimal_event();
        ge.visibility = "confidential".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.visibility, Some(Visibility::Confidential));
    }

    #[test]
    fn default_visibility_maps_to_none() {
        // "default" means "inherit from calendar" — keep it unspecified rather
        // than pinning an explicit PUBLIC.
        let mut ge = minimal_event();
        ge.visibility = "default".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.visibility, None);
    }

    #[test]
    fn empty_visibility_maps_to_none() {
        // Google omits `visibility` for events using the calendar default.
        let mut ge = minimal_event();
        ge.visibility = String::new();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.visibility, None);
    }

    #[test]
    fn conference_url_populates_url_and_x_google_conference() {
        // Google has no writable URL field, so we mirror the conference URL
        // into Event.url for round-trip stability with legacy local files.
        let mut ge = minimal_event();
        ge.conference_data = Some(
            serde_json::from_value(serde_json::json!({
                "entryPoints": [
                    {"entryPointType": "video", "uri": "https://meet.google.com/abc-def-ghi"}
                ]
            }))
            .unwrap(),
        );

        let event = Event::from_google(ge).unwrap();

        assert_eq!(
            event.url.as_deref(),
            Some("https://meet.google.com/abc-def-ghi")
        );
        assert_eq!(
            event.x_property("X-GOOGLE-CONFERENCE"),
            Some("https://meet.google.com/abc-def-ghi")
        );
    }

    #[test]
    fn no_conference_data_leaves_url_none() {
        let event = Event::from_google(minimal_event()).unwrap();

        assert_eq!(event.url, None);
    }

    #[test]
    fn special_event_type_is_preserved_as_provider_metadata() {
        let mut ge = minimal_event();
        ge.event_type = "focusTime".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(
            event.x_property(GOOGLE_EVENT_TYPE_PROPERTY),
            Some("focusTime")
        );
    }

    #[test]
    fn default_event_type_is_not_written_to_ics() {
        let mut ge = minimal_event();
        ge.event_type = "default".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.x_property(GOOGLE_EVENT_TYPE_PROPERTY), None);
    }

    // The marker preserves "inherit the calendar defaults" without expanding
    // today's defaults into VALARMs and pinning the event to them.
    #[test]
    fn use_default_reminders_produces_empty_reminders() {
        let mut ge = minimal_event();
        ge.reminders = Some(g::Reminders {
            use_default: true,
            overrides: vec![],
        });

        let event = Event::from_google(ge).unwrap();

        assert!(event.reminders.is_empty());
        assert_eq!(
            event.x_property(GOOGLE_DEFAULT_REMINDERS_PROPERTY),
            Some("TRUE")
        );
    }

    #[test]
    fn explicit_overrides_become_reminders() {
        let mut ge = minimal_event();
        ge.reminders = Some(g::Reminders {
            use_default: false,
            overrides: vec![g::EventReminder {
                method: "popup".into(),
                minutes: 10,
            }],
        });

        let event = Event::from_google(ge).unwrap();

        assert_eq!(event.reminders.len(), 1);
        assert_eq!(event.reminders[0].minutes_before_start, 10);
        assert_eq!(event.x_property(GOOGLE_DEFAULT_REMINDERS_PROPERTY), None);
    }

    #[test]
    fn explicit_no_reminders_produces_no_marker() {
        let mut ge = minimal_event();
        ge.reminders = Some(g::Reminders {
            use_default: false,
            overrides: vec![],
        });

        let event = Event::from_google(ge).unwrap();

        assert!(event.reminders.is_empty());
        assert_eq!(event.x_property(GOOGLE_DEFAULT_REMINDERS_PROPERTY), None);
    }

    #[test]
    fn missing_reminders_field_produces_no_marker() {
        let event = Event::from_google(minimal_event()).unwrap();

        assert!(event.reminders.is_empty());
        assert_eq!(event.x_property(GOOGLE_DEFAULT_REMINDERS_PROPERTY), None);
    }

    #[test]
    fn default_reminders_marker_round_trips() {
        let mut event = Event::from_google(minimal_event()).unwrap();
        event
            .x_properties
            .push(XProperty::new(GOOGLE_DEFAULT_REMINDERS_PROPERTY, "TRUE"));

        let wire: g::Event =
            serde_json::from_value(to_google_create_body(&event, None).unwrap()).unwrap();
        let round_tripped = Event::from_google(wire).unwrap();

        assert_eq!(
            round_tripped.x_property(GOOGLE_DEFAULT_REMINDERS_PROPERTY),
            Some("TRUE")
        );
    }

    #[test]
    fn no_reminders_marker_is_not_added_during_round_trip() {
        let event = Event::from_google(minimal_event()).unwrap();

        let wire: g::Event =
            serde_json::from_value(to_google_create_body(&event, None).unwrap()).unwrap();
        let round_tripped = Event::from_google(wire).unwrap();

        assert_eq!(
            round_tripped.x_property(GOOGLE_DEFAULT_REMINDERS_PROPERTY),
            None
        );
    }

    #[test]
    fn hangout_link_is_used_when_conference_data_is_absent() {
        let mut ge = minimal_event();
        ge.hangout_link = "https://meet.google.com/xyz-abcd-efg".into();

        let event = Event::from_google(ge).unwrap();

        assert_eq!(
            event.url.as_deref(),
            Some("https://meet.google.com/xyz-abcd-efg")
        );
        assert_eq!(
            event.x_property("X-GOOGLE-CONFERENCE"),
            Some("https://meet.google.com/xyz-abcd-efg")
        );
    }

    #[test]
    fn conference_data_video_entry_point_wins_over_hangout_link() {
        let mut ge = minimal_event();
        ge.hangout_link = "https://meet.google.com/old-link".into();
        ge.conference_data = Some(
            serde_json::from_value(serde_json::json!({
                "entryPoints": [
                    {"entryPointType": "video", "uri": "https://meet.google.com/new-link"}
                ]
            }))
            .unwrap(),
        );

        let event = Event::from_google(ge).unwrap();

        assert_eq!(
            event.url.as_deref(),
            Some("https://meet.google.com/new-link")
        );
    }

    #[test]
    fn omits_event_timezone_falls_back_to_calendar_timezone() {
        let mut ge = minimal_event();
        ge.start.as_mut().unwrap().time_zone = String::new();
        ge.end.as_mut().unwrap().time_zone = String::new();
        ge.original_start_time = Some(g::EventDateTime {
            date_time: Some("2026-01-16T15:00:00Z".parse().unwrap()),
            time_zone: String::new(),
            ..empty_dt()
        });

        let event = Event::from_google_with_tz(ge, Some("America/New_York")).unwrap();

        let expected = EventTime::DateTimeZoned {
            datetime: "2026-01-16T10:00:00".parse().unwrap(),
            tzid: "America/New_York".into(),
        };
        assert_eq!(event.start, expected);
        assert_eq!(
            event.recurrence_id.as_ref().unwrap().as_event_time(),
            &expected
        );
    }

    #[test]
    fn original_start_time_prefers_start_timezone_over_calendar_timezone() {
        let mut ge = minimal_event();
        ge.original_start_time = Some(g::EventDateTime {
            date_time: Some("2026-01-16T15:00:00Z".parse().unwrap()),
            time_zone: String::new(),
            ..empty_dt()
        });

        let event = Event::from_google_with_tz(ge, Some("America/New_York")).unwrap();

        assert_eq!(
            event.recurrence_id.as_ref().unwrap().as_event_time(),
            &EventTime::DateTimeZoned {
                datetime: "2026-01-16T16:00:00".parse().unwrap(),
                tzid: "Europe/Oslo".into(),
            }
        );
    }

    #[test]
    fn parses_rdates_alongside_rrule_and_exdates() {
        let mut ge = minimal_event();
        ge.recurrence = vec![
            "RRULE:FREQ=WEEKLY;BYDAY=FR".into(),
            "EXDATE;TZID=Europe/Oslo:20260123T160000".into(),
            "RDATE;TZID=Europe/Oslo:20260126T160000,20260128T160000".into(),
            "RDATE;VALUE=DATE:20260201".into(),
        ];

        let event = Event::from_google(ge).unwrap();
        let rec = event.recurrence.unwrap();

        assert_eq!(rec.rrule, "FREQ=WEEKLY;BYDAY=FR");
        assert_eq!(rec.exdates.len(), 1);
        assert_eq!(
            rec.rdates,
            vec![
                EventTime::DateTimeZoned {
                    datetime: "2026-01-26T16:00:00".parse().unwrap(),
                    tzid: "Europe/Oslo".into(),
                },
                EventTime::DateTimeZoned {
                    datetime: "2026-01-28T16:00:00".parse().unwrap(),
                    tzid: "Europe/Oslo".into(),
                },
                EventTime::Date("2026-02-01".parse().unwrap()),
            ]
        );
    }
}
