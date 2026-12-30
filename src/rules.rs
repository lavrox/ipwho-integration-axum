use std::{
    collections::HashSet,
    fmt,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use axum::{
    http::{HeaderValue, Request, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use tower_layer::Layer;
use tower_service::Service;

use crate::{error::ConfigError, info::IpWhoInfo};

type OnBlock = Arc<dyn Fn(&Parts) -> Response + Send + Sync>;

/// A country rule, used as a layer. The [`IpWho`](crate::IpWho) layer must run
/// before it: add the rule first, and `IpWho` after it.
#[derive(Clone)]
pub struct CountryRule {
    countries: Arc<HashSet<String>>,
    allow: bool,
    block_unknown: bool,
    status: StatusCode,
    on_block: Option<OnBlock>,
}

/// Refuses visitors from the listed countries.
pub fn block_countries<I>(codes: I) -> Result<CountryRule, ConfigError>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    CountryRule::new(codes, false)
}

/// Lets through only visitors from the listed countries. A visitor whose
/// country is not known is let through unless you call
/// [`block_unknown`](CountryRule::block_unknown).
pub fn allow_countries<I>(codes: I) -> Result<CountryRule, ConfigError>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    CountryRule::new(codes, true)
}

impl CountryRule {
    fn new<I>(codes: I, allow: bool) -> Result<Self, ConfigError>
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        let name = if allow {
            "allow_countries"
        } else {
            "block_countries"
        };
        let fail = |message: String| Err(ConfigError(format!("{name}: {message}")));
        let mut countries = HashSet::new();
        for value in codes {
            let value = value.as_ref();
            let code = value.trim().to_ascii_uppercase();
            match code.as_str() {
                "" => {}
                "UK" => return fail("use \"GB\" for the United Kingdom".to_owned()),
                "EU" => {
                    return fail(
                        "\"EU\" is not a country. List each one, or check is_eu".to_owned(),
                    );
                }
                two if two.len() == 2 && two.bytes().all(|byte| byte.is_ascii_uppercase()) => {
                    countries.insert(code);
                }
                _ => return fail(format!("{value:?} is not a two-letter country code")),
            }
        }
        if allow && countries.is_empty() {
            return fail("the list is empty, which would block every country".to_owned());
        }
        Ok(Self {
            countries: Arc::new(countries),
            allow,
            block_unknown: false,
            status: StatusCode::FORBIDDEN,
            on_block: None,
        })
    }

    /// Also refuse visitors whose country is not known. By default they are let
    /// through.
    pub fn block_unknown(mut self) -> Self {
        self.block_unknown = true;
        self
    }

    /// The refusal's status. Default 403.
    pub fn status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// Your own response in place of the refusal.
    pub fn on_block<F, R>(mut self, on_block: F) -> Self
    where
        F: Fn(&Parts) -> R + Send + Sync + 'static,
        R: IntoResponse,
    {
        self.on_block = Some(Arc::new(move |parts: &Parts| {
            on_block(parts).into_response()
        }));
        self
    }

    fn blocks(&self, country_code: Option<&str>) -> bool {
        match country_code {
            None => self.block_unknown,
            Some(code) => self.countries.contains(&code.to_ascii_uppercase()) != self.allow,
        }
    }

    fn refusal(&self, parts: &Parts) -> Response {
        let mut response = match &self.on_block {
            Some(on_block) => on_block(parts),
            None => (self.status, "Sorry, this is not available in your country.").into_response(),
        };
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        response
    }
}

impl fmt::Debug for CountryRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CountryRule")
            .field("countries", &self.countries)
            .field("allow", &self.allow)
            .finish_non_exhaustive()
    }
}

impl<S> Layer<S> for CountryRule {
    type Service = CountryService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        CountryService {
            inner,
            rule: self.clone(),
        }
    }
}

/// The service made by a [`CountryRule`] layer.
#[derive(Clone)]
pub struct CountryService<S> {
    inner: S,
    rule: CountryRule,
}

enum Verdict {
    Pass,
    Refuse,
    NoLookup,
}

impl<S, B> Service<Request<B>> for CountryService<S>
where
    S: Service<Request<B>, Response = Response>,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        let verdict = match request.extensions().get::<IpWhoInfo>() {
            None => Verdict::NoLookup,
            Some(info) if self.rule.blocks(info.country_code.as_deref()) => Verdict::Refuse,
            Some(_) => Verdict::Pass,
        };
        let response = match verdict {
            Verdict::Pass => return Box::pin(self.inner.call(request)),
            Verdict::Refuse => self.rule.refusal(&request.into_parts().0),
            // Never passes: the app is put together wrongly.
            Verdict::NoLookup => {
                eprintln!(
                    "ipwho: a country rule ran without the IpWho layer before it. Add the rule \
                     first, and the IpWho layer after it."
                );
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "ipwho: a country rule ran without the IpWho layer before it",
                )
                    .into_response()
            }
        };
        Box::pin(std::future::ready(Ok(response)))
    }
}
