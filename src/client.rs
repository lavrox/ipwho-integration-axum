//! The settings, the cache and the lookups.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, connect_info::MockConnectInfo},
    http::{HeaderValue, request::Parts},
};
use serde_json::Value;
use tokio::sync::{Semaphore, watch};

use crate::{
    address::{self, Key},
    dns::LimitedDns,
    error::{ConfigError, LookupError},
    info::IpWhoInfo,
};

const API_URL: &str = "https://api.ipwho.org";
const FIELDS: &str = "geoLocation,timezone,currency,security";
const USER_AGENT: &str = concat!("ipwho-axum/", env!("CARGO_PKG_VERSION"));
const MAX_BODY: usize = 1 << 20;
/// The most lookups running at once.
const MAX_IN_FLIGHT: usize = 100;
const MAX_DNS_THREADS: usize = 32;
/// The most `on_error` calls running at once.
const MAX_HOOKS: usize = 100;
const RETRY_AFTER: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

type ClientIp = Arc<dyn Fn(&Parts) -> Option<IpAddr> + Send + Sync>;
type Skip = Arc<dyn Fn(&Parts) -> bool + Send + Sync>;
type OnError = Arc<dyn Fn(&LookupError) + Send + Sync>;

/// Settings for [`IpWho`]. Get one from [`IpWho::builder`].
pub struct Builder {
    api_key: Option<String>,
    base_url: String,
    timeout: Duration,
    cache_ttl: Duration,
    max_entries: usize,
    trusted_proxies: usize,
    client_ip: Option<ClientIp>,
    skip: Option<Skip>,
    on_error: OnError,
}

impl Builder {
    /// Default: the `IPWHO_API_KEY` environment variable.
    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    /// Where the API is, for tests or a gateway of your own. It must be
    /// `https`, except on this machine.
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Longest a request waits for a lookup. Default 1.5 seconds.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// How long an answer is kept. Default 24 hours.
    pub fn cache_ttl(mut self, cache_ttl: Duration) -> Self {
        self.cache_ttl = cache_ttl;
        self
    }

    /// Most addresses kept in memory. Default 10,000.
    pub fn max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }

    /// The number of proxies you control in front of the app. The visitor's
    /// address is counted that far from the right of `X-Forwarded-For`.
    /// Default 0: forwarded headers are ignored.
    pub fn trusted_proxies(mut self, trusted_proxies: usize) -> Self {
        self.trusted_proxies = trusted_proxies;
        self
    }

    /// Your own source of the visitor's address, in place of `ConnectInfo` and
    /// `trusted_proxies`.
    pub fn client_ip<F>(mut self, client_ip: F) -> Self
    where
        F: Fn(&Parts) -> Option<IpAddr> + Send + Sync + 'static,
    {
        self.client_ip = Some(Arc::new(client_ip));
        self
    }

    /// Return true to make no lookup for a request.
    pub fn skip<F>(mut self, skip: F) -> Self
    where
        F: Fn(&Parts) -> bool + Send + Sync + 'static,
    {
        self.skip = Some(Arc::new(skip));
        self
    }

    /// Receives failed lookups. Default: printed to standard error. It runs on
    /// a blocking thread, so it never delays the request.
    pub fn on_error<F>(mut self, on_error: F) -> Self
    where
        F: Fn(&LookupError) + Send + Sync + 'static,
    {
        self.on_error = Arc::new(on_error);
        self
    }

    pub fn build(self) -> Result<IpWho, ConfigError> {
        let fail = |message: &str| Err(ConfigError(message.to_owned()));

        let key = self
            .api_key
            .or_else(|| std::env::var("IPWHO_API_KEY").ok())
            .unwrap_or_default();
        let key = key.trim();
        if key.is_empty() {
            return fail(
                "set IPWHO_API_KEY or call api_key(). Free key: https://www.ipwho.org/free-plan",
            );
        }
        if !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return fail("the API key has characters that can't be sent in a header");
        }
        let Ok(mut key) = HeaderValue::from_str(key) else {
            return fail("the API key can't be sent in a header");
        };
        key.set_sensitive(true);

        if self.timeout.is_zero() || self.timeout > Duration::from_secs(600) {
            return fail("timeout must be more than zero and at most 10 minutes");
        }
        if self.cache_ttl > 365 * DAY {
            return fail("cache_ttl must be at most 365 days");
        }
        if self.max_entries == 0 {
            return fail("max_entries must be at least 1");
        }

        let base_url = self.base_url.trim_end_matches('/').to_owned();
        let allowed = reqwest::Url::parse(&base_url).ok().filter(|url| {
            let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
            url.scheme() == "https" || (url.scheme() == "http" && local)
        });
        let Some(url) = allowed else {
            return fail("base_url must be an https URL");
        };

        let mut http = reqwest::Client::builder()
            // A redirect is refused, so the key can't be sent anywhere else.
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .timeout(self.timeout)
            .user_agent(USER_AGENT)
            .dns_resolver(LimitedDns::new(MAX_DNS_THREADS));
        // Plain http is for this machine only. A proxy from the environment
        // would be handed the key in the clear.
        if url.scheme() == "http" {
            http = http.no_proxy();
        }
        let http = http.build().map_err(client_error)?;

        Ok(IpWho {
            shared: Arc::new(Shared {
                key,
                base_url,
                http,
                timeout: self.timeout,
                cache_ttl: self.cache_ttl,
                max_entries: self.max_entries,
                trusted_proxies: self.trusted_proxies,
                client_ip: self.client_ip,
                skip: self.skip,
                on_error: self.on_error,
                hooks: Arc::new(Semaphore::new(MAX_HOOKS)),
                warned_no_public_ip: AtomicBool::new(false),
                warned_no_connect_info: AtomicBool::new(false),
                state: Mutex::new(State::default()),
            }),
        })
    }
}

