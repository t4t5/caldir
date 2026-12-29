pub mod connect;
pub mod create_event;
pub mod delete_event;
pub mod list_calendars;
pub mod list_events;
pub mod update_event;

use anyhow::{Context, Result};

use crate::remote_config::CaldavRemoteConfig;
use crate::session::SessionStore;

/// `(username, password)` from `caldav_password_command`, else the stored session.
async fn credentials(
    sessions: &SessionStore,
    config: &CaldavRemoteConfig,
) -> Result<(String, String)> {
    if let Some(command) = &config.caldav_password_command {
        // Hosts can't contain `@`, so the last one splits `user@host`.
        let (username, _host) = config
            .caldav_account
            .rsplit_once('@')
            .context("`caldav_account` must be in the form `user@host`")?;
        return Ok((username.to_string(), command.run().await?));
    }

    let session = sessions.load(&config.caldav_account)?;
    Ok((session.username, session.password))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use caldir_core::RemoteConfigParams;
    use caldir_core::provider::ProviderStorage;
    use tempfile::TempDir;

    fn store_with_session() -> (TempDir, SessionStore) {
        let tmp = TempDir::new().unwrap();
        let store = SessionStore::new(ProviderStorage::new(tmp.path()));
        let session = Session::new(
            "https://caldav.fastmail.com/",
            "alice@example.com",
            "stored",
            "https://p/",
            "https://h/",
        );
        store.save(&session).unwrap();
        (tmp, store)
    }

    fn config(extra: &str) -> CaldavRemoteConfig {
        let params: RemoteConfigParams =
            toml::from_str(&format!("caldav_calendar_url = \"https://cal/\"\n{extra}")).unwrap();
        CaldavRemoteConfig::try_from(&params).unwrap()
    }

    const ACCOUNT: &str = r#"caldav_account = "alice@example.com@caldav.fastmail.com""#;
    const COMMAND: &str = r#"caldav_password_command = ["printf", "from-command"]"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn password_command_wins_over_session() {
        let (_tmp, store) = store_with_session();
        let config = config(&format!("{ACCOUNT}\n{COMMAND}"));
        let creds = credentials(&store, &config).await.unwrap();
        assert_eq!(
            creds,
            ("alice@example.com".to_string(), "from-command".to_string())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn password_command_works_without_session() {
        let tmp = TempDir::new().unwrap();
        let store = SessionStore::new(ProviderStorage::new(tmp.path()));
        let config = config(&format!("{ACCOUNT}\n{COMMAND}"));
        let creds = credentials(&store, &config).await.unwrap();
        assert_eq!(
            creds,
            ("alice@example.com".to_string(), "from-command".to_string())
        );
    }

    #[tokio::test]
    async fn password_command_requires_user_at_host_account() {
        let (_tmp, store) = store_with_session();
        let config = config(&format!("caldav_account = \"alice\"\n{COMMAND}"));
        let err = credentials(&store, &config).await.unwrap_err();
        assert!(err.to_string().contains("user@host"));
    }

    #[tokio::test]
    async fn falls_back_to_session() {
        let (_tmp, store) = store_with_session();
        let creds = credentials(&store, &config(ACCOUNT)).await.unwrap();
        assert_eq!(
            creds,
            ("alice@example.com".to_string(), "stored".to_string())
        );
    }
}
