use async_trait::async_trait;
use caldir_core::rpc::{Connect, ConnectResponse, ListEvents};
use caldir_core::{Event, provider};

struct FixtureProvider;

#[async_trait]
impl provider::Handler for FixtureProvider {
    async fn connect(&self, _: Connect) -> provider::Result<ConnectResponse> {
        Err("fixture provider only supports list_events".into())
    }

    async fn list_events(&self, cmd: ListEvents) -> provider::Result<Vec<Event>> {
        let from = cmd.from.parse()?;
        let to = cmd.to.parse()?;
        let events = Event::from_ics_str(include_str!("../../blood/fixtures/remote.ics"))?;
        Ok(events
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|event| event.has_occurrence_in_range(from, to))
            .collect())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    provider::run_provider(FixtureProvider).await;
}
