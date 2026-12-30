//! One-off check of the real API. Delete after one run.

use std::{net::IpAddr, process::ExitCode, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    routing::get,
};
use ipwho_axum::{IpWho, IpWhoInfo};
use tower::ServiceExt;

async fn check(info: IpWhoInfo) -> StatusCode {
    match (info.error, info.country_code, info.currency, info.timezone) {
        (None, Some(country), Some(currency), Some(timezone)) if country.len() == 2 => {
            println!("LIVE OK country={country} currency={currency} timezone={timezone}");
            StatusCode::OK
        }
        (error, ..) => {
            println!("LIVE FAIL {}", error.as_deref().unwrap_or("missing_fields"));
            StatusCode::BAD_GATEWAY
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    if std::env::var("IPWHO_API_KEY")
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        println!("LIVE FAIL missing_key");
        return ExitCode::FAILURE;
    }
    let built = IpWho::builder()
        .client_ip(|_| Some(IpAddr::from([91, 0, 0, 1])))
        .timeout(Duration::from_secs(15))
        .on_error(|_| {})
        .build();
    let Ok(ipwho) = built else {
        println!("LIVE FAIL config_error");
        return ExitCode::FAILURE;
    };
    let app = Router::new().route("/", get(check)).layer(ipwho);
    match app.oneshot(Request::new(Body::empty())).await {
        Ok(response) if response.status() == StatusCode::OK => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
