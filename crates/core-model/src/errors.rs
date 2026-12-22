//! Stable error categories and safe error formatting.

use std::error::Error;
use std::fmt::{self, Debug, Display, Formatter};

use serde::{Deserialize, Serialize};

/// Go's ErrorCode is an open string type. Known values are named constants, but
/// unknown future values remain lossless at serialization boundaries.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ErrorCode(String);

#[allow(non_upper_case_globals)]
impl ErrorCode {
    pub const Unknown: &'static str = "unknown";
    pub const InvalidArgument: &'static str = "invalid_argument";
    pub const Transport: &'static str = "transport";
    pub const RedirectRejected: &'static str = "redirect_rejected";
    pub const Timeout: &'static str = "timeout";
    pub const Canceled: &'static str = "canceled";
    pub const ProfileStoreUnavailable: &'static str = "profile_store_unavailable";
    pub const ProfileNotFound: &'static str = "profile_not_found";
    pub const ProfileStore: &'static str = "profile_store";
    pub const ProfileInvalid: &'static str = "profile_invalid";
    pub const ProfileTooLarge: &'static str = "profile_too_large";
    pub const ResponseTooLarge: &'static str = "response_too_large";
    pub const RequestBudgetExceeded: &'static str = "request_budget_exceeded";
    pub const ConcurrencyLimit: &'static str = "concurrency_limit";
    pub const SignerUnavailable: &'static str = "signer_unavailable";
    pub const SignatureInvalid: &'static str = "signature_invalid";
    pub const ProtocolUnavailable: &'static str = "protocol_unavailable";
    pub const Protocol: &'static str = "protocol";
    pub const DeviceRegistration: &'static str = "device_registration";
    pub const DeviceActivation: &'static str = "device_activation";
    pub const DeviceRejected: &'static str = "device_rejected";
    pub const HttpStatus: &'static str = "http_status";
    pub const ContentUnavailable: &'static str = "content_unavailable";

    /// Complete M1 vocabulary, in the pinned Go declaration order.
    pub const ALL: [&'static str; 23] = [
        Self::Unknown,
        Self::InvalidArgument,
        Self::Transport,
        Self::RedirectRejected,
        Self::Timeout,
        Self::Canceled,
        Self::ProfileStoreUnavailable,
        Self::ProfileNotFound,
        Self::ProfileStore,
        Self::ProfileInvalid,
        Self::ProfileTooLarge,
        Self::ResponseTooLarge,
        Self::RequestBudgetExceeded,
        Self::ConcurrencyLimit,
        Self::SignerUnavailable,
        Self::SignatureInvalid,
        Self::ProtocolUnavailable,
        Self::Protocol,
        Self::DeviceRegistration,
        Self::DeviceActivation,
        Self::DeviceRejected,
        Self::HttpStatus,
        Self::ContentUnavailable,
    ];

    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn unknown() -> Self {
        Self::new(Self::Unknown)
    }
}

impl From<&str> for ErrorCode {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for ErrorCode {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl PartialEq<&str> for ErrorCode {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl Display for ErrorCode {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A Core error with a safe display string and an optional source chain.
///
/// The wrapped source is available to programmatic error inspection but is
/// deliberately omitted from Display and Debug output to avoid leaking URLs,
/// credentials, signature bodies, or key material.
pub struct CoreError {
    code: ErrorCode,
    op: String,
    source: Option<Box<dyn Error + Send + Sync + 'static>>,
}

impl CoreError {
    /// Creates a source-free Core error.
    pub fn new(code: impl Into<ErrorCode>, op: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            op: op.into(),
            source: None,
        }
    }

    /// Creates a Core error that preserves a source without displaying it.
    pub fn with_source<E>(code: impl Into<ErrorCode>, op: impl Into<String>, source: E) -> Self
    where
        E: Error + Send + Sync + 'static,
    {
        Self {
            code: code.into(),
            op: op.into(),
            source: Some(Box::new(source)),
        }
    }

    /// Returns the stable category.
    pub fn code(&self) -> ErrorCode {
        self.code.clone()
    }

    /// Returns the operation identifier.
    pub fn op(&self) -> &str {
        &self.op
    }
}

impl Debug for CoreError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CoreError")
            .field("code", &self.code)
            .field("op", &self.op)
            .field("cause", &"<redacted>")
            .finish()
    }
}

impl Display for CoreError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.op.is_empty() {
            write!(formatter, "beixiaoguo: {}", self.code.as_str())
        } else {
            write!(formatter, "beixiaoguo: {}: {}", self.op, self.code.as_str())
        }
    }
}

impl Error for CoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source
            .as_deref()
            .map(|source| source as &(dyn Error + 'static))
    }
}

/// Finds the first Core error in a standard Rust error source chain.
pub fn error_code_of(error: &(dyn Error + 'static)) -> ErrorCode {
    let mut current = Some(error);
    while let Some(candidate) = current {
        if let Some(core_error) = candidate.downcast_ref::<CoreError>() {
            return core_error.code();
        }
        current = candidate.source();
    }
    ErrorCode::unknown()
}

#[cfg(test)]
mod tests {
    use super::{CoreError, ErrorCode, error_code_of};
    use std::error::Error;

    #[test]
    fn source_is_preserved_but_never_formatted() {
        let error = CoreError::with_source(
            ErrorCode::Transport,
            "catalog.search",
            std::io::Error::other("https://synthetic.invalid/?token=do-not-log"),
        );
        let display = error.to_string();
        let debug = format!("{error:?}");
        assert_eq!(error_code_of(&error), ErrorCode::Transport);
        assert!(!display.contains("synthetic.invalid"));
        assert!(!debug.contains("do-not-log"));
    }

    #[test]
    fn unknown_is_used_for_non_core_errors() {
        let error = std::io::Error::other("synthetic");
        assert_eq!(error_code_of(&error), ErrorCode::Unknown);
    }

    #[test]
    fn future_error_codes_round_trip_without_becoming_unknown() -> Result<(), Box<dyn Error>> {
        let future: ErrorCode = serde_json::from_str("\"future_protocol_state\"")?;
        assert_eq!(future.as_str(), "future_protocol_state");
        assert_eq!(serde_json::to_string(&future)?, "\"future_protocol_state\"");
        Ok(())
    }
}
