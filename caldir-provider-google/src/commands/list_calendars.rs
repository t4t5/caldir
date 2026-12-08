//! List Google Calendars (name + config) for a given account.

use anyhow::{Context, Result};
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::ListCalendars;
use caldir_core::{CalendarConfig, ProviderSlug, RemoteConfig};
use google_calendar::types::CalendarListEntry;

use crate::app_config::AppConfigStore;
use crate::constants::PROVIDER_NAME;
use crate::google_api::GoogleApi;
use crate::remote_config::GoogleRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: ListCalendars) -> Result<Vec<CalendarConfig>> {
    let account_email = &cmd.account_identifier;

    let storage = ProviderStorage::for_provider(PROVIDER_NAME)?;
    let session_store = SessionStore::new(storage.clone());
    let app_config_store = AppConfigStore::new(storage);

    let session = session_store
        .load_valid(account_email, &app_config_store)
        .await?;
    let api = GoogleApi::new(session.access_token());

    let google_calendars = api
        .list_calendars()
        .await
        .context("Failed to fetch calendars")?;

    let calendar_configs = google_calendars
        .iter()
        .map(|cal| calendar_to_config(account_email, cal))
        .collect();

    Ok(calendar_configs)
}

fn calendar_to_config(account_email: &str, cal: &CalendarListEntry) -> CalendarConfig {
    let params = GoogleRemoteConfig::new(account_email, &cal.id).into_remote_config_params();
    let remote_config = RemoteConfig::new(ProviderSlug::from(PROVIDER_NAME), params);
    let read_only = !matches!(cal.access_role.as_str(), "writer" | "owner");

    let name = if !cal.summary_override.is_empty() {
        cal.summary_override.clone()
    } else if !cal.summary.is_empty() {
        cal.summary.clone()
    } else {
        cal.id.clone()
    };

    CalendarConfig::new(
        Some(name),
        Some(cal.background_color.clone()),
        Some(read_only),
        Some(remote_config),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, summary: &str, summary_override: &str) -> CalendarListEntry {
        let mut cal: CalendarListEntry = serde_json::from_value(serde_json::json!({})).unwrap();
        cal.id = id.into();
        cal.summary = summary.into();
        cal.summary_override = summary_override.into();
        cal.access_role = "owner".into();
        cal
    }

    #[test]
    fn prefers_summary_override_over_summary_and_id() {
        let renamed = calendar_to_config("me@example.com", &entry("id1", "Work", "My Work"));
        assert_eq!(renamed.name(), Some("My Work"));

        let default_name = calendar_to_config("me@example.com", &entry("id2", "Work", ""));
        assert_eq!(default_name.name(), Some("Work"));

        let fallback_id = calendar_to_config("me@example.com", &entry("id3", "", ""));
        assert_eq!(fallback_id.name(), Some("id3"));
    }
}
