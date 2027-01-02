//! Update an existing event on iCloud Calendar.

use anyhow::Result;
use caldir_core::Event;
use caldir_core::rpc::UpdateEvent;
use caldir_provider_caldav::caldav::ops;

use crate::remote_config::ICloudRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(sessions: &SessionStore, cmd: UpdateEvent) -> Result<Event> {
    let config = ICloudRemoteConfig::try_from(&cmd.remote)?;
    let (username, password) = crate::commands::credentials(sessions, &config).await?;

    ops::update_event(
        &username,
        &password,
        &config.icloud_calendar_url,
        super::normalize_event(cmd.event),
    )
    .await
    .map(super::normalize_event)
}
