# ipwho-axum

IP geolocation middleware for [axum](https://docs.rs/axum), using the [IPWho.org](https://www.ipwho.org) IP geolocation API. Add one layer and each request carries the visitor's country, currency, time zone and VPN and Tor flags. Block or allow countries with one more.

axum 0.8, on Tokio. Depends on axum, reqwest (with rustls), Tokio, serde_json and Tower's two trait crates. Tested with Rust 1.85 and stable 1.101, axum 0.8 and reqwest 0.13.

## Install

```bash
cargo add ipwho-axum
```

Until the first release, install from GitHub: `cargo add ipwho-axum --git https://github.com/lavrox/ipwho-integration-axum`.

## Set up

Get an API key from the [free plan](https://www.ipwho.org/free-plan) (2,000 lookups a day, no card), and keep it on your server:

```bash
export IPWHO_API_KEY=your-key
```

## Use

```rust,no_run
use std::net::SocketAddr;

use axum::{Json, Router, routing::get};
use ipwho_axum::{IpWho, IpWhoInfo, allow_countries, block_countries};
use serde_json::{Value, json};

async fn home(info: IpWhoInfo) -> Json<Value> {
    Json(json!({
        "country_code": info.country_code,
        "currency": info.currency,
        "timezone": info.timezone,
        "is_vpn": info.is_vpn,
    }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ipwho = IpWho::from_env()?; // fails here without IPWHO_API_KEY

    let shop = Router::new()
        .route("/shop", get(|| async { "Shop" }))
        .route_layer(block_countries(["AQ"])?);
    let members = Router::new()
        .route("/members", get(|| async { "Members" }))
        .route_layer(allow_countries(["AU", "NZ"])?);

    let app = Router::new()
        .route("/", get(home))
        .merge(shop)
        .merge(members)
        .layer(ipwho); // added last, so that it runs first

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await?;
    // ConnectInfo carries the visitor's address. Without it nothing is looked up.
    let service = app.into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service).await?;
    Ok(())
}
```

**Serve the app with `into_make_service_with_connect_info::<SocketAddr>()`.** With a plain `axum::serve(listener, app)` there is no connection address: unless a trusted proxy's header or your `client_ip` gives one, every lookup answers `no_public_ip`, country rules treat the visitor as unknown, and the layer says so once through `on_error` (`no_connect_info`).

In your own tests, add axum's `MockConnectInfo` layer after `.layer(ipwho)`. With a private address such as `127.0.0.1` nothing is sent (`error` is `no_public_ip`), so a made-up key will do:

```rust,no_run
use std::net::SocketAddr;

use axum::{Router, extract::connect_info::MockConnectInfo, routing::get};
use ipwho_axum::{ConfigError, IpWho};

fn test_app() -> Result<Router, ConfigError> {
    let ipwho = IpWho::builder().api_key("test-key").build()?;
    let address = SocketAddr::from(([127, 0, 0, 1], 1234));
    Ok(Router::new()
        .route("/", get(|| async { "Home" }))
        .layer(ipwho)
        // Added after the lookup, so that the address is there when it runs.
        .layer(MockConnectInfo(address)))
}
```

What you add to the router after `.layer(ipwho)`, such as a folder of static files, gets no lookup.

## What `IpWhoInfo` holds

Take it as a handler argument. For the address `91.0.0.1`:

| Field | Example | |
| --- | --- | --- |
| `ip` | `91.0.0.1` | The public address that was looked up. |
| `country_code` | `"DE"` | Two-letter country code. |
| `country` | `"Germany"` | |
| `is_eu` | `true` | Is the country in the EU. |
| `currency` | `"EUR"` | The currency of the country. |
| `timezone` | `"Europe/Berlin"` | IANA time zone name. |
| `is_vpn` | `false` | VPN flag. |
| `is_tor` | `false` | Tor flag. |
| `data` | `{"geoLocation": …, "timezone": …, "currency": …, "security": …}` | The API's reply as a `serde_json::Value`, with its own key names (for example `postal_Code`). |
| `error` | `None` | Why there is no answer, if there is none. |

Every field is an `Option`. The API often has no region or city. Location from an IP address is an estimate, and a visitor using a VPN can appear to be in another country. The VPN and Tor flags are basic signals, not a fraud check.

## Block or allow countries

```rust,ignore
block_countries(["AQ"])?                                              // 403 for these
block_countries(["AQ"])?.status(StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS) // your own status
allow_countries(["AU"])?.block_unknown()                              // only these
block_countries(["AQ"])?.on_block(|_| Redirect::temporary("/not-available")) // your own response
```

For the whole app, add the rule before the lookup: `.layer(block_countries(["AQ"])?).layer(ipwho)`. A rule that runs without the lookup answers 500 and says why on standard error. A list that can't be right is an error from `block_countries` or `allow_countries`. A refusal is marked `Cache-Control: private, no-store`. If a CDN or page cache answers without running your app, your rules don't run, so don't let it cache the pages you guard.

**What a rule covers.** It follows axum's own rules for layers:

- `route_layer` covers the routes already added to that router, not its fallback, so an unknown path stays a 404.
- `layer` covers the routes and the fallback added before it. Use it for the whole app, and on any router whose fallback serves something you guard.
- On a router you `merge` into another, use `route_layer`. `layer` there also covers that router's default 404, which `merge` makes the whole app's (unless the app has a fallback of its own), so every unknown path meets the rule.
- Routes added after either call are not covered.
- With `nest`, put the rule on the inner router. A path the inner router doesn't match goes to the outer fallback, unless the inner router has its own.
- Anything that answers before the rule runs, such as an authentication layer added outside it, is not covered.
- A rule checks the request before your handler runs. A refused WebSocket or streaming request gets the ordinary refusal and is never upgraded or started; a connection that is already open is not checked again.

## When there is no answer

**By default, a visitor whose country is unknown is let through**, by both `block_countries` and `allow_countries`. This includes the case where your daily lookups have run out. Add `.block_unknown()` to refuse unknown visitors instead. That also refuses visitors on your own machine or private network, and every new visitor while lookups can't be made.

A country that is already known stays known: if a later lookup for that address fails or is refused, the last answer is used.

A failed lookup never fails the request (a panic in your own `client_ip` or `skip` is an ordinary panic in your app). `info.error` says what happened:

| `error` | Meaning |
| --- | --- |
| `no_public_ip` | The address is private, local or missing. Nothing was sent. |
| `not_found` | The API does not recognise the address. |
| `skipped` | Your `skip` function returned true. |
| `timeout`, `network_error`, `bad_response`, `http_500`, `runtime_unavailable` and similar | The lookup failed. It is tried again after a minute. |
| `invalid_api_key`, `missing_entitlement`, `rate_limit_exceeded`, `burst_limit_exceeded` and other [API refusals](https://www.ipwho.org/docs/gettingstarted/errors) (401, 403, 429) | The API refused. The layer stops calling for a minute (a second for the burst limit), then tries again. |

Failures are printed to standard error. Set `on_error` to send them to your logger; it runs on a blocking thread, apart from the request. Your key is never in them.

## Behind a proxy

axum has no trusted-proxy setting, so by default the connection's address is used and forwarded headers are ignored. Behind a proxy or load balancer, set `trusted_proxies` to the number of proxies you control:

```rust,ignore
let ipwho = IpWho::builder().trusted_proxies(1).build()?;
```

The visitor's address is counted that far from the right of `X-Forwarded-For`. Too low, and every visitor looks like your proxy: they all get no country, or the proxy's country, with no error for the latter. Too high, and a visitor can choose their own address and get past your rules. With no proxy, leave it at 0.

On a host that puts the address in its own header, set `client_ip`:

```rust,ignore
// Only if Cloudflare is in front and the app can't be reached another way.
let ipwho = IpWho::builder()
    .client_ip(|parts: &Parts| -> Option<IpAddr> {
        parts.headers.get("cf-connecting-ip")?.to_str().ok()?.parse().ok()
    })
    .build()?;
```

The guide to [a visitor's real IP address](https://www.ipwho.org/guides/get-visitor-ip-address) covers common hosts.

## Lookups and caching

Each new visitor address uses one lookup (IPv6 addresses in the same /64 share one). The answer is kept in memory for 24 hours, and requests that arrive together share one lookup. A restart empties the cache, and each process keeps its own; clones of one `IpWho` share it. At most 100 lookups run at once; a request that would start another does not wait, and gets the last known answer or none (`error` is `timeout`). Bots have IP addresses too, so count their traffic when you choose a plan.

Certificates are checked against your system's CA certificates. A slim container image may need the `ca-certificates` package: with none, `build()` returns an error that says so.

Lookups follow the `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` environment variables. The request crosses such a proxy inside TLS, so an ordinary proxy sees the host name, not your key or the visitor's address. A plain `http` `base_url` (allowed for this machine only) never uses a proxy.

## Options

Set on `IpWho::builder()`.

| Method | Default | |
| --- | --- | --- |
| `api_key` | `IPWHO_API_KEY` | Sent in the `X-API-Key` header, never in the URL. |
| `trusted_proxies` | `0` | Proxies you control in front of the app. |
| `timeout` | 1.5 s | Longest a request waits for a lookup. |
| `cache_ttl` | 24 hours | How long an answer is kept. |
| `max_entries` | `10000` | Most addresses kept in memory. |
| `client_ip` | `ConnectInfo` | `Fn(&Parts) -> Option<IpAddr>`. Used in place of `trusted_proxies`. |
| `skip` | none | `Fn(&Parts) -> bool`. True makes no lookup. Country rules then treat the country as unknown. |
| `on_error` | standard error | `Fn(&LookupError)`, with `code` and `status`. |
| `base_url` | `https://api.ipwho.org` | For tests or a gateway of your own. It receives your key. |

## Privacy

The layer sends visitors' IP addresses to IPWho.org. IP addresses can be personal data, so say so in your privacy notice.

## Links

- [IPWho.org](https://www.ipwho.org)
- [Free API key](https://www.ipwho.org/free-plan)
- [API documentation](https://www.ipwho.org/docs)
- [Source](https://github.com/lavrox/ipwho-integration-axum)

Built and run by [Lavrox](https://lavrox.com). MIT licence.
