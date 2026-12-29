use caldir_core::provider::{self, ProviderStorage};
use caldir_provider_caldav::{CaldavProvider, PROVIDER_NAME};

#[tokio::main]
async fn main() -> provider::Result<()> {
    let storage = ProviderStorage::for_provider(PROVIDER_NAME)?;
    provider::run_provider(CaldavProvider::new(storage)).await;
    Ok(())
}
