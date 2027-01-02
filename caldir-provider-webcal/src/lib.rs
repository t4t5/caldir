//! Webcal (ICS subscription) provider for caldir.
//!
//! Webcal subscriptions are read-only, so they only implement `connect` and `list_events`.

mod cache;
mod commands;
mod constants;
mod http;
mod remote_config;

use async_trait::async_trait;
use caldir_core::Event;
use caldir_core::provider::{self, ProviderStorage};
use caldir_core::rpc::{Connect, ConnectResponse, ListEvents};

use cache::FeedCache;
pub use constants::PROVIDER_NAME;

/// Webcal handler with caller-provided cache storage.
pub struct WebcalProvider {
    cache: FeedCache,
}

impl WebcalProvider {
    pub fn new(storage: ProviderStorage) -> Self {
        Self {
            cache: FeedCache::new(storage.root().join("cache")),
        }
    }
}

#[async_trait]
impl provider::Handler for WebcalProvider {
    async fn connect(&self, cmd: Connect) -> provider::Result<ConnectResponse> {
        Ok(commands::connect::handle(cmd).await?)
    }

    async fn list_events(&self, cmd: ListEvents) -> provider::Result<Vec<Event>> {
        Ok(commands::list_events::handle(Some(&self.cache), cmd).await?)
    }
}
