//! Webcal (ICS subscription) provider binary for caldir.

use caldir_core::provider::{self, ProviderStorage};
use caldir_provider_webcal::{PROVIDER_NAME, WebcalProvider};

#[tokio::main]
async fn main() {
    let storage = ProviderStorage::for_provider(PROVIDER_NAME).unwrap_or_else(|err| {
        eprintln!("caldir-provider-webcal: {err}");
        std::process::exit(1);
    });
    provider::run_provider(WebcalProvider::new(storage)).await
}
