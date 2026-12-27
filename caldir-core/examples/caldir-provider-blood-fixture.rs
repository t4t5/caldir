use async_trait::async_trait;
use caldir_core::provider::{self, ProviderStorage};
use caldir_core::rpc::{
    Connect, ConnectResponse, CreateEvent, DeleteEvent, ListEvents, UpdateEvent,
};
use caldir_core::{Calendar, Event, EventUid, RemoteConfigParams, XProperty};

struct FixtureProvider;

fn writable(params: &RemoteConfigParams) -> provider::Result<Calendar> {
    if params.get("fixture_id").and_then(|v| v.as_str()) != Some("writable")
        || std::env::var_os("CALDIR_PROVIDER_STORAGE_DIR").is_none_or(|s| s.is_empty())
    {
        return Err("expected writable fixture and isolated storage".into());
    }
    let store = ProviderStorage::for_provider("blood-fixture")?;
    Ok(Calendar::load(&store.root().join("events"))?)
}

#[async_trait]
impl provider::Handler for FixtureProvider {
    async fn connect(&self, _: Connect) -> provider::Result<ConnectResponse> {
        Err("configure the fixture directly".into())
    }

    async fn list_events(&self, cmd: ListEvents) -> provider::Result<Vec<Event>> {
        let from = cmd.from.parse()?;
        let to = cmd.to.parse()?;
        let events = if cmd.remote.is_empty() {
            Event::from_ics_str(include_str!("../../blood/fixtures/remote.ics"))?
                .into_iter()
                .collect::<Result<Vec<_>, _>>()?
        } else {
            writable(&cmd.remote)?
                .events()?
                .into_iter()
                .map(|file| file.event().clone())
                .collect()
        };
        Ok(events
            .into_iter()
            .filter(|event| event.has_occurrence_in_range(from, to))
            .collect())
    }

    async fn create_event(&self, cmd: CreateEvent) -> provider::Result<Event> {
        let calendar = writable(&cmd.remote)?;
        let mut event = cmd.event;
        if event.uid.as_str() == "reject@fixture.test" {
            return Err("fixture rejected create".into());
        }
        if event.uid.as_str() == "assign@fixture.test" {
            event.uid = EventUid::new("assigned@fixture.test");
        }
        if calendar
            .event_by_instance_id(&event.event_instance_id())?
            .is_some()
        {
            return Err("duplicate fixture event".into());
        }
        if event.x_property("X-FIXTURE-ID").is_none() {
            let mut property = XProperty::new("X-FIXTURE-ID", "server");
            property.params.push(("REV".into(), "1".into()));
            event.x_properties.push(property);
        }
        calendar.create_event(event.clone())?;
        Ok(event)
    }

    async fn update_event(&self, cmd: UpdateEvent) -> provider::Result<Event> {
        let calendar = writable(&cmd.remote)?;
        let mut file = calendar
            .event_by_instance_id(&cmd.event.event_instance_id())?
            .ok_or("missing fixture event")?;
        file.update(cmd.event.clone())?;
        Ok(cmd.event)
    }

    async fn delete_event(&self, cmd: DeleteEvent) -> provider::Result<()> {
        let calendar = writable(&cmd.remote)?;
        let file = calendar
            .event_by_instance_id(&cmd.event.event_instance_id())?
            .ok_or("missing fixture event")?;
        file.delete()?;
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    provider::run_provider(FixtureProvider).await;
}
