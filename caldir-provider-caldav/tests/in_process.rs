mod support;

use caldir_core::provider::ProviderStorage;
use caldir_core::rpc::ConnectResponse;
use caldir_core::{Caldir, CaldirConfig, DateRange, Provider, ProviderError, ProviderRegistry};
use caldir_provider_caldav::{CaldavProvider, PROVIDER_NAME};
use support::{Server, calendar, component, event};

#[tokio::test]
async fn syncs_in_process_with_app_storage() -> anyhow::Result<()> {
    let server = Server::new(Some(calendar(&[component(None)])), false).await;
    let tmp = tempfile::tempdir()?;
    let config_path = tmp.path().join("config.toml");
    let mut config = CaldirConfig::default();
    config.set_data_dir(tmp.path().join("calendars"));
    config.write(&config_path)?;

    let storage = ProviderStorage::new(tmp.path().join("providers/caldav"));
    let mut providers = ProviderRegistry::new();
    providers.add(Provider::from_handler(
        PROVIDER_NAME,
        CaldavProvider::new(storage),
    ));
    let caldir = Caldir::load_with_providers(config_path, providers)?;
    let provider = caldir.provider(&PROVIDER_NAME.into())?;
    assert_eq!(caldir.providers().slugs(), [provider.slug()]);

    let base_url = server.url.strip_suffix("calendar/").unwrap();
    let credentials = [
        ("server_url".into(), base_url.into()),
        ("username".into(), "jane".into()),
        ("password".into(), "pw".into()),
    ];
    let ConnectResponse::Done {
        account_identifier: Some(id),
        ..
    } = provider
        .connect(Default::default(), credentials.into_iter().collect())
        .await?
    else {
        panic!("expected a connected CalDAV account");
    };

    let other = CaldavProvider::new(ProviderStorage::new(tmp.path().join("other")));
    let other_account = Provider::from_handler(PROVIDER_NAME, other).provider_account(id.clone());
    assert!(matches!(
        other_account.list_calendars().await,
        Err(ProviderError::Provider(message)) if message.contains("session") && message.contains("not found")
    ));

    let calendars = provider.provider_account(id).list_calendars().await?;
    let [personal] = calendars.try_into().unwrap();
    let local = caldir.create_calendar("personal", Some(personal))?;
    let mut connection = caldir.connections().pop().unwrap()?;
    let range = DateRange::default();
    let diff = connection.diff(&range).await?;
    connection.apply_incoming_diff(&diff)?;
    let mut file = local.events()?.pop().unwrap();
    assert_eq!(file.event(), &event(None));

    let mut edited = file.event().clone();
    edited.summary = Some("Water garden".into());
    file.update(edited.clone())?;
    let diff = connection.diff(&range).await?;
    connection.apply_outgoing_diff(&diff).await?;
    assert_eq!(server.events(), vec![edited]);
    assert!(connection.diff(&range).await?.is_empty());
    Ok(())
}
