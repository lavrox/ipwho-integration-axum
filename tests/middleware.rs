//! A real axum app, served over TCP, against a stand-in for the API.
//! No key, no calls to api.ipwho.org.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    extract::connect_info::MockConnectInfo,
    http::{HeaderMap, Request, StatusCode, Uri, request::Parts},
    response::{IntoResponse, Redirect},
    routing::get,
};
use ipwho_axum::{Builder, IpWho, IpWhoInfo, LookupError, allow_countries, block_countries};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;

// A reply captured from GET /ip/91.0.0.1?get=geoLocation,timezone,currency,security
const GERMANY: &str = include_str!("fixtures/reply-91.0.0.1.json");

// ---- the stand-in API ----

struct Answer {
    status: u16,
    body: String,
    delay: Duration,
    location: Option<String>,
}

impl Answer {
    fn after(mut self, milliseconds: u64) -> Self {
        self.delay = Duration::from_millis(milliseconds);
        self
    }
}

fn raw(status: u16, body: impl Into<String>) -> Answer {
    Answer {
        status,
        body: body.into(),
        delay: Duration::ZERO,
        location: None,
    }
}

fn answer(status: u16, body: Value) -> Answer {
    raw(status, body.to_string())
}

fn germany() -> Answer {
    raw(200, GERMANY)
}

struct Call {
    uri: String,
    headers: HeaderMap,
}

struct Api {
    url: String,
    calls: Arc<Mutex<Vec<Call>>>,
}

impl Api {
    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

/// `respond` gets the number of the call (from 1) and the path with its query.
async fn api(respond: impl Fn(usize, &str) -> Answer + Send + Sync + 'static) -> Api {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let respond = Arc::new(respond);
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let seen = seen.clone();
        let respond = respond.clone();
        async move {
            let uri = uri.to_string();
            let number = {
                let mut calls = seen.lock().unwrap();
                calls.push(Call {
                    uri: uri.clone(),
                    headers,
                });
                calls.len()
            };
            let answer = respond(number, &uri);
            tokio::time::sleep(answer.delay).await;
            let status = StatusCode::from_u16(answer.status).unwrap();
            let mut response = (status, answer.body).into_response();
            if let Some(location) = answer.location {
                response
                    .headers_mut()
                    .insert("location", location.parse().unwrap());
            }
            response
        }
    });
    Api {
        url: serve(app).await,
        calls,
    }
}

// ---- the app under test ----

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let service = app.into_make_service_with_connect_info::<SocketAddr>();
        axum::serve(listener, service).await.unwrap();
    });
    format!("http://{address}")
}

fn builder(api: &Api) -> Builder {
    IpWho::builder()
        .api_key("test-key")
        .base_url(api.url.clone())
        .trusted_proxies(1)
        .on_error(|_| {})
}

async fn show(info: IpWhoInfo) -> String {
    json!({
        "ip": info.ip,
        "country_code": info.country_code,
        "country": info.country,
        "is_eu": info.is_eu,
        "currency": info.currency,
        "timezone": info.timezone,
        "is_vpn": info.is_vpn,
        "is_tor": info.is_tor,
        "data": info.data.as_deref(),
        "error": info.error,
    })
    .to_string()
}

async fn page() -> &'static str {
    "page"
}

async fn site(ipwho: IpWho) -> String {
    let app = Router::new()
        .route("/", get(show))
        .route("/health", get(show))
        .layer(ipwho);
    serve(app).await
}