/// reqwest's own message is only "builder error"; the reason is in its sources.
/// The client holds no key, so none can be in them.
fn client_error(error: reqwest::Error) -> ConfigError {
    let mut message = format!(
        "the HTTP client could not be built (if this system has no CA certificates, \
         install ca-certificates): {error}"
    );
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        message.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    ConfigError(message)
}

/// The lookup layer. Add it to a `Router`; handlers then take
/// [`IpWhoInfo`](crate::IpWhoInfo). Clones share one cache.
#[derive(Clone)]
pub struct IpWho {
    pub(crate) shared: Arc<Shared>,
}

impl IpWho {
    pub fn builder() -> Builder {
        Builder {
            api_key: None,
            base_url: API_URL.to_owned(),
            timeout: Duration::from_millis(1500),
            cache_ttl: DAY,
            max_entries: 10_000,
            trusted_proxies: 0,
            client_ip: None,
            skip: None,
            on_error: Arc::new(|error: &LookupError| eprintln!("{error}")),
        }
    }

    /// The default settings, with the key from `IPWHO_API_KEY`.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::builder().build()
    }
}

impl fmt::Debug for IpWho {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IpWho { .. }")
    }
}

/// Where a request's visitor is to be looked up.
pub(crate) enum Visitor {
    Skipped,
    Nowhere,
    At(IpAddr),
}

struct Entry {
    sequence: u64,
    expires: Instant,
    answer: IpWhoInfo,
    /// The last real answer.
    known: Option<IpWhoInfo>,
}

#[derive(Default)]
struct State {
    entries: HashMap<Key, Entry>,
    /// Insertion order, for dropping the oldest entry.
    order: BTreeMap<u64, Key>,
    sequence: u64,
    flights: HashMap<Key, watch::Receiver<Option<IpWhoInfo>>>,
    /// After a refusal that would only repeat.
    paused: Option<(Instant, String)>,
}

enum Outcome {
    Reply(u16, Option<Value>),
    Timeout,
    Network,
}

enum Kind {
    Answered,
    Failed(Option<u16>),
    Refused(u16, Duration),
}

enum Step {
    Done(IpWhoInfo),
    Wait(watch::Receiver<Option<IpWhoInfo>>),
}

pub(crate) struct Shared {
    key: HeaderValue,
    base_url: String,
    http: reqwest::Client,
    timeout: Duration,
    cache_ttl: Duration,
    max_entries: usize,
    trusted_proxies: usize,
    client_ip: Option<ClientIp>,
    skip: Option<Skip>,
    on_error: OnError,
    hooks: Arc<Semaphore>,
    warned_no_public_ip: AtomicBool,
    warned_no_connect_info: AtomicBool,
    state: Mutex<State>,
}

impl Shared {
    pub(crate) fn visitor(&self, parts: &Parts) -> Visitor {
        if self.skip.as_ref().is_some_and(|skip| skip(parts)) {
            return Visitor::Skipped;
        }
        if let Some(ip) = self.address(parts) {
            return Visitor::At(ip);
        }
        // A forwarded request with no public address usually means a proxy
        // setting is wrong, and then no visitor's country is ever known.
        if parts.headers.contains_key("x-forwarded-for")
            && !self.warned_no_public_ip.swap(true, Ordering::Relaxed)
        {
            self.report(LookupError {
                code: "no_public_ip".to_owned(),
                status: None,
                message: Some(
                    "no public address for a forwarded request. Check trusted_proxies or client_ip.",
                ),
            });
        }
        Visitor::Nowhere
    }

