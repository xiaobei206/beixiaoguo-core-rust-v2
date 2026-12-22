//! Resource configuration and defaults pinned to the Go Core contract.

use serde::{Deserialize, Serialize};

use crate::{CoreError, ErrorCode};

const MIB: i64 = 1 << 20;
const MAX_CONFIGURABLE_REQUEST_BODY_BYTES: u64 = 8 * (MIB as u64);

/// Zero-valued fields select the Go Core defaults.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CoreConfig {
    pub request_timeout_ms: i64,
    pub max_response_body_bytes: i64,
    pub max_profile_bytes: i64,
    pub max_request_body_bytes: i64,
    pub max_concurrent_requests: i64,
    pub request_budget: i64,
    pub series_batch_request_budget: i64,
    pub person_works_request_budget: i64,
    pub playback_request_budget: i64,
}

/// Fully resolved, non-negative resource limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResolvedConfig {
    pub request_timeout_ms: u64,
    pub max_response_body_bytes: u64,
    pub max_profile_bytes: u64,
    pub max_request_body_bytes: u64,
    pub max_concurrent_requests: u64,
    pub request_budget: u64,
    pub series_batch_request_budget: u64,
    pub person_works_request_budget: u64,
    pub playback_request_budget: u64,
}

impl CoreConfig {
    /// Applies zero-value defaults and validates configured limits.
    pub fn resolve(self) -> Result<ResolvedConfig, CoreError> {
        let request_timeout_ms = resolve_non_negative(self.request_timeout_ms, 15_000)?;
        let max_response_body_bytes = resolve_non_negative(self.max_response_body_bytes, 8 * MIB)?;
        let max_profile_bytes = resolve_non_negative(self.max_profile_bytes, 64 * 1024)?;
        let max_request_body_bytes = resolve_non_negative(self.max_request_body_bytes, MIB)?;
        let max_concurrent_requests = resolve_non_negative(self.max_concurrent_requests, 4)?;
        let request_budget = resolve_non_negative(self.request_budget, 8)?;
        let series_batch_request_budget =
            resolve_non_negative(self.series_batch_request_budget, 10)?;
        let person_works_request_budget =
            resolve_non_negative(self.person_works_request_budget, 10)?;
        let playback_request_budget = resolve_non_negative(self.playback_request_budget, 43)?;

        if max_request_body_bytes > MAX_CONFIGURABLE_REQUEST_BODY_BYTES
            || series_batch_request_budget > 64
            || playback_request_budget > 64
        {
            return Err(invalid_config());
        }

        Ok(ResolvedConfig {
            request_timeout_ms,
            max_response_body_bytes,
            max_profile_bytes,
            max_request_body_bytes,
            max_concurrent_requests,
            request_budget,
            series_batch_request_budget,
            person_works_request_budget,
            playback_request_budget,
        })
    }
}

fn resolve_non_negative(value: i64, default: i64) -> Result<u64, CoreError> {
    if value < 0 {
        return Err(invalid_config());
    }
    Ok(if value == 0 {
        default as u64
    } else {
        value as u64
    })
}

fn invalid_config() -> CoreError {
    CoreError::new(ErrorCode::InvalidArgument, "client.new")
}

#[cfg(test)]
mod tests {
    use super::CoreConfig;

    #[test]
    fn zero_values_match_go_defaults() {
        let resolved = CoreConfig::default().resolve();
        assert!(resolved.is_ok());
        if let Ok(config) = resolved {
            assert_eq!(config.request_timeout_ms, 15_000);
            assert_eq!(config.max_response_body_bytes, 8 * 1024 * 1024);
            assert_eq!(config.max_profile_bytes, 64 * 1024);
            assert_eq!(config.max_request_body_bytes, 1024 * 1024);
            assert_eq!(config.max_concurrent_requests, 4);
            assert_eq!(config.request_budget, 8);
            assert_eq!(config.series_batch_request_budget, 10);
            assert_eq!(config.person_works_request_budget, 10);
            assert_eq!(config.playback_request_budget, 43);
        }
    }

    #[test]
    fn rejects_negative_and_protocol_specific_overrides() {
        let negative = CoreConfig {
            request_timeout_ms: -1,
            ..CoreConfig::default()
        };
        assert!(negative.resolve().is_err());

        let oversized = CoreConfig {
            max_request_body_bytes: 8 * 1024 * 1024 + 1,
            ..CoreConfig::default()
        };
        assert!(oversized.resolve().is_err());

        let excessive_playback_budget = CoreConfig {
            playback_request_budget: 65,
            ..CoreConfig::default()
        };
        assert!(excessive_playback_budget.resolve().is_err());

        let excessive_series_batch_budget = CoreConfig {
            series_batch_request_budget: 65,
            ..CoreConfig::default()
        };
        assert!(excessive_series_batch_budget.resolve().is_err());
    }
}
