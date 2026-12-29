//! Run from the repository root:
//!
//! ```text
//! IPWHO_API_KEY=your-key TRUSTED_PROXIES=1 cargo run --example server
//! curl -H 'X-Forwarded-For: 91.0.0.1' http://127.0.0.1:3000/
//! ```
//!
//! TRUSTED_PROXIES=1 lets the header above stand in for a visitor's address
//! while you test. In production, set it to the number of proxies you really have.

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
        "is_tor": info.is_tor,
        "error": info.error,
    }))
}

async fn shop(info: IpWhoInfo) -> String {
    let currency = info.currency.unwrap_or_else(|| "USD".into());
    format!("Shop open. Prices in {currency}.\n")
}

async fn members() -> &'static str {
    "Kia ora, and g'day.\n"
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proxies = std::env::var("TRUSTED_PROXIES").map_or(Ok(0), |value| value.parse::<usize>())?;
    let port = std::env::var("PORT").map_or(Ok(3000), |value| value.parse::<u16>())?;
    let ipwho = IpWho::builder().trusted_proxies(proxies).build()?;

    // Refused for the listed countries.
    let shop = Router::new()
        .route("/shop", get(shop))
        .route_layer(block_countries(["AQ"])?);

    // Only for Australia and New Zealand, and refused when the country is unknown.
    let members = Router::new()
        .route("/anz", get(members))
        .route_layer(allow_countries(["AU", "NZ"])?.block_unknown());

    let app = Router::new()
        .route("/", get(home))
        .merge(shop)
        .merge(members)
        .layer(ipwho); // added last, so that it runs first

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("http://{}", listener.local_addr()?);
    let service = app.into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, service).await?;
    Ok(())
}
