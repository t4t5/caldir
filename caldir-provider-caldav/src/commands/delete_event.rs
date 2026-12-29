//! Delete an event from a CalDAV calendar.

use anyhow::Result;
use caldir_core::rpc::DeleteEvent;

use crate::caldav::ops;
use crate::remote_config::CaldavRemoteConfig;
use crate::session::SessionStore;

pub async fn handle(sessions: &SessionStore, cmd: DeleteEvent) -> Result<()> {
    let config = CaldavRemoteConfig::try_from(&cmd.remote)?;
    let (username, password) = super::credentials(sessions, &config).await?;

    ops::delete_event(
        &username,
        &password,
        &config.caldav_calendar_url,
        &cmd.event.event_instance_id(),
    )
    .await
}
