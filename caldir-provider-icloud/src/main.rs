//! iCloud Calendar provider binary for caldir.

use caldir_core::provider::{self, ProviderStorage};
use caldir_provider_icloud::{ICloudProvider, PROVIDER_NAME};

#[tokio::main]
async fn main() {
    let storage = ProviderStorage::for_provider(PROVIDER_NAME).unwrap_or_else(|err| {
        eprintln!("caldir-provider-icloud: {err}");
        std::process::exit(1);
    });
    provider::run_provider(ICloudProvider::new(storage)).await
}
