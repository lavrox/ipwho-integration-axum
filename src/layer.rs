use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use axum::http::Request;
use tower_layer::Layer;
use tower_service::Service;

use crate::{
    client::{IpWho, Shared, Visitor},
    info::IpWhoInfo,
};

impl<S> Layer<S> for IpWho {
    type Service = IpWhoService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        IpWhoService {
            inner,
            shared: self.shared.clone(),
        }
    }
}

/// The service made by the [`IpWho`] layer.
#[derive(Clone)]
pub struct IpWhoService<S> {
    inner: S,
    shared: Arc<Shared>,
}

impl<S, B> Service<Request<B>> for IpWhoService<S>
where
    S: Service<Request<B>> + Clone + Send + 'static,
    S::Future: Send,
    B: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        // The service that was polled ready is the one to call.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        let shared = self.shared.clone();

        let (mut parts, body) = request.into_parts();
        let visitor = shared.visitor(&parts);

        Box::pin(async move {
            let info = match visitor {
                Visitor::Skipped => IpWhoInfo::failed(None, "skipped"),
                Visitor::Nowhere => IpWhoInfo::failed(None, "no_public_ip"),
                Visitor::At(ip) => shared.lookup(ip).await,
            };
            parts.extensions.insert(info);
            inner.call(Request::from_parts(parts, body)).await
        })
    }
}
