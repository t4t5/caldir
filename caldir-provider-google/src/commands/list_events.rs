use std::collections::HashMap;

use anyhow::{Context, Result};
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::ListEvents;
use caldir_core::{Availability, Event, EventTime, EventUid, RecurrenceId, Status, XProperty};

use crate::app_config::AppConfigStore;
use crate::constants::{GOOGLE_EVENT_ID_PROPERTY, PROVIDER_NAME};
use crate::google_api::GoogleApi;
use crate::google_event::{FromGoogle, google_dt_to_event_time_with_tz};
use crate::remote_config::GoogleRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: ListEvents) -> Result<Vec<Event>> {
    let config = GoogleRemoteConfig::try_from(&cmd.remote)?;
    let account_email = &config.google_account;
    let calendar_id = &config.google_calendar_id;

    let storage = ProviderStorage::for_provider(PROVIDER_NAME)?;
    let session_store = SessionStore::new(storage.clone());
    let app_config_store = AppConfigStore::new(storage);

    let session = session_store
        .load_valid(account_email, &app_config_store)
        .await?;
    let api = GoogleApi::new(session.access_token());

    let events_list = api
        .list_events(calendar_id, &cmd.from, &cmd.to)
        .await
        .context("Failed to fetch events")?;

    process_google_events(events_list.items, events_list.time_zone.as_deref())
}

/// Convert Google's raw events list into caldir Events.
///
/// Google returns cancelled instances of recurring events as bare tombstones:
/// status="cancelled" with no start/end, but with recurringEventId +
/// originalStartTime. We split these out and convert each into a cancelled
/// instance override Event so the recurrence engine can skip the corresponding
/// occurrence.
///
/// Standalone deleted events arrive as tombstones too (no recurringEventId);
/// those are dropped — there's nothing local to attach them to.
fn process_google_events(
    google_events: Vec<google_calendar::types::Event>,
    calendar_tz: Option<&str>,
) -> Result<Vec<Event>> {
    let mut master_info_by_google_id: HashMap<String, (String, String)> = HashMap::new();
    let mut cancellations: Vec<google_calendar::types::Event> = Vec::new();
    let mut events: Vec<Event> = Vec::with_capacity(google_events.len());

    let master_tz_by_google_id: HashMap<String, String> = google_events
        .iter()
        .filter(|ge| !ge.recurrence.is_empty())
        .filter_map(|ge| {
            let tz = &ge.start.as_ref()?.time_zone;
            (!tz.is_empty()).then(|| (ge.id.clone(), tz.clone()))
        })
        .collect();

    for mut ge in google_events {
        restore_instance_origin(&mut ge, &master_tz_by_google_id, calendar_tz);

        let has_start = ge
            .start
            .as_ref()
            .is_some_and(|s| s.date_time.is_some() || s.date.is_some());

        if !has_start && ge.status == "cancelled" {
            if !ge.recurring_event_id.is_empty() {
                cancellations.push(ge);
            }
            continue;
        }

        if !ge.i_cal_uid.is_empty() {
            master_info_by_google_id
                .insert(ge.id.clone(), (ge.i_cal_uid.clone(), ge.summary.clone()));
        }
        events.push(Event::from_google_with_tz(ge, calendar_tz)?);
    }

    for ge in cancellations {
        if let Some(event) = cancellation_to_event(&ge, &master_info_by_google_id, calendar_tz) {
            events.push(event);
        }
    }

    Ok(events)
}

/// Google sometimes omits recurringEventId/originalStartTime on cancelled
/// instances. Without them the instance collides with its master's identity
/// and overwrites it, so recover both from the `{master_id}_{suffix}` id.
fn restore_instance_origin(
    ge: &mut google_calendar::types::Event,
    master_tz_by_google_id: &HashMap<String, String>,
    calendar_tz: Option<&str>,
) {
    if !ge.recurring_event_id.is_empty() || ge.original_start_time.is_some() {
        return;
    }
    let Some((master_id, suffix)) = ge.id.rsplit_once('_') else {
        return;
    };

    let mut original_start: google_calendar::types::EventDateTime =
        serde_json::from_value(serde_json::json!({})).unwrap();
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(suffix, "%Y%m%dT%H%M%SZ") {
        original_start.date_time = Some(dt.and_utc());
    } else if suffix.len() == 8
        && let Ok(d) = chrono::NaiveDate::parse_from_str(suffix, "%Y%m%d")
    {
        original_start.date = Some(d);
    } else {
        return;
    }

    original_start.time_zone = master_tz_by_google_id
        .get(master_id)
        .cloned()
        .or_else(|| {
            ge.start
                .as_ref()
                .map(|s| s.time_zone.clone())
                .filter(|tz| !tz.is_empty())
        })
        .or_else(|| calendar_tz.map(str::to_string))
        .unwrap_or_default();
    ge.recurring_event_id = master_id.to_string();
    ge.original_start_time = Some(original_start);
}

