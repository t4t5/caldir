//! List events within a time range from a CalDAV calendar.

use anyhow::Result;
use caldir_core::Event;
use caldir_core::rpc::ListEvents;

use crate::caldav::ops;
use crate::remote_config::CaldavRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(sessions: &SessionStore, cmd: ListEvents) -> Result<Vec<Event>> {
    let config = CaldavRemoteConfig::try_from(&cmd.remote)?;
    let (username, password) = super::credentials(sessions, &config).await?;

    ops::fetch_events(
        &username,
        &password,
        &config.caldav_calendar_url,
        &cmd.from,
        &cmd.to,
    )
    .await
}