    fn address(&self, parts: &Parts) -> Option<IpAddr> {
        if let Some(client_ip) = &self.client_ip {
            return client_ip(parts).and_then(address::public);
        }
        // All header lines, split as bytes so that no line can drop out of the count.
        let forwarded: Vec<&[u8]> = if self.trusted_proxies == 0 {
            Vec::new()
        } else {
            parts
                .headers
                .get_all("x-forwarded-for")
                .iter()
                .flat_map(|line| line.as_bytes().split(|&byte| byte == b','))
                .collect()
        };
        // Counted from the right: what is further left was written by the visitor.
        let back = self.trusted_proxies.min(forwarded.len());
        if back > 0 {
            let entry = std::str::from_utf8(forwarded[forwarded.len() - back]).ok()?;
            return address::parse(entry).and_then(address::public);
        }

        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip())
            .or_else(|| {
                parts
                    .extensions
                    .get::<MockConnectInfo<SocketAddr>>()
                    .map(|info| info.0.ip())
            });
        if peer.is_none() && !self.warned_no_connect_info.swap(true, Ordering::Relaxed) {
            self.report(LookupError {
                code: "no_connect_info".to_owned(),
                status: None,
                message: Some(
                    "no ConnectInfo<SocketAddr>, so there is no address to look up. Serve the \
                     app with into_make_service_with_connect_info::<SocketAddr>().",
                ),
            });
        }
        peer.and_then(address::public)
    }

    pub(crate) async fn lookup(self: &Arc<Self>, ip: IpAddr) -> IpWhoInfo {
        let key = Key::of(ip);
        let mut info = match self.start(key, ip) {
            Step::Done(info) => info,
            Step::Wait(mut receiver) => {
                let answer = receiver
                    .wait_for(|answer| answer.is_some())
                    .await
                    .ok()
                    .and_then(|answer| (*answer).clone());
                match answer {
                    Some(info) => info,
                    // The lookup's task ended without an answer.
                    None => {
                        self.state().flights.remove(&key);
                        IpWhoInfo::failed(Some(ip), "network_error")
                    }
                }
            }
        };
        // Addresses in one IPv6 block share an answer, so put this visitor's own on it.
        info.ip = Some(ip);
        info
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // The lock is held only here and in `land`, never across an await.
    fn start(self: &Arc<Self>, key: Key, ip: IpAddr) -> Step {
        let now = Instant::now();
        let mut state = self.state();
        if let Some(entry) = state.entries.get(&key).filter(|entry| entry.expires > now) {
            return Step::Done(entry.answer.clone());
        }
        // Requests that arrive together share one lookup.
        if let Some(receiver) = state.flights.get(&key) {
            return Step::Wait(receiver.clone());
        }
        // Used when a new lookup can't be made, so a failure doesn't turn a
        // known country into an unknown one.
        let known = state
            .entries
            .get(&key)
            .and_then(|entry| entry.known.clone());
        let paused = state.paused.as_ref().filter(|(until, _)| *until > now);
        if let Some((_, code)) = paused {
            return Step::Done(known.unwrap_or_else(|| IpWhoInfo::failed(Some(ip), code)));
        }
        if state.flights.len() >= MAX_IN_FLIGHT {
            return Step::Done(known.unwrap_or_else(|| IpWhoInfo::failed(Some(ip), "timeout")));
        }
        let (sender, receiver) = watch::channel(None);
        state.flights.insert(key, receiver.clone());
        // A task of its own: a visitor who goes away doesn't cancel the lookup.
        tokio::spawn(self.clone().fly(key, ip, known, sender));
        Step::Wait(receiver)
    }

    async fn fly(
        self: Arc<Self>,
        key: Key,
        ip: IpAddr,
        known: Option<IpWhoInfo>,
        sender: watch::Sender<Option<IpWhoInfo>>,
    ) {
        let outcome = tokio::time::timeout(self.timeout, self.request(ip))
            .await
            .unwrap_or(Outcome::Timeout);
        let (answer, failure) = self.land(key, ip, known, outcome);
        // Nobody may be waiting any more; the answer is cached all the same.
        let _ = sender.send(Some(answer));
        if let Some(failure) = failure {
            self.report(failure);
        }
    }

    // The client's error is not passed on: it could carry request details.
    async fn request(&self, ip: IpAddr) -> Outcome {
        let failed = |error: reqwest::Error| {
            if error.is_timeout() {
                Outcome::Timeout
            } else {
                Outcome::Network
            }
        };
        let sent = self
            .http
            .get(format!("{}/ip/{ip}?get={FIELDS}", self.base_url))
            .header("x-api-key", self.key.clone())
            .send()
            .await;
        let mut response = match sent {
            Ok(response) => response,
            Err(error) => return failed(error),
        };
        let status = response.status().as_u16();
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_BODY => {
                    body.extend_from_slice(&chunk);
                }
                Ok(Some(_)) => return Outcome::Network,
                Ok(None) => break,
                Err(error) => return failed(error),
            }
        }
        Outcome::Reply(status, serde_json::from_slice(&body).ok())
    }

    fn land(
        &self,
        key: Key,
        ip: IpAddr,
        known: Option<IpWhoInfo>,
        outcome: Outcome,
    ) -> (IpWhoInfo, Option<LookupError>) {
        let (info, kind) = interpret(ip, outcome);
        let failure = |status| {
            info.error.as_ref().map(|code| LookupError {
                code: code.clone(),
                status,
                message: None,
            })
        };
        let now = Instant::now();
        let mut state = self.state();
        state.flights.remove(&key);
        match kind {
            Kind::Answered => {
                let entry = (info.clone(), Some(info.clone()));
                self.store(&mut state, key, now + self.cache_ttl, entry);
                (info, None)
            }
            Kind::Failed(status) => {
                let failure = failure(status);
                let answer = known.clone().unwrap_or(info);
                self.store(&mut state, key, now + RETRY_AFTER, (answer.clone(), known));
                (answer, failure)
            }
            Kind::Refused(status, pause) => {
                let failure = failure(Some(status));
                // A short pause arriving late must not cut a longer one.
                let until = now + pause;
                if state.paused.as_ref().is_none_or(|(set, _)| until > *set) {
                    state.paused = info.error.clone().map(|code| (until, code));
                }
                match known {
                    Some(known) => {
                        let entry = (known.clone(), Some(known.clone()));
                        self.store(&mut state, key, now, entry);
                        (known, failure)
                    }
                    None => {
                        if let Some(old) = state.entries.remove(&key) {
                            state.order.remove(&old.sequence);
                        }
                        (info, failure)
                    }
                }
            }
        }
    }

    fn store(
        &self,
        state: &mut State,
        key: Key,
        expires: Instant,
        (answer, known): (IpWhoInfo, Option<IpWhoInfo>),
    ) {
        state.sequence += 1;
        let sequence = state.sequence;
        let entry = Entry {
            sequence,
            expires,
            answer,
            known,
        };
        if let Some(old) = state.entries.insert(key, entry) {
            state.order.remove(&old.sequence);
        }
        state.order.insert(sequence, key);
        while state.entries.len() > self.max_entries {
            let Some((_, oldest)) = state.order.pop_first() else {
                break;
            };
            state.entries.remove(&oldest);
        }
    }

    // on_error runs apart, so that it can't slow or fail a request.
    fn report(&self, error: LookupError) {
        let Ok(place) = self.hooks.clone().try_acquire_owned() else {
            return;
        };
        let on_error = self.on_error.clone();
        tokio::task::spawn_blocking(move || {
            let _place = place;
            on_error(&error);
        });
    }
}