fn cancellation_to_event(
    ge: &google_calendar::types::Event,
    master_info_by_google_id: &HashMap<String, (String, String)>,
    calendar_tz: Option<&str>,
) -> Option<Event> {
    let recurrence_id =
        google_dt_to_event_time_with_tz(ge.original_start_time.as_ref(), calendar_tz)?;
    let (uid, summary) = master_info_by_google_id
        .get(&ge.recurring_event_id)
        .cloned()
        .unwrap_or_else(|| {
            (
                format!("{}@google.com", ge.recurring_event_id),
                String::new(),
            )
        });

    let start = recurrence_id.clone();
    let end = match &start {
        EventTime::Date(d) => EventTime::Date(*d),
        EventTime::DateTimeUtc(dt) => EventTime::DateTimeUtc(*dt),
        EventTime::DateTimeFloating(dt) => EventTime::DateTimeFloating(*dt),
        EventTime::DateTimeZoned { datetime, tzid } => EventTime::DateTimeZoned {
            datetime: *datetime,
            tzid: tzid.clone(),
        },
    };

    Some(Event {
        uid: EventUid::new(uid),
        summary: if summary.is_empty() {
            None
        } else {
            Some(summary)
        },
        description: None,
        location: None,
        start,
        end: Some(end),
        status: Status::Cancelled,
        availability: Availability::Busy,
        visibility: Default::default(),
        recurrence: None,
        recurrence_id: Some(RecurrenceId::from_event_time(recurrence_id)),
        last_modified: ge.updated,
        sequence: ge.sequence as i32,
        organizer: None,
        attendees: Vec::new(),
        reminders: Vec::new(),
        url: None,
        attachments: Vec::new(),
        x_properties: vec![XProperty::new(GOOGLE_EVENT_ID_PROPERTY, &ge.id)],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use google_calendar::types as g;

    fn empty_event() -> g::Event {
        serde_json::from_value(serde_json::json!({})).unwrap()
    }

    fn empty_dt() -> g::EventDateTime {
        serde_json::from_value(serde_json::json!({})).unwrap()
    }

    fn master(id: &str, uid: &str, summary: &str) -> g::Event {
        g::Event {
            id: id.into(),
            i_cal_uid: uid.into(),
            summary: summary.into(),
            status: "confirmed".into(),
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
            recurrence: vec!["RRULE:FREQ=WEEKLY;BYDAY=FR".into()],
            ..empty_event()
        }
    }

    fn cancelled_instance(id: &str, master_id: &str, original_start: &str) -> g::Event {
        g::Event {
            id: id.into(),
            status: "cancelled".into(),
            recurring_event_id: master_id.into(),
            original_start_time: Some(g::EventDateTime {
                date_time: Some(original_start.parse().unwrap()),
                time_zone: "Europe/Oslo".into(),
                ..empty_dt()
            }),
            ..empty_event()
        }
    }

    #[test]
    fn cancelled_recurring_instance_becomes_cancelled_override() {
        let result = process_google_events(
            vec![
                master("master_id", "uid@google.com", "Weekly retro"),
                cancelled_instance(
                    "master_id_20260213T150000Z",
                    "master_id",
                    "2026-02-13T15:00:00Z",
                ),
            ],
            None,
        )
        .unwrap();

        assert_eq!(result.len(), 2);
        let cancellation = result.iter().find(|e| e.recurrence_id.is_some()).unwrap();
        assert_eq!(cancellation.uid.as_str(), "uid@google.com");
        assert_eq!(cancellation.summary.as_deref(), Some("Weekly retro"));
        assert_eq!(cancellation.status, Status::Cancelled);
        let rid_event_time = cancellation.recurrence_id.as_ref().unwrap().as_event_time();
        assert!(matches!(
            rid_event_time,
            EventTime::DateTimeZoned { tzid, .. } if tzid == "Europe/Oslo"
        ));
    }

    #[test]
    fn cancellation_without_master_in_batch_falls_back_to_synthetic_uid() {
        // The master may sit outside the requested date range — we still want the
        // cancellation captured so the engine can skip the occurrence.
        let result = process_google_events(
            vec![cancelled_instance(
                "orphan_id_20260213T150000Z",
                "orphan_master",
                "2026-02-13T15:00:00Z",
            )],
            None,
        )
        .unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].uid.as_str(), "orphan_master@google.com");
        assert_eq!(result[0].summary, None);
        assert_eq!(result[0].status, Status::Cancelled);
    }

    #[test]
    fn standalone_cancelled_tombstone_is_dropped() {
        // Status=cancelled, no recurringEventId — a deleted standalone event.
        // Nothing to attach it to locally; drop silently.
        let mut tombstone = empty_event();
        tombstone.id = "deleted_id".into();
        tombstone.status = "cancelled".into();

        let result = process_google_events(vec![tombstone], None).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn cancellation_without_original_start_is_dropped() {
        // We can't attach it to a specific occurrence without originalStartTime.
        let mut bad = empty_event();
        bad.id = "x".into();
        bad.status = "cancelled".into();
        bad.recurring_event_id = "master".into();

        let result = process_google_events(vec![bad], None).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn cancelled_instance_without_origin_fields_does_not_replace_master() {
        // Seen in the wild: a full-data cancelled instance with no
        // recurringEventId/originalStartTime, sharing the master's iCalUID.
        let mut instance = master("master_id", "uid@google.com", "Weekly retro");
        instance.id = "master_id_20260213T150000Z".into();
        instance.status = "cancelled".into();
        instance.recurrence = Vec::new();
        instance.start.as_mut().unwrap().date_time = Some("2026-02-13T15:00:00Z".parse().unwrap());
        instance.end.as_mut().unwrap().date_time = Some("2026-02-13T15:45:00Z".parse().unwrap());

        let result = process_google_events(
            vec![
                instance,
                master("master_id", "uid@google.com", "Weekly retro"),
            ],
            None,
        )
        .unwrap();

        assert_eq!(result.len(), 2);
        let master = result.iter().find(|e| e.recurrence_id.is_none()).unwrap();
        assert!(master.recurrence.is_some());
        let cancellation = result.iter().find(|e| e.recurrence_id.is_some()).unwrap();
        assert_eq!(cancellation.uid.as_str(), "uid@google.com");
        assert_eq!(cancellation.status, Status::Cancelled);
        assert_eq!(
            cancellation.recurrence_id.as_ref().unwrap().as_event_time(),
            &EventTime::DateTimeZoned {
                datetime: "2026-02-13T16:00:00".parse().unwrap(),
                tzid: "Europe/Oslo".into(),
            }
        );
    }

    #[test]
    fn all_day_instance_suffix_is_restored_as_date() {
        let mut ge = empty_event();
        ge.id = "series_20260213".into();
        ge.status = "cancelled".into();

        restore_instance_origin(&mut ge, &HashMap::new(), None);

        assert_eq!(ge.recurring_event_id, "series");
        assert_eq!(
            ge.original_start_time.unwrap().date,
            Some("2026-02-13".parse().unwrap())
        );
    }

    #[test]
    fn ids_without_instance_suffix_are_left_alone() {
        for id in ["plain", "split_R20260904T140000", "a_b"] {
            let mut ge = empty_event();
            ge.id = id.into();
            restore_instance_origin(&mut ge, &HashMap::new(), None);
            assert!(ge.recurring_event_id.is_empty(), "{id}");
            assert!(ge.original_start_time.is_none(), "{id}");
        }
    }

    #[test]
    fn normal_events_pass_through() {
        let result =
            process_google_events(vec![master("m1", "uid1@google.com", "Weekly retro")], None)
                .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].uid.as_str(), "uid1@google.com");
        assert!(result[0].recurrence.is_some());
        assert_eq!(result[0].status, Status::Confirmed);
    }

    #[test]
    fn cancelled_event_with_full_data_passes_through_as_cancelled() {
        // With showDeleted=true, Google returns cancelled masters as full
        // events. They flow through Event::from_google and surface with
        // Status::Cancelled rather than being treated as remote deletions.
        let mut ge = master("m1", "uid1@google.com", "Weekly retro");
        ge.status = "cancelled".into();

        let result = process_google_events(vec![ge], None).unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].uid.as_str(), "uid1@google.com");
        assert_eq!(result[0].status, Status::Cancelled);
    }

    #[test]
    fn calendar_timezone_is_applied_when_event_omits_timezone() {
        let mut ge = master("m1", "uid1@google.com", "Standup");
        ge.recurrence = Vec::new();
        ge.start.as_mut().unwrap().time_zone = String::new();
        ge.end.as_mut().unwrap().time_zone = String::new();

        let result = process_google_events(vec![ge], Some("Europe/Stockholm")).unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].start,
            EventTime::DateTimeZoned {
                datetime: "2026-01-16T16:00:00".parse().unwrap(),
                tzid: "Europe/Stockholm".into(),
            }
        );
        assert_eq!(
            result[0].end,
            Some(EventTime::DateTimeZoned {
                datetime: "2026-01-16T16:45:00".parse().unwrap(),
                tzid: "Europe/Stockholm".into(),
            })
        );
    }
}
