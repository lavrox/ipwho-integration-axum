use std::{net::ToSocketAddrs, sync::Arc};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::sync::Semaphore;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The system resolver, on at most a fixed number of blocking threads. A time
/// limit can stop waiting for a name server but not the thread that is asking
/// it, so without this a stuck name server would pile threads up.
pub(crate) struct LimitedDns(Arc<Semaphore>);

impl LimitedDns {
    pub(crate) fn new(most: usize) -> Self {
        Self(Arc::new(Semaphore::new(most)))
    }
}

impl Resolve for LimitedDns {
    fn resolve(&self, name: Name) -> Resolving {
        let places = self.0.clone();
        Box::pin(async move {
            let place = places.acquire_owned().await?;
            let host = name.as_str().to_owned();
            let found = tokio::task::spawn_blocking(move || {
                // Held until the resolver returns, even if nobody is waiting.
                let _place = place;
                (host.as_str(), 0)
                    .to_socket_addrs()
                    .map(|found| found.collect::<Vec<_>>())
            })
            .await??;
            Ok::<Addrs, BoxError>(Box::new(found.into_iter()))
        })
    }
}
