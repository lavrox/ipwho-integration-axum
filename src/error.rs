use std::fmt;

/// A setting that can't be right, returned when the app starts.
pub struct ConfigError(pub(crate) String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ipwho: {}", self.0)
    }
}

// `main` prints the Debug form of the error it returns.
impl fmt::Debug for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for ConfigError {}

/// A failed lookup, as given to `on_error`. It never holds the API key or the
/// HTTP client's own error.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct LookupError {
    /// For example `timeout`, `http_500` or `rate_limit_exceeded`.
    pub code: String,
    /// The HTTP status, when the API replied.
    pub status: Option<u16>,
    pub(crate) message: Option<&'static str>,
}

impl fmt::Display for LookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.message, self.status) {
            (Some(message), _) => write!(f, "ipwho: {message}"),
            (None, Some(status)) => {
                write!(f, "ipwho: lookup failed ({}, HTTP {status})", self.code)
            }
            (None, None) => write!(f, "ipwho: lookup failed ({})", self.code),
        }
    }
}

impl std::error::Error for LookupError {}
