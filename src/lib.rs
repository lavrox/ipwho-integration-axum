//! IP geolocation middleware for [axum](https://docs.rs/axum), using the
//! [IPWho.org](https://www.ipwho.org) IP geolocation API.
//!
//! ```no_run
//! use std::net::SocketAddr;
//!
//! use axum::{Router, routing::get};
//! use ipwho_axum::{IpWho, IpWhoInfo};
//!
//! async fn home(info: IpWhoInfo) -> String {
//!     info.country_code.unwrap_or_else(|| "unknown".into())
//! }
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let ipwho = IpWho::from_env()?; // reads IPWHO_API_KEY
//!     let app = Router::new().route("/", get(home)).layer(ipwho);
//!
//!     let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
//!     let service = app.into_make_service_with_connect_info::<SocketAddr>();
//!     axum::serve(listener, service).await?;
//!     Ok(())
//! }
//! ```
//!
//! A lookup never fails the request. [`block_countries`] and
//! [`allow_countries`] are country rules that use it.

// Compiles the README's complete program, so that it can't go stale.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

mod address;
mod client;
mod dns;
mod error;
mod info;
mod layer;
mod rules;

pub use client::{Builder, IpWho};
pub use error::{ConfigError, LookupError};
pub use info::{IpWhoInfo, MissingLayer};
pub use layer::IpWhoService;
pub use rules::{CountryRule, CountryService, allow_countries, block_countries};
