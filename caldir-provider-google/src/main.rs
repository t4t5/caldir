//! Google Calendar provider for caldir.

mod app_config;
mod commands;
mod constants;
mod event_id;
mod google_api;
mod google_event;
mod notifications;
mod remote_config;
mod session;
#[cfg(test)]
mod test_server;

use async_trait::async_trait;
use caldir_core::rpc::{
    Connect, ConnectResponse, CreateEvent, DeleteEvent, ListCalendars, ListEvents, UpdateEvent,
};
use caldir_core::{CalendarConfig, Event, provider};

struct GoogleProvider;

#[async_trait]
impl provider::Handler for GoogleProvider {
    async fn connect(&self, cmd: Connect) -> provider::Result<ConnectResponse> {
        Ok(commands::connect::handle(cmd).await?)
    }

    async fn list_calendars(&self, cmd: ListCalendars) -> provider::Result<Vec<CalendarConfig>> {
        Ok(commands::list_calendars::handle(cmd).await?)
    }

    async fn list_events(&self, cmd: ListEvents) -> provider::Result<Vec<Event>> {
        Ok(commands::list_events::handle(cmd).await?)
    }

    async fn create_event(&self, cmd: CreateEvent) -> provider::Result<Event> {
        Ok(commands::create_event::handle(cmd).await?)
    }

    async fn update_event(&self, cmd: UpdateEvent) -> provider::Result<Event> {
        Ok(commands::update_event::handle(cmd).await?)
    }

    async fn delete_event(&self, cmd: DeleteEvent) -> provider::Result<()> {
        Ok(commands::delete_event::handle(cmd).await?)
    }
}

#[tokio::main]
async fn main() {
    provider::run_provider(GoogleProvider).await
}
