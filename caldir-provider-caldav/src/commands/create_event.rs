//! Create a new event on a CalDAV calendar.

use anyhow::Result;
use caldir_core::Event;
use caldir_core::rpc::CreateEvent;

use crate::caldav::ops;
use crate::remote_config::CaldavRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(sessions: &SessionStore, cmd: CreateEvent) -> Result<Event> {
    let config = CaldavRemoteConfig::try_from(&cmd.remote)?;
    let (username, password) = super::credentials(sessions, &config).await?;

    ops::create_event(&username, &password, &config.caldav_calendar_url, cmd.event).await
}
