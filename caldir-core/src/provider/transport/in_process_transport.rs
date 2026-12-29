use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::timeout;

use super::{ProviderTransport, ProviderTransportError};
use crate::provider::{Handler, process_request};

pub(crate) struct InProcessTransport<H>(pub(crate) H);

impl<H> fmt::Debug for InProcessTransport<H> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InProcessTransport")
    }
}

#[async_trait]
impl<H: Handler> ProviderTransport for InProcessTransport<H> {
    async fn exchange(
        &self,
        request: &str,
        timeout_dur: Duration,
    ) -> Result<String, ProviderTransportError> {
        timeout(timeout_dur, process_request(&self.0, request))
            .await
            .map_err(|_| ProviderTransportError::Timeout(timeout_dur))
    }
}
