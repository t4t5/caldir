use anyhow::{Context, Result};
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::UpdateEvent;
use caldir_core::{Event, ParticipationStatus, Status};
use google_calendar::types::SendUpdates;
use serde_json::Value;

use crate::app_config::AppConfigStore;
use crate::commands::invite::patch_invite_personal_fields;
use crate::commands::{convert_patched_event, skip_patch_for_cancelled};
use crate::constants::PROVIDER_NAME;
use crate::event_id::google_api_id;
use crate::google_api::GoogleApi;
use crate::google_event::{FromGoogle, to_google_patch_body};
use crate::notifications::send_updates;
use crate::remote_config::GoogleRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: UpdateEvent) -> Result<Event> {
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

    let google_event_id = &google_api_id(&cmd.event).context("Cannot update event")?;

    let google_event = if cmd.event.is_invite_for(account_email) {
        // Update our response and personal reminders.
        patch_invite_personal_fields(
            &api,
            calendar_id,
            google_event_id,
            &cmd.event,
            account_email,
        )
        .await?
    } else {
        // Organizer or own event: PATCH event fields, but never send the full
        // attendee list. A single EXDATE edit is a master update; sending a full
        // attendee list here can rewrite invite state across the whole series.
        patch_organizer_event(
            &api,
            calendar_id,
            google_event_id,
            &cmd.event,
            account_email,
        )
        .await?
    };

    convert_patched_event(&api, calendar_id, google_event, &cmd.event).await
}

/// Patch an organized event, then push our own response if it didn't stick.
pub(crate) async fn patch_organizer_event(
    api: &GoogleApi,
    calendar_id: &str,
    event_id: &str,
    event: &Event,
    account_email: &str,
) -> Result<google_calendar::types::Event> {
    let send_updates = send_updates(event, account_email, calendar_id);
    let patched =
        patch_event_without_attendees(api, calendar_id, event_id, event, &send_updates).await?;

    if patched.status == "cancelled" && event.status == Status::Cancelled {
        return Ok(patched);
    }

    let wanted = match event.attendee_status(account_email) {
        Some(status) if status != ParticipationStatus::NeedsAction => status,
        _ => return Ok(patched),
    };

    let remote = Event::from_google(patched.clone())?;
    if remote.attendee_status(account_email) == Some(wanted) {
        return Ok(patched);
    }

    patch_invite_personal_fields(api, calendar_id, event_id, event, account_email).await
}

pub(crate) async fn patch_event_without_attendees(
    api: &GoogleApi,
    calendar_id: &str,
    event_id: &str,
    event: &Event,
    send_updates: &SendUpdates,
) -> Result<google_calendar::types::Event> {
    // Read first to guard against reviving a deleted event and to preserve
    // existing email vs popup reminder methods.
    let remote = api
        .get_event(calendar_id, event_id)
        .await
        .context("failed to fetch event before updating")?;

    if skip_patch_for_cancelled(&remote, event, true)? {
        return Ok(remote);
    }

    let mut body = to_google_patch_body(event, remote.reminders.as_ref())?;
    reconcile_with_remote(&mut body, &remote, event);
    let send_updates_str = send_updates.to_string();
    let mut query = vec![("conferenceDataVersion", "1")];
    if !send_updates_str.is_empty() {
        query.push(("sendUpdates", send_updates_str.as_str()));
    }

    api.patch_event(calendar_id, event_id, &query, &body)
        .await
        .context("failed to update event")
}