fn interpret(ip: IpAddr, outcome: Outcome) -> (IpWhoInfo, Kind) {
    let failed = |code: &str| IpWhoInfo::failed(Some(ip), code);
    let (status, mut body) = match outcome {
        Outcome::Reply(status, body) => (status, body.unwrap_or(Value::Null)),
        Outcome::Timeout => return (failed("timeout"), Kind::Failed(None)),
        Outcome::Network => return (failed("network_error"), Kind::Failed(None)),
    };
    if status == 200 && body["success"] == Value::Bool(true) && body["data"].is_object() {
        return (
            IpWhoInfo::from_data(ip, body["data"].take()),
            Kind::Answered,
        );
    }
    // Only the API's own "no such address" reply counts. Any other 404 (a proxy
    // or routing fault) is a failure that is tried again.
    if status == 404 && body["success"] == Value::Bool(false) {
        return (failed("not_found"), Kind::Answered);
    }
    let code = match body["error"].as_str().filter(|code| code.len() <= 64) {
        Some(code) => code.to_owned(),
        None if status == 200 => "bad_response".to_owned(),
        None => format!("http_{status}"),
    };
    let kind = match status {
        401 | 403 | 429 if code == "burst_limit_exceeded" => {
            Kind::Refused(status, Duration::from_secs(1))
        }
        401 | 403 | 429 => Kind::Refused(status, RETRY_AFTER),
        _ => Kind::Failed(Some(status)),
    };
    (failed(&code), kind)
}
