use anyhow::{Context, Result, bail};
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::UpdateEvent;
use caldir_core::{Event, ParticipationStatus, Status};
use google_calendar::types::SendUpdates;

use crate::app_config::AppConfigStore;
use crate::commands::from_google_with_calendar_tz;
use crate::commands::invite::patch_invite_personal_fields;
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

    from_google_with_calendar_tz(&api, calendar_id, google_event).await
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
    // Read first to guard against reviving a deleted (`status: "cancelled"`)
    // event and to preserve existing email vs popup reminder methods.
    let remote = api
        .get_event(calendar_id, event_id)
        .await
        .context("failed to fetch event before updating")?;

    if remote.status == "cancelled" {
        if event.status == Status::Cancelled {
            return Ok(remote);
        }
        bail!("cannot update event {event_id}: event was deleted on Google Calendar");
    }

    let body = to_google_patch_body(event, remote.reminders.as_ref())?;
    let send_updates_str = send_updates.to_string();
    let mut query = vec![("conferenceDataVersion", "1")];
    if !send_updates_str.is_empty() {
        query.push(("sendUpdates", send_updates_str.as_str()));
    }

    api.patch_event(calendar_id, event_id, &query, &body)
        .await
        .context("failed to update event")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::{
        GOOGLE_COLOR_ID_PROPERTY, GOOGLE_DEFAULT_REMINDERS_PROPERTY, GOOGLE_EVENT_TYPE_PROPERTY,
    };
    use caldir_core::{Attendee, EventTime, Recurrence, Reminder, XProperty};
    use chrono::{NaiveDate, TimeZone, Utc};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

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

    async fn spawn_patch_server(get_body: String) -> (String, Arc<Mutex<Vec<(String, Value)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_clone = Arc::clone(&requests);

        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let mut reader = BufReader::new(stream);
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                    continue;
                }
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                if content_length > 0 {
                    reader.read_exact(&mut body).await.unwrap();
                }
                let json_body = if body.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_slice(&body).unwrap()
                };
                let is_get = req_line.starts_with("GET ");
                requests_clone
                    .lock()
                    .await
                    .push((req_line.trim().to_string(), json_body));

                let resp_body = if is_get { get_body.as_str() } else { "{}" };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let mut stream = reader.into_inner();
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        (format!("http://{addr}/calendar/v3"), requests)
    }

    #[tokio::test]
    async fn refuses_to_revive_cancelled_remote_event() {
        let cancelled = json!({
            "id": "ev1",
            "status": "cancelled",
        })
        .to_string();
        let (base_url, requests) = spawn_patch_server(cancelled).await;
        let api = GoogleApi::with_base_url(&base_url, "tok").unwrap();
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
        assert!(seen[0].0.starts_with(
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
        })
        .to_string();
        let (base_url, requests) = spawn_patch_server(remote).await;
        let api = GoogleApi::with_base_url(&base_url, "tok").unwrap();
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
            seen[1].0.starts_with(
                "PATCH /calendar/v3/calendars/en.usa%23holiday@group.v.calendar.google.com/events/ev1?"
            ),
            "{}",
            seen[1].0
        );
        assert_eq!(
            seen[1].1["reminders"],
            json!({
                "useDefault": false,
                "overrides": [
                    {"method": "popup", "minutes": 0},
                    {"method": "email", "minutes": 30},
                ]
            })
        );
        assert!(seen[1].1.get("guestsCanInviteOthers").is_none());
    }
}