async fn call(base: &str, path: &str, forwarded: &[&str]) -> (u16, String, HeaderMap) {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut request = client.get(format!("{base}{path}"));
    for line in forwarded {
        request = request.header("x-forwarded-for", *line);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    (status, response.text().await.unwrap(), headers)
}

async fn get_at(base: &str, path: &str, forwarded: &[&str]) -> Value {
    let (status, body, _) = call(base, path, forwarded).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn visitor(base: &str, ip: &str) -> Value {
    get_at(base, "/", &[ip]).await
}

fn errors() -> (
    impl Fn(&LookupError) + Send + Sync + 'static,
    mpsc::UnboundedReceiver<LookupError>,
) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let hook = move |error: &LookupError| {
        let _ = sender.send(error.clone());
    };
    (hook, receiver)
}

async fn next(errors: &mut mpsc::UnboundedReceiver<LookupError>) -> LookupError {
    tokio::time::timeout(Duration::from_secs(2), errors.recv())
        .await
        .expect("no error was reported")
        .unwrap()
}

async fn quiet(errors: &mut mpsc::UnboundedReceiver<LookupError>) -> bool {
    tokio::time::timeout(Duration::from_millis(200), errors.recv())
        .await
        .is_err()
}

async fn sleep(milliseconds: u64) {
    tokio::time::sleep(Duration::from_millis(milliseconds)).await;
}

// ---- lookups ----

#[tokio::test]
async fn sets_country_currency_time_zone_and_flags() {
    let api = api(|_, _| germany()).await;
    let base = site(builder(&api).build().unwrap()).await;
    let info = visitor(&base, "91.0.0.1").await;
    assert_eq!(info["ip"], "91.0.0.1");
    assert_eq!(info["country_code"], "DE");
    assert_eq!(info["country"], "Germany");
    assert_eq!(info["is_eu"], true);
    assert_eq!(info["currency"], "EUR");
    assert_eq!(info["timezone"], "Europe/Berlin");
    assert_eq!(info["is_vpn"], false);
    assert_eq!(info["is_tor"], false);
    assert_eq!(info["error"], Value::Null);
    // the API's own key names
    assert_eq!(info["data"]["geoLocation"]["postal_Code"], "40211");
    assert!(info["data"]["timezone"].get("current_time").is_none());
}

#[tokio::test]
async fn no_known_country_gives_nothing_not_in_the_eu() {
    let api = api(|_, _| {
        answer(
            200,
            json!({"success": true, "data": {"currency": null,
                "geoLocation": {"countryCode": null, "country": null, "is_in_eu": true}}}),
        )
    })
    .await;
    let base = site(builder(&api).build().unwrap()).await;
    let info = visitor(&base, "2606:4700:4700::1111").await;
    for field in [
        "country_code",
        "is_eu",
        "currency",
        "timezone",
        "is_vpn",
        "error",
    ] {
        assert_eq!(info[field], Value::Null, "{field}");
    }
}

#[tokio::test]
async fn sends_the_key_in_a_header_only() {
    let api = api(|_, _| germany()).await;
    let base = site(builder(&api).build().unwrap()).await;
    visitor(&base, "91.0.0.1").await;
    let calls = api.calls.lock().unwrap();
    assert_eq!(
        calls[0].uri,
        "/ip/91.0.0.1?get=geoLocation,timezone,currency,security"
    );
    assert_eq!(calls[0].headers["x-api-key"], "test-key");
    assert_eq!(calls[0].headers["user-agent"], "ipwho-axum/0.1.0");
}

#[tokio::test]
async fn one_lookup_for_repeat_and_simultaneous_requests() {
    let api = api(|_, _| germany().after(100)).await;
    let base = site(builder(&api).build().unwrap()).await;
    let requests: Vec<_> = (0..20)
        .map(|_| {
            let base = base.clone();
            tokio::spawn(async move { visitor(&base, "91.0.0.1").await })
        })
        .collect();
    for request in requests {
        assert_eq!(request.await.unwrap()["country_code"], "DE");
    }
    visitor(&base, "91.0.0.1").await;
    assert_eq!(api.count(), 1);
}

#[tokio::test]
async fn looks_again_when_the_cache_time_is_over() {
    let api = api(|_, _| germany()).await;
    let ipwho = builder(&api).cache_ttl(Duration::from_millis(1)).build();
    let base = site(ipwho.unwrap()).await;
    visitor(&base, "91.0.0.1").await;
    sleep(10).await;
    visitor(&base, "91.0.0.1").await;
    assert_eq!(api.count(), 2);
}

#[tokio::test]
async fn keeps_at_most_max_entries_addresses() {
    let api = api(|_, _| germany()).await;
    let base = site(builder(&api).max_entries(1).build().unwrap()).await;
    for ip in ["91.0.0.1", "91.0.0.2", "91.0.0.1"] {
        visitor(&base, ip).await;
    }
    assert_eq!(api.count(), 3);
}

#[tokio::test]
async fn private_and_reserved_addresses_are_not_sent() {
    let api = api(|_, _| germany()).await;
    let base = site(builder(&api).build().unwrap()).await;
    for ip in [
        "10.0.0.1",
        "192.168.1.5",
        "203.0.113.9",
        "::1",
        "fd00::1",
        "2001:db8::1",
        "::ffff:127.0.0.1",
        "garbage",
    ] {
        assert_eq!(visitor(&base, ip).await["error"], "no_public_ip", "{ip}");
    }
    // Nothing forwarded: the peer is this machine.
    assert_eq!(get_at(&base, "/", &[]).await["error"], "no_public_ip");
    assert_eq!(api.count(), 0);
}

#[tokio::test]
async fn mapped_addresses_and_ports_are_cleaned() {
    let api = api(|_, _| germany()).await;
    let base = site(builder(&api).build().unwrap()).await;
    assert_eq!(visitor(&base, "91.0.0.1:5555").await["ip"], "91.0.0.1");
    assert_eq!(visitor(&base, "::ffff:5b00:2").await["ip"], "91.0.0.2");
    assert_eq!(
        visitor(&base, "[2a02:8100::1]:443").await["ip"],
        "2a02:8100::1"
    );
}

#[tokio::test]
async fn a_visitor_cannot_pick_their_address_past_the_trusted_proxy() {
    let api = api(|_, _| germany()).await;
    let one = site(builder(&api).build().unwrap()).await;
    let two = site(builder(&api).trusted_proxies(2).build().unwrap()).await;
    assert_eq!(visitor(&one, "8.8.4.4, 91.0.0.1").await["ip"], "91.0.0.1");
    // Every header line counts, from the right.
    let lines = ["8.8.4.4", "91.0.0.1"];
    assert_eq!(get_at(&one, "/", &lines).await["ip"], "91.0.0.1");
    assert_eq!(get_at(&two, "/", &lines).await["ip"], "8.8.4.4");
}

#[tokio::test]
async fn a_merged_router_with_layer_brings_its_rule_to_the_default_404() {
    let api = api(|_, _| germany()).await;
    let shop = || Router::new().route("/shop", get(page));
    let rule = || block_countries(["DE"]).unwrap();
    let cases = [
        (shop().layer(rule()), 403),
        (shop().route_layer(rule()), 404),
    ];
    for (guarded, unknown) in cases {
        let app = Router::new()
            .route("/", get(page))
            .merge(guarded)
            .layer(builder(&api).build().unwrap());
        let base = serve(app).await;
        assert_eq!(call(&base, "/shop", &["91.0.0.1"]).await.0, 403);
        assert_eq!(call(&base, "/nothing", &["91.0.0.1"]).await.0, unknown);
    }
}

async fn mocked(ipwho: IpWho, peer: [u8; 4], forwarded: &str) -> Value {
    // MockConnectInfo is how an app's own tests give a request an address.
    let app = Router::new()
        .route("/", get(show))
        .layer(ipwho)
        .layer(MockConnectInfo(SocketAddr::from((peer, 1234))));
    let request = Request::get("/")
        .header("x-forwarded-for", forwarded)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn forwarded_headers_are_ignored_by_default() {
    let api = api(|_, _| germany()).await;
    let ipwho = builder(&api).trusted_proxies(0).build().unwrap();
    let info = mocked(ipwho, [91, 0, 0, 2], "8.8.4.4").await;
    assert_eq!(info["ip"], "91.0.0.2");
}

#[tokio::test]
async fn without_connect_info_it_says_so_once() {
    let api = api(|_, _| germany()).await;
    let (hook, mut reported) = errors();
    let ipwho = builder(&api).trusted_proxies(0).on_error(hook).build();
    let app = Router::new().route("/", get(show)).layer(ipwho.unwrap());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // No into_make_service_with_connect_info.
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    for _ in 0..2 {
        assert_eq!(get_at(&base, "/", &[]).await["error"], "no_public_ip");
    }
    let error = next(&mut reported).await;
    assert_eq!(error.code, "no_connect_info");
    assert!(
        error
            .to_string()
            .contains("into_make_service_with_connect_info")
    );
    assert!(quiet(&mut reported).await);
}

#[tokio::test]
async fn warns_once_when_a_forwarded_request_has_no_public_address() {
    let api = api(|_, _| germany()).await;
    let (hook, mut reported) = errors();
    let base = site(builder(&api).on_error(hook).build().unwrap()).await;
    get_at(&base, "/", &[]).await;
    // local development: nothing forwarded, nothing to say
    assert!(quiet(&mut reported).await);

    visitor(&base, "10.0.0.1").await;
    visitor(&base, "10.0.0.2").await;
    let error = next(&mut reported).await;
    assert_eq!(error.code, "no_public_ip");
    assert!(error.to_string().contains("trusted_proxies"));
    assert!(quiet(&mut reported).await);
}

#[tokio::test]
async fn client_ip_and_skip_hooks() {
    let api = api(|_, _| germany()).await;
    let ipwho = builder(&api)
        .client_ip(|parts: &Parts| -> Option<IpAddr> {
            parts
                .headers
                .get("cf-connecting-ip")?
                .to_str()
                .ok()?
                .parse()
                .ok()
        })
        .skip(|parts| parts.uri.path() == "/health")
        .build()
        .unwrap();
    let app = Router::new()
        .route("/", get(show))
        .route("/health", get(show))
        .layer(ipwho);
    let base = serve(app).await;

    let client = reqwest::Client::new();
    let response = client
        .get(format!("{base}/"))
        .header("cf-connecting-ip", "91.0.0.9")
        .send()
        .await
        .unwrap();
    let info: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(info["ip"], "91.0.0.9");
    assert_eq!(
        get_at(&base, "/health", &["91.0.0.1"]).await["error"],
        "skipped"
    );
    assert_eq!(api.count(), 1);
}

// ---- failures ----

/// The expected `error`, and the reply that gives it.
type Case = (&'static str, fn() -> Answer);

#[tokio::test]
async fn failures_never_fail_the_request_and_say_why() {
    let cases: [Case; 11] = [
        ("not_found", || {
            answer(
                404,
                json!({"success": false, "message": "Reserved range/Invalid IP address"}),
            )
        }),
        ("http_404", || raw(404, "<html>not found</html>")),
        ("invalid_api_key", || {
            answer(401, json!({"error": "invalid_api_key"}))
        }),
        ("missing_entitlement", || {
            answer(403, json!({"error": "missing_entitlement"}))
        }),
        ("rate_limit_exceeded", || {
            answer(429, json!({"error": "rate_limit_exceeded"}))
        }),
        ("runtime_unavailable", || {
            answer(503, json!({"error": "runtime_unavailable"}))
        }),
        ("http_500", || {
            answer(500, json!({"success": false, "message": "lookup error"}))
        }),
        ("http_302", || raw(302, "")),
        ("bad_response", || raw(200, "<html>")),
        ("bad_response", || answer(200, json!({"success": true}))),
        // far more than any real reply
        ("network_error", || raw(200, "a".repeat(2_000_000))),
    ];
    for (code, respond) in cases {
        let api = api(move |_, _| respond()).await;
        let base = site(builder(&api).build().unwrap()).await;
        let info = visitor(&base, "91.0.0.1").await;
        assert_eq!(info["error"], code);
        assert_eq!(info["country_code"], Value::Null, "{code}");
        assert_eq!(info["data"], Value::Null, "{code}");
        assert_eq!(info["ip"], "91.0.0.1");
    }
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let elsewhere = api(|_, _| germany()).await;
    let target = elsewhere.url.clone();
    let api = api(move |_, _| Answer {
        location: Some(target.clone()),
        ..raw(302, "")
    })
    .await;
    let base = site(builder(&api).build().unwrap()).await;
    assert_eq!(visitor(&base, "91.0.0.1").await["error"], "http_302");
    assert_eq!(elsewhere.count(), 0);
}

#[tokio::test]
async fn a_closed_port_is_a_network_error() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", free.local_addr().unwrap());
    drop(free);
    let ipwho = IpWho::builder()
        .api_key("test-key")
        .base_url(url)
        .trusted_proxies(1)
        .on_error(|_| {})
        .build();
    let base = site(ipwho.unwrap()).await;
    assert_eq!(visitor(&base, "91.0.0.1").await["error"], "network_error");
}

#[tokio::test]
async fn a_host_name_is_resolved() {
    let api = api(|_, _| germany()).await;
    let url = api.url.replace("127.0.0.1", "localhost");
    let base = site(builder(&api).base_url(url).build().unwrap()).await;
    assert_eq!(visitor(&base, "91.0.0.1").await["country_code"], "DE");
}

#[tokio::test]
async fn a_slow_api_is_given_up_on() {
    let api = api(|_, _| germany().after(5_000)).await;
    let (hook, mut reported) = errors();
    let ipwho = builder(&api)
        .timeout(Duration::from_millis(100))
        .on_error(hook)
        .build();
    let base = site(ipwho.unwrap()).await;
    let started = Instant::now();
    assert_eq!(visitor(&base, "91.0.0.1").await["error"], "timeout");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(next(&mut reported).await.code, "timeout");
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_100_lookups_run_at_once() {
    let api = api(|_, _| germany().after(2_000)).await;
    let ipwho = builder(&api).timeout(Duration::from_secs(10)).build();
    let base = site(ipwho.unwrap()).await;
    let requests: Vec<_> = (1..=100)
        .map(|n| {
            let base = base.clone();
            tokio::spawn(async move { visitor(&base, &format!("91.0.1.{n}")).await })
        })
        .collect();
    for _ in 0..300 {
        if api.count() == 100 {
            break;
        }
        sleep(10).await;
    }
    assert_eq!(api.count(), 100);
    assert_eq!(visitor(&base, "91.0.2.1").await["error"], "timeout");
    assert_eq!(api.count(), 100);
    for request in requests {
        assert_eq!(request.await.unwrap()["country_code"], "DE");
    }
}

#[tokio::test]
async fn after_a_refusal_it_stops_calling_for_a_while() {
    for status in [401, 403, 429] {
        let api = api(move |_, _| answer(status, json!({"error": "rate_limit_exceeded"}))).await;
        let base = site(builder(&api).build().unwrap()).await;
        visitor(&base, "91.0.0.1").await;
        let info = visitor(&base, "91.0.0.2").await;
        assert_eq!(info["error"], "rate_limit_exceeded");
        assert_eq!(api.count(), 1, "{status}");
    }
}

#[tokio::test]
async fn after_a_burst_limit_it_calls_again_about_a_second_later() {
    let api = api(|n, _| match n {
        1 => answer(429, json!({"error": "burst_limit_exceeded"})),
        _ => germany(),
    })
    .await;
    let base = site(builder(&api).build().unwrap()).await;
    visitor(&base, "91.0.0.1").await;
    sleep(1_100).await;
    assert_eq!(visitor(&base, "91.0.0.1").await["country_code"], "DE");
}

#[tokio::test]
async fn a_late_burst_refusal_does_not_cut_a_longer_pause_short() {
    let api = api(|_, uri| {
        if uri.contains("91.0.0.2") {
            answer(429, json!({"error": "burst_limit_exceeded"})).after(300)
        } else {
            answer(429, json!({"error": "rate_limit_exceeded"})).after(100)
        }
    })
    .await;
    let base = site(builder(&api).build().unwrap()).await;
    tokio::join!(visitor(&base, "91.0.0.1"), visitor(&base, "91.0.0.2"));
    sleep(1_100).await;
    let info = visitor(&base, "91.0.0.3").await;
    assert_eq!(info["error"], "rate_limit_exceeded");
    assert_eq!(api.count(), 2);
}

#[tokio::test]
async fn a_known_country_is_kept_when_a_later_lookup_fails() {
    for status in [500, 429] {
        let api = api(move |n, _| match n {
            1 => germany(),
            _ => answer(status, json!({"error": "rate_limit_exceeded"})),
        })
        .await;
        let ipwho = builder(&api).cache_ttl(Duration::from_millis(1)).build();
        let base = site(ipwho.unwrap()).await;
        for attempt in 1..=3 {
            let info = visitor(&base, "91.0.0.1").await;
            assert_eq!(info["country_code"], "DE", "{status}, request {attempt}");
            assert_eq!(info["error"], Value::Null);
            sleep(10).await;
        }
        assert_eq!(api.count(), 2);
    }
}

#[tokio::test]
async fn ipv6_addresses_in_one_64_share_a_lookup() {
    let api = api(|_, _| germany()).await;
    let base = site(builder(&api).build().unwrap()).await;
    assert_eq!(
        visitor(&base, "2a02:8100:1:2::1").await["ip"],
        "2a02:8100:1:2::1"
    );
    let second = visitor(&base, "2a02:8100:0001:0002:ffff:ffff:ffff:ffff").await;
    assert_eq!(second["ip"], "2a02:8100:1:2:ffff:ffff:ffff:ffff");
    assert_eq!(second["country_code"], "DE");
    assert_eq!(api.count(), 1);
    visitor(&base, "2a02:8100:1:3::1").await;
    visitor(&base, "2a02:8100::1").await;
    assert_eq!(api.count(), 3);
}

// ---- the user's hooks, and the key ----

#[tokio::test]
async fn a_panicking_on_error_does_not_fail_the_request() {
    let api = api(|_, _| answer(500, json!({}))).await;
    let ipwho = builder(&api).on_error(|_| panic!("logger down")).build();
    let base = site(ipwho.unwrap()).await;
    for ip in ["91.0.0.1", "91.0.0.2"] {
        assert_eq!(visitor(&base, ip).await["error"], "http_500");
    }
}

#[tokio::test]
async fn a_slow_on_error_does_not_slow_the_request() {
    let api = api(|_, _| answer(500, json!({}))).await;
    let ipwho = builder(&api)
        .on_error(|_| std::thread::sleep(Duration::from_secs(2)))
        .build();
    let base = site(ipwho.unwrap()).await;
    let started = Instant::now();
    assert_eq!(visitor(&base, "91.0.0.1").await["error"], "http_500");
    assert!(started.elapsed() < Duration::from_millis(1_500));
}

#[tokio::test]
async fn errors_and_debug_output_never_show_the_key() {
    let api = api(|_, _| answer(401, json!({"error": "invalid_api_key"}))).await;
    let (hook, mut reported) = errors();
    let ipwho = builder(&api)
        .api_key("secret-key-123")
        .on_error(hook)
        .build()
        .unwrap();
    assert!(!format!("{ipwho:?}").contains("secret"));
    let base = site(ipwho).await;
    visitor(&base, "91.0.0.1").await;
    let error = next(&mut reported).await;
    assert_eq!(error.status, Some(401));
    assert!(!format!("{error} {error:?}").contains("secret"));

    let bad = IpWho::builder().api_key("secret key 123").build();
    assert!(!format!("{:?}", bad.unwrap_err()).contains("secret"));
}

#[test]
fn settings_that_cannot_be_right_fail_at_start() {
    let good = || IpWho::builder().api_key("k");
    assert!(good().build().is_ok());
    for key in ["", "  "] {
        let error = IpWho::builder().api_key(key).build().unwrap_err();
        assert!(error.to_string().contains("IPWHO_API_KEY"));
        assert!(error.to_string().contains("free-plan"));
    }
    for bad in [
        good().timeout(Duration::ZERO),
        good().cache_ttl(Duration::MAX),
        good().max_entries(0),
        good().base_url("http://example.com"),
        good().base_url("ftp://127.0.0.1"),
        good().base_url("nonsense"),
    ] {
        assert!(bad.build().is_err());
    }
}

// ---- country rules ----

async fn guarded(api: &Api, rule: ipwho_axum::CountryRule) -> (u16, String, HeaderMap) {
    let app = Router::new()
        .route("/", get(page))
        .layer(rule)
        .layer(builder(api).build().unwrap());
    let base = serve(app).await;
    call(&base, "/", &["91.0.0.1"]).await
}

#[tokio::test]
async fn block_countries_refuses_a_listed_country() {
    let api = api(|_, _| germany()).await;
    let (status, body, headers) = guarded(&api, block_countries([" de "]).unwrap()).await;
    assert_eq!(status, 403);
    assert_eq!(body, "Sorry, this is not available in your country.");
    assert_eq!(headers["cache-control"], "private, no-store");

    let rule = block_countries(["DE"]).unwrap();
    let rule = rule.status(StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS);
    assert_eq!(guarded(&api, rule).await.0, 451);

    let (status, body, _) = guarded(&api, block_countries("FR,".split(',')).unwrap()).await;
    assert_eq!((status, body.as_str()), (200, "page"));
}

#[tokio::test]
async fn allow_countries_lets_through_only_the_listed_countries() {
    let api = api(|_, _| germany()).await;
    assert_eq!(
        guarded(&api, allow_countries(["DE", "FR"]).unwrap())
            .await
            .0,
        200
    );
    assert_eq!(guarded(&api, allow_countries(["AU"]).unwrap()).await.0, 403);
}

#[tokio::test]
async fn an_unknown_country_is_let_through_unless_blocked() {
    let api = api(|_, _| answer(500, json!({}))).await;
    let allow = || allow_countries(["AU"]).unwrap();
    let block = || block_countries(["DE"]).unwrap();
    assert_eq!(guarded(&api, allow()).await.0, 200);
    assert_eq!(guarded(&api, block()).await.0, 200);
    assert_eq!(guarded(&api, allow().block_unknown()).await.0, 403);
    assert_eq!(guarded(&api, block().block_unknown()).await.0, 403);
}

#[tokio::test]
async fn on_block_gives_your_own_response() {
    let api = api(|_, _| germany()).await;
    let rule = block_countries(["DE"]).unwrap();
    let rule = rule.on_block(|_| Redirect::temporary("/not-available"));
    let (status, _, headers) = guarded(&api, rule).await;
    assert_eq!(status, 307);
    assert_eq!(headers["location"], "/not-available");
    assert_eq!(headers["cache-control"], "private, no-store");
}

#[tokio::test]
async fn a_rule_without_the_lookup_layer_is_a_500_not_a_pass() {
    let app = Router::new()
        .route("/", get(page))
        .layer(block_countries(["DE"]).unwrap());
    let base = serve(app).await;
    let (status, body, _) = call(&base, "/", &["91.0.0.1"]).await;
    assert_eq!(status, 500);
    assert!(body.contains("without the IpWho layer"));
}

#[tokio::test]
async fn a_handler_without_the_lookup_layer_is_a_500() {
    let base = serve(Router::new().route("/", get(show))).await;
    let (status, body, _) = call(&base, "/", &[]).await;
    assert_eq!(status, 500);
    assert!(body.contains("add the IpWho layer"));
}

#[tokio::test]
async fn a_rule_on_a_nested_router_holds_for_every_spelling_and_its_fallback() {
    let api = api(|_, _| germany()).await;
    let shop = Router::new()
        .route("/", get(|| async { "shop open" }))
        .route("/{item}", get(|| async { "shop open" }))
        .fallback(|| async { "shop open" })
        .layer(block_countries(["DE"]).unwrap());
    let app = Router::new()
        .route("/", get(page))
        .nest("/shop", shop)
        .fallback(|| async { "elsewhere" })
        .layer(builder(&api).build().unwrap());
    let base = serve(app).await;

    for path in ["/shop", "/shop/item", "/shop/a/b/c"] {
        assert_eq!(call(&base, path, &["91.0.0.1"]).await.0, 403, "{path}");
    }
    for path in [
        "/shop/",
        "//shop",
        "/shop//item",
        "/%73hop",
        "/s%68op/",
        "/SHOP",
    ] {
        let (status, body, _) = call(&base, path, &["91.0.0.1"]).await;
        assert!(body != "shop open", "{path}: {status}");
    }
    assert_eq!(call(&base, "/", &["91.0.0.1"]).await.1, "page");
}

#[tokio::test]
async fn layer_covers_the_fallback_and_route_layer_does_not() {
    let api = api(|_, _| germany()).await;
    let rule = block_countries(["DE"]).unwrap();

    let everything = Router::new()
        .route("/", get(page))
        .fallback(page)
        .layer(rule.clone())
        .layer(builder(&api).build().unwrap());
    let base = serve(everything).await;
    for path in ["/", "/anything", "//"] {
        assert_eq!(call(&base, path, &["91.0.0.1"]).await.0, 403, "{path}");
    }

    let routes_only = Router::new()
        .route("/members", get(page))
        .route_layer(rule)
        .layer(builder(&api).build().unwrap());
    let base = serve(routes_only).await;
    assert_eq!(call(&base, "/members", &["91.0.0.1"]).await.0, 403);
    assert_eq!(call(&base, "/nowhere", &["91.0.0.1"]).await.0, 404);
}

#[tokio::test]
async fn a_panicking_on_block_does_not_let_the_request_through() {
    let api = api(|_, _| germany()).await;
    let rule = block_countries(["DE"])
        .unwrap()
        .on_block(|_| -> StatusCode { panic!("view missing") });
    let app = Router::new()
        .route("/", get(page))
        .layer(rule)
        .layer(builder(&api).build().unwrap())
        .layer(MockConnectInfo(SocketAddr::from(([10, 0, 0, 1], 1))));
    let request = Request::get("/")
        .header("x-forwarded-for", "91.0.0.1")
        .body(Body::empty())
        .unwrap();
    assert!(tokio::spawn(app.oneshot(request)).await.is_err());
}

#[test]
fn rule_mistakes_fail_at_start() {
    for bad in [["Germany"], ["D1"], ["UK"], ["eu"]] {
        assert!(block_countries(bad).is_err(), "{bad:?}");
        assert!(allow_countries(bad).is_err(), "{bad:?}");
    }
    let uk = block_countries(["uk"]).unwrap_err().to_string();
    assert!(uk.contains("GB"), "{uk}");
    for empty in [Vec::<&str>::new(), vec![""]] {
        let error = allow_countries(empty).unwrap_err().to_string();
        assert!(error.contains("empty"), "{error}");
    }
    assert!(block_countries(Vec::<String>::new()).is_ok());
}