/// Reconcile a PATCH payload with the live remote event:
/// - keep `sequence >= remote.sequence` (Google rejects lower values)
/// - restrict birthday events even when local `.ics` lacks `X-GOOGLE-EVENT-TYPE`
/// - omit `null` clears for fields already empty on remote (avoids 400s on restricted event types)
/// - keep RDATE-only recurrence that has no local representation
/// - omit `conferenceData` when the video URI is unchanged (preserves phone/PIN entry points)
fn reconcile_with_remote(body: &mut Value, remote: &google_calendar::types::Event, local: &Event) {
    let Some(body) = body.as_object_mut() else {
        return;
    };

    if remote.event_type == "birthday" {
        body.retain(|key, _| matches!(key.as_str(), "summary" | "colorId" | "reminders"));
    }

    for (key, remote_empty) in [
        ("summary", remote.summary.is_empty()),
        ("description", remote.description.is_empty()),
        ("location", remote.location.is_empty()),
        ("colorId", remote.color_id.is_empty()),
    ] {
        if remote_empty && body.get(key) == Some(&Value::Null) {
            body.remove(key);
        }
    }

    if body
        .get("sequence")
        .and_then(Value::as_i64)
        .is_some_and(|seq| seq < remote.sequence)
    {
        body.insert("sequence".into(), remote.sequence.into());
    }

    let clears_recurrence = body
        .get("recurrence")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);
    if clears_recurrence && !remote.recurrence.iter().any(|l| l.starts_with("RRULE:")) {
        body.remove("recurrence");
    }

    if body.contains_key("conferenceData") {
        let local_uri = local.x_property("X-GOOGLE-CONFERENCE");
        let remote_uri = remote
            .conference_data
            .as_ref()
            .and_then(|cd| {
                cd.entry_points
                    .iter()
                    .find(|ep| ep.entry_point_type == "video" && !ep.uri.is_empty())
                    .map(|ep| ep.uri.as_str())
            })
            .or_else(|| (!remote.hangout_link.is_empty()).then_some(remote.hangout_link.as_str()));
        if local_uri.is_some() && local_uri == remote_uri {
            body.remove("conferenceData");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::{
        GOOGLE_COLOR_ID_PROPERTY, GOOGLE_DEFAULT_REMINDERS_PROPERTY, GOOGLE_EVENT_TYPE_PROPERTY,
    };
    use crate::test_server::{self, ok};
    use caldir_core::{Attendee, EventTime, Recurrence, Reminder, XProperty};
    use chrono::{NaiveDate, TimeZone, Utc};
    use serde_json::{Value, json};

    fn patch_body_without_attendees(event: &Event) -> Result<Value> {
        to_google_patch_body(event, None)
    }

    #[test]
    fn patch_body_omits_attendees() {
        let mut event = Event::new(
            "Weekly sync",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.recurrence = Some(Recurrence::new("FREQ=WEEKLY"));
        event.attendees = vec![Attendee::new("alice@example.com")];

        let body = patch_body_without_attendees(&event).unwrap();

        assert!(body.get("attendees").is_none());
        assert!(body.get("conferenceData").is_none());
        assert_eq!(
            body.get("summary").and_then(Value::as_str),
            Some("Weekly sync")
        );
        assert!(body.get("recurrence").is_some());
    }

    #[test]
    fn birthday_patch_only_updates_supported_fields() {
        let mut event = Event::new(
            "Alice's birthday",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.description = Some("Should not be sent".into());
        event.location = Some("This should not be sent either".into());
        event.reminders = vec![Reminder {
            minutes_before_start: 15,
        }];
        event.x_properties = vec![
            XProperty::new(GOOGLE_EVENT_TYPE_PROPERTY, "birthday"),
            XProperty::new(GOOGLE_COLOR_ID_PROPERTY, "5"),
        ];

        let body = patch_body_without_attendees(&event).unwrap();

        assert_eq!(
            body,
            json!({
                "summary": "Alice's birthday",
                "colorId": "5",
                "reminders": {
                    "overrides": [{"method": "popup", "minutes": 15}],
                    "useDefault": false,
                },
            })
        );
    }

    #[test]
    fn birthday_with_default_reminders_marker_uses_calendar_defaults() {
        let mut event = Event::new(
            "Alice's birthday",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.x_properties = vec![
            XProperty::new(GOOGLE_EVENT_TYPE_PROPERTY, "birthday"),
            XProperty::new(GOOGLE_DEFAULT_REMINDERS_PROPERTY, "TRUE"),
        ];

        let body = patch_body_without_attendees(&event).unwrap();

        assert_eq!(
            body,
            json!({
                "summary": "Alice's birthday",
                "colorId": null,
                "reminders": {"useDefault": true},
            })
        );
    }

    #[test]
    fn patch_body_includes_description() {
        let mut event = Event::new(
            "Planning",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.description = Some("Bring the roadmap".into());

        let body = patch_body_without_attendees(&event).unwrap();

        assert_eq!(
            body.get("description").and_then(Value::as_str),
            Some("Bring the roadmap")
        );
    }

    #[test]
    fn timed_patch_explicitly_clears_all_day_date() {
        let mut event = Event::new(
            "Timed event",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 7, 10, 9, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 7, 10, 10, 0, 0).unwrap(),
        ));

        let body = patch_body_without_attendees(&event).unwrap();

        for key in ["start", "end"] {
            let time = body.get(key).and_then(Value::as_object).unwrap();
            assert!(time.get("dateTime").is_some());
            assert_eq!(time.get("date"), Some(&Value::Null));
        }
    }

    #[test]
    fn all_day_patch_explicitly_clears_timed_fields() {
        let mut event = Event::new(
            "All-day event",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.end = Some(EventTime::Date(
            NaiveDate::from_ymd_opt(2026, 7, 11).unwrap(),
        ));

        let body = patch_body_without_attendees(&event).unwrap();

        for key in ["start", "end"] {
            let time = body.get(key).and_then(Value::as_object).unwrap();
            assert!(time.get("date").is_some_and(|date| !date.is_null()));
            assert_eq!(time.get("dateTime"), Some(&Value::Null));
            assert_eq!(time.get("timeZone"), Some(&Value::Null));
        }
    }

    #[tokio::test]
    async fn refuses_to_revive_cancelled_remote_event() {
        let cancelled = json!({
            "id": "ev1",
            "status": "cancelled",
        });
        let (api, requests) = test_server::spawn(vec![ok(cancelled), ok(json!({}))]).await;
        let event = Event::new(
            "Standup",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );

        let err = patch_event_without_attendees(
            &api,
            "en.usa#holiday@group.v.calendar.google.com",
            "ev1",
            &event,
            &SendUpdates::None,
        )
        .await
        .unwrap_err();

        assert!(err.to_string().contains("deleted"), "{err}");
        let seen = requests.lock().await;
        assert_eq!(seen.len(), 1);
        assert!(seen[0].line.starts_with(
            "GET /calendar/v3/calendars/en.usa%23holiday@group.v.calendar.google.com/events/ev1 "
        ));
    }

    #[tokio::test]
    async fn encodes_calendar_id_and_preserves_email_reminder_method_on_patch() {
        let remote = json!({
            "id": "ev1",
            "status": "confirmed",
            "reminders": {
                "useDefault": false,
                "overrides": [{"method": "email", "minutes": 30}]
            }
        });
        let (api, requests) = test_server::spawn(vec![ok(remote), ok(json!({}))]).await;
        let mut event = Event::new(
            "Standup",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.reminders = vec![Reminder::from_minutes(30), Reminder::from_minutes(0)];

        patch_event_without_attendees(
            &api,
            "en.usa#holiday@group.v.calendar.google.com",
            "ev1",
            &event,
            &SendUpdates::All,
        )
        .await
        .unwrap();

        let seen = requests.lock().await;
        assert_eq!(seen.len(), 2);
        assert!(
            seen[1].line.starts_with(
                "PATCH /calendar/v3/calendars/en.usa%23holiday@group.v.calendar.google.com/events/ev1?"
            ),
            "{}",
            seen[1].line
        );
        assert_eq!(
            seen[1].body["reminders"],
            json!({
                "useDefault": false,
                "overrides": [
                    {"method": "popup", "minutes": 0},
                    {"method": "email", "minutes": 30},
                ]
            })
        );
        assert!(seen[1].body.get("guestsCanInviteOthers").is_none());
    }

    #[tokio::test]
    async fn restores_cancelled_occurrence_when_local_is_confirmed() {
        let cancelled = json!({
            "id": "series_20260710",
            "status": "cancelled",
            "recurringEventId": "series",
        });
        let (api, requests) = test_server::spawn(vec![ok(cancelled), ok(json!({}))]).await;
        let event = Event::new(
            "Standup",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );

        patch_event_without_attendees(
            &api,
            "primary",
            "series_20260710",
            &event,
            &SendUpdates::None,
        )
        .await
        .unwrap();

        let seen = requests.lock().await;
        assert_eq!(seen.len(), 2);
        assert!(seen[1].line.starts_with("PATCH "));
        assert_eq!(seen[1].body["status"], "confirmed");
    }

    #[tokio::test]
    async fn skips_patch_when_cancelled_on_both_sides() {
        let cancelled = json!({"id": "ev1", "status": "cancelled"});
        let (api, requests) = test_server::spawn(vec![ok(cancelled), ok(json!({}))]).await;
        let mut event = Event::new(
            "Standup",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.status = caldir_core::Status::Cancelled;

        let returned = patch_organizer_event(&api, "primary", "ev1", &event, "me@example.com")
            .await
            .unwrap();

        assert_eq!(returned.status, "cancelled");
        assert_eq!(requests.lock().await.len(), 1);

        let converted = convert_patched_event(&api, "primary", returned, &event)
            .await
            .unwrap();
        assert_eq!(converted.uid, event.uid);
        assert_eq!(converted.status, caldir_core::Status::Cancelled);
    }

    async fn patch_body_against(remote: Value) -> Value {
        let (api, requests) = test_server::spawn(vec![ok(remote), ok(json!({}))]).await;
        let event = Event::new(
            "Standup",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        patch_event_without_attendees(&api, "primary", "ev1", &event, &SendUpdates::None)
            .await
            .unwrap();
        requests.lock().await[1].body.clone()
    }

    #[tokio::test]
    async fn patch_never_lowers_remote_sequence() {
        let body =
            patch_body_against(json!({"id": "ev1", "status": "confirmed", "sequence": 3})).await;
        assert_eq!(body["sequence"], json!(3));
    }

    #[tokio::test]
    async fn patch_keeps_rdate_only_recurrence() {
        let body = patch_body_against(json!({
            "id": "ev1",
            "status": "confirmed",
            "recurrence": ["RDATE;VALUE=DATE:20260710,20260801"],
        }))
        .await;
        assert!(body.get("recurrence").is_none(), "{body}");
    }

    #[tokio::test]
    async fn patch_clears_rrule_removed_locally() {
        let body = patch_body_against(json!({
            "id": "ev1",
            "status": "confirmed",
            "recurrence": ["RRULE:FREQ=WEEKLY"],
        }))
        .await;
        assert_eq!(body["recurrence"], json!([]));
    }

    #[tokio::test]
    async fn patch_omits_null_for_already_empty_remote_fields() {
        let body = patch_body_against(json!({
            "id": "ev1",
            "status": "confirmed",
            "description": "old notes",
        }))
        .await;
        assert_eq!(body["description"], Value::Null);
        assert!(body.get("location").is_none(), "{body}");
        assert!(body.get("colorId").is_none(), "{body}");
    }

    #[tokio::test]
    async fn patch_restricts_remote_birthday_even_without_local_x_property() {
        let body = patch_body_against(json!({
            "id": "ev1",
            "status": "confirmed",
            "eventType": "birthday",
        }))
        .await;
        assert!(body.get("start").is_none(), "{body}");
        assert!(body.get("location").is_none(), "{body}");
        assert_eq!(body["summary"], json!("Standup"));
    }

    #[tokio::test]
    async fn patch_omits_unchanged_conference_data() {
        let remote = json!({
            "id": "ev1",
            "status": "confirmed",
            "hangoutLink": "https://meet.google.com/abc-defg-hij",
        });
        let (api, requests) = test_server::spawn(vec![ok(remote), ok(json!({}))]).await;
        let mut event = Event::new(
            "Standup",
            EventTime::Date(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
        );
        event.x_properties.push(XProperty::new(
            "X-GOOGLE-CONFERENCE",
            "https://meet.google.com/abc-defg-hij",
        ));

        patch_event_without_attendees(&api, "primary", "ev1", &event, &SendUpdates::None)
            .await
            .unwrap();
        let body = &requests.lock().await[1].body;
        assert!(body.get("conferenceData").is_none(), "{body}");
    }

    #[test]
    fn utc_timed_patch_does_not_null_timezone() {
        let mut event = Event::new(
            "Standup",
            EventTime::DateTimeUtc(Utc.with_ymd_and_hms(2026, 7, 10, 9, 0, 0).unwrap()),
        );
        event.end = Some(EventTime::DateTimeUtc(
            Utc.with_ymd_and_hms(2026, 7, 10, 9, 30, 0).unwrap(),
        ));
        let body = patch_body_without_attendees(&event).unwrap();
        for key in ["start", "end"] {
            let time = body[key].as_object().unwrap();
            assert_eq!(time.get("date"), Some(&Value::Null));
            assert!(time.get("timeZone").is_none(), "{key}: {time:?}");
        }
    }
}
