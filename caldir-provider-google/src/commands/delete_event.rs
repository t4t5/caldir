use anyhow::{Context, Result};
use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::DeleteEvent;

use crate::app_config::AppConfigStore;
use crate::constants::PROVIDER_NAME;
use crate::event_id::google_api_id;
use crate::google_api::GoogleApi;
use crate::notifications::send_updates;
use crate::remote_config::GoogleRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(cmd: DeleteEvent) -> Result<()> {
    let config = GoogleRemoteConfig::try_from(&cmd.remote)?;
    let account_email = &config.google_account;
    let calendar_id = &config.google_calendar_id;

    let google_event_id = &google_api_id(&cmd.event).context("Cannot delete event")?;

    let storage = ProviderStorage::for_provider(PROVIDER_NAME)?;
    let session_store = SessionStore::new(storage.clone());
    let app_config_store = AppConfigStore::new(storage);

    let session = session_store
        .load_valid(account_email, &app_config_store)
        .await?;
    let api = GoogleApi::new(session.access_token());

    api.delete_event(
        calendar_id,
        google_event_id,
        &send_updates(&cmd.event, account_email, calendar_id),
    )
    .await
    .context("Failed to delete event")
}
