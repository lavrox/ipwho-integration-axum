use std::{net::IpAddr, sync::Arc};

use axum::{
    extract::FromRequestParts,
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use serde_json::Value;

/// What is known about a request's visitor. Take it as a handler argument.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct IpWhoInfo {
    /// The public address that was looked up.
    pub ip: Option<IpAddr>,
    /// Two-letter country code.
    pub country_code: Option<String>,
    pub country: Option<String>,
    /// Is the country in the EU.
    pub is_eu: Option<bool>,
    /// The currency of the country.
    pub currency: Option<String>,
    /// IANA time zone name.
    pub timezone: Option<String>,
    pub is_vpn: Option<bool>,
    pub is_tor: Option<bool>,
    /// The API's `data`, with its own key names, without `timezone.current_time`.
    pub data: Option<Arc<Value>>,
    /// Why there is no answer, if there is none.
    pub error: Option<String>,
}

impl IpWhoInfo {
    pub(crate) fn failed(ip: Option<IpAddr>, code: &str) -> Self {
        Self {
            ip,
            error: Some(code.to_owned()),
            ..Self::default()
        }
    }

    pub(crate) fn from_data(ip: IpAddr, mut data: Value) -> Self {
        // current_time is the time of the lookup; kept in a cache it would be wrong.
        if let Some(timezone) = data.get_mut("timezone").and_then(Value::as_object_mut) {
            timezone.remove("current_time");
        }
        let text = |pointer: &str| {
            data.pointer(pointer)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let flag = |pointer: &str| data.pointer(pointer).and_then(Value::as_bool);

        let country_code = text("/geoLocation/countryCode");
        // With no country the API can still say is_in_eu: true, so it is not trusted.
        let is_eu = country_code
            .as_ref()
            .and_then(|_| flag("/geoLocation/is_in_eu"));
        let info = Self {
            ip: Some(ip),
            country_code,
            country: text("/geoLocation/country"),
            is_eu,
            currency: text("/currency/code"),
            timezone: text("/timezone/time_zone"),
            is_vpn: flag("/security/isVpn"),
            is_tor: flag("/security/isTor"),
            data: None,
            error: None,
        };
        Self {
            data: Some(Arc::new(data)),
            ..info
        }
    }
}

/// The rejection when a handler takes [`IpWhoInfo`] on a route without the
/// [`IpWho`](crate::IpWho) layer: a 500.
#[derive(Clone, Copy, Debug)]
pub struct MissingLayer;

impl IntoResponse for MissingLayer {
    fn into_response(self) -> Response {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "ipwho: add the IpWho layer to this route",
        )
            .into_response()
    }
}

impl<S: Send + Sync> FromRequestParts<S> for IpWhoInfo {
    type Rejection = MissingLayer;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Self>().cloned().ok_or(MissingLayer)
    }
}
