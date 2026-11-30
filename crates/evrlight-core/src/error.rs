use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

/// Errors are split by what the caller should do about them:
/// `Validation` means the counterparty or user supplied something we refuse to
/// act on; `Transient` means retrying later is reasonable; the rest are bugs or
/// environment problems.
#[derive(Debug, Error)]
pub enum Error {
    /// Input from a counterparty, relay, chain provider or user failed a check.
    #[error("{0}")]
    Validation(String),
    /// A network call failed in a way that may succeed if retried.
    #[error("temporarily unavailable: {0}")]
    Transient(String),
    /// A remote service answered, and the answer was a refusal.
    #[error("{service} rejected the request: {message}")]
    Rejected { service: &'static str, message: String },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl Error {
    pub fn validation(msg: impl Into<String>) -> Self {
        Error::Validation(msg.into())
    }
    pub fn transient(msg: impl Into<String>) -> Self {
        Error::Transient(msg.into())
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Error::Internal(msg.into())
    }
    pub fn config(msg: impl Into<String>) -> Self {
        Error::Config(msg.into())
    }
    pub fn rejected(service: &'static str, msg: impl Into<String>) -> Self {
        Error::Rejected { service, message: msg.into() }
    }
    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Transient(_))
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Storage(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Internal(format!("json: {e}"))
    }
}

impl From<hex::FromHexError> for Error {
    fn from(e: hex::FromHexError) -> Self {
        Error::Validation(format!("invalid hex: {e}"))
    }
}
