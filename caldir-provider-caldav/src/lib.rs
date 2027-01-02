//! Generic CalDAV provider for caldir.

pub mod caldav;
mod commands;
mod constants;
mod remote_config;
mod session;

use async_trait::async_trait;
use caldir_core::provider::{self, ProviderStorage};
use caldir_core::rpc::{
    Connect, ConnectResponse, CreateEvent, DeleteEvent, ListCalendars, ListEvents, UpdateEvent,
};
use caldir_core::{CalendarConfig, Event};
use session::SessionStore;

pub use constants::PROVIDER_NAME;

/// CalDAV handler with caller-provided credential storage.
pub struct CaldavProvider {
    sessions: SessionStore,
}

impl CaldavProvider {
    pub fn new(storage: ProviderStorage) -> Self {
        Self {
            sessions: SessionStore::new(storage),
        }
    }

    /// Delete stored credentials for `account_identifier`, if present.
    pub fn delete_session(&self, account_identifier: &str) -> anyhow::Result<()> {
        self.sessions.delete(account_identifier)
    }
}

#[async_trait]
impl provider::Handler for CaldavProvider {
    async fn connect(&self, cmd: Connect) -> provider::Result<ConnectResponse> {
        Ok(commands::connect::handle(&self.sessions, cmd).await?)
    }

    async fn list_calendars(&self, cmd: ListCalendars) -> provider::Result<Vec<CalendarConfig>> {
        Ok(commands::list_calendars::handle(&self.sessions, cmd).await?)
    }

    async fn list_events(&self, cmd: ListEvents) -> provider::Result<Vec<Event>> {
        Ok(commands::list_events::handle(&self.sessions, cmd).await?)
    }

    async fn create_event(&self, cmd: CreateEvent) -> provider::Result<Event> {
        Ok(commands::create_event::handle(&self.sessions, cmd).await?)
    }

    async fn update_event(&self, cmd: UpdateEvent) -> provider::Result<Event> {
        Ok(commands::update_event::handle(&self.sessions, cmd).await?)
    }

    async fn delete_event(&self, cmd: DeleteEvent) -> provider::Result<()> {
        Ok(commands::delete_event::handle(&self.sessions, cmd).await?)
    }
}
