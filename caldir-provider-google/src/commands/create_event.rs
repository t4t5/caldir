use anyhow::{Context, Result};
use caldir_core::Event;
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::CreateEvent;
use google_calendar::types::SendUpdates;
use serde_json::Value;

use crate::app_config::AppConfigStore;
use crate::commands::invite::patch_invite_personal_fields;
use crate::commands::update_event::patch_organizer_event;
use crate::commands::{convert_patched_event, from_google_with_calendar_tz};
use crate::constants::PROVIDER_NAME;
use crate::event_id::override_instance_id;
use crate::google_api::{GoogleApi, GoogleHttpError};
use crate::google_event::to_google_create_body;
use crate::notifications::{send_updates, should_import};
use crate::remote_config::GoogleRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: CreateEvent) -> Result<Event> {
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

    // Recurring instance override:
    // Shares the master's iCalUID, so creating via events().insert() trips Google's "duplicate identifier" check.
    // Google's data model treats an override as a modification of an existing auto-expanded instance.
    // PATCH the synthetic instance id `{master_id}_{rid}` instead.
    if let Some(rid) = cmd.event.recurrence_id.as_ref() {
        let instance_id = override_instance_id(&cmd.event, rid.as_event_time())?;

        // Invitations only update our response and personal reminders.
        let google_event = if cmd.event.is_invite_for(account_email) {
            patch_invite_personal_fields(&api, calendar_id, &instance_id, &cmd.event, account_email)
                .await?
        } else {
            patch_organizer_event(&api, calendar_id, &instance_id, &cmd.event, account_email)
                .await
                .with_context(|| {
                    format!(
                        "Failed to update recurring instance: {}",
                        cmd.event.summary.as_deref().unwrap_or_default()
                    )
                })?
        };

        return convert_patched_event(&api, calendar_id, google_event, &cmd.event).await;
    }

    // Someone else's event or a past event with attendees: import as a private
    // copy so the organizer is kept and guests aren't invited or added.
    let import = should_import(&cmd.event, account_email, calendar_id);
    let organizer = import.then_some(cmd.event.organizer.as_ref()).flatten();
    let mut body = to_google_create_body(&cmd.event, organizer)?;
    let send_updates = send_updates(&cmd.event, account_email, calendar_id);

    let google_event = match create(&api, calendar_id, &body, import, &send_updates).await {
        Err(error) if body.get("conferenceData").is_some() && is_conference_data_error(&error) => {
            eprintln!(
                "caldir-provider-google: warning: Google rejected conference data; \
                 retrying without it: {error}"
            );
            if let Value::Object(ref mut map) = body {
                map.remove("conferenceData");
            }
            create(&api, calendar_id, &body, import, &send_updates).await
        }
        result => result,
    }
    .with_context(|| {
        format!(
            "Failed to create event: {}",
            cmd.event.summary.as_deref().unwrap_or_default()
        )
    })?;

    from_google_with_calendar_tz(&api, calendar_id, google_event).await
}

async fn create(
    api: &GoogleApi,
    calendar_id: &str,
    body: &Value,
    import: bool,
    send_updates: &SendUpdates,
) -> Result<google_calendar::types::Event> {
    if import {
        api.import_event(calendar_id, body).await
    } else {
        api.insert_event(calendar_id, send_updates, body).await
    }
}

fn is_conference_data_error(error: &anyhow::Error) -> bool {
    error.downcast_ref::<GoogleHttpError>().is_some_and(|http| {
        http.status.is_client_error() && http.body.to_ascii_lowercase().contains("conference")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::StatusCode;

    fn http_error(message: &str) -> anyhow::Error {
        GoogleHttpError {
            status: StatusCode::BAD_REQUEST,
            body: message.to_string(),
        }
        .into()
    }

    #[test]
    fn identifies_conference_data_errors_for_insert_retry() {
        let error = http_error(r#"{"error":{"message":"Invalid conferenceData value"}}"#);

        assert!(is_conference_data_error(&error));
    }

    #[test]
    fn does_not_retry_unrelated_insert_errors() {
        let error = http_error(r#"{"error":{"message":"Invalid attendee email"}}"#);

        assert!(!is_conference_data_error(&error));
    }
}
