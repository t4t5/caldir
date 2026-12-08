use anyhow::Result;
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::ListCalendars;
use caldir_core::{CalendarConfig, ProviderSlug, RemoteConfig};

use crate::app_config::AppConfigStore;
use crate::constants::PROVIDER_NAME;
use crate::graph_api::client::GraphClient;
use crate::graph_api::types::GraphCalendar;
use crate::remote_config::OutlookRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: ListCalendars) -> Result<Vec<CalendarConfig>> {
    let account_email = &cmd.account_identifier;

    let storage = ProviderStorage::for_provider(PROVIDER_NAME)?;
    let session_store = SessionStore::new(storage.clone());
    let app_config_store = AppConfigStore::new(storage);

    let session = session_store
        .load_valid(account_email, &app_config_store)
        .await?;
    let graph = GraphClient::new(session.access_token());

    let calendars: Vec<GraphCalendar> = graph.get_paged("/me/calendars?$top=100").await?;

    let calendar_configs = calendars
        .iter()
        .map(|cal| {
            let params =
                OutlookRemoteConfig::new(account_email, &cal.id).into_remote_config_params();
            let remote_config = RemoteConfig::new(ProviderSlug::from(PROVIDER_NAME), params);
            let read_only = !cal.can_edit;
            let color = resolve_calendar_color(&cal.hex_color, &cal.color);

            CalendarConfig::new(
                Some(cal.name.clone()),
                Some(color),
                Some(read_only),
                Some(remote_config),
            )
        })
        .collect();

    Ok(calendar_configs)
}

fn resolve_calendar_color(hex_color: &str, color: &str) -> String {
    let trimmed = hex_color.trim();
    if trimmed.starts_with('#') && (trimmed.len() == 7 || trimmed.len() == 4) {
        return trimmed.to_string();
    }
    graph_color_to_hex(color)
}

fn graph_color_to_hex(color: &str) -> String {
    match color {
        "auto" | "lightBlue" => "#4285f4",
        "lightGreen" => "#0b8043",
        "lightOrange" => "#f4511e",
        "lightGray" => "#616161",
        "lightYellow" => "#e4c441",
        "lightTeal" => "#009688",
        "lightPink" => "#d81b60",
        "lightBrown" => "#795548",
        "lightRed" => "#d50000",
        "maxColor" => "#4285f4",
        _ => "#4285f4",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_hex_color_over_named_color() {
        assert_eq!(resolve_calendar_color("#12ab34", "lightRed"), "#12ab34");
        assert_eq!(resolve_calendar_color("", "lightRed"), "#d50000");
        assert_eq!(resolve_calendar_color("auto", "lightGreen"), "#0b8043");
    }
}
