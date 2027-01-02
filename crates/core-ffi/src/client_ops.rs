//! Concrete mobile operations composed from the typed Rust protocols.
//!
//! Production uses the built-in V103 registration and signing implementations. Platform
//! callback adapters exist only in test builds; parsing, lifecycle and validation remain Rust-owned.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use core_model::{CatalogPage, CatalogSearchOptions, CoreError, DeviceProfile, ErrorCode, GoTime};
use core_playback::{
    CancellationToken as PlaybackCancellationToken, PlaybackCapabilities, PlaybackOptions,
    PlaybackResolver, RequestBudget as PlaybackRequestBudget, V103DeviceMetadata,
    V103PlaybackProfile, V103PlaybackProtocol, V103PlaybackTransport, V103TransportConfig,
    resolver::PlaybackProfile,
};
#[cfg(not(test))]
use core_runtime::protocol::V103RegistrationEnvelopeEncoder;
use core_runtime::protocol::catalog::{
    CatalogCategoryLandingOptions, CatalogDiscoverOptions, CatalogPersonWorksPage,
    CatalogRankRowsOptions, CatalogShortFilterOptions, CatalogShortRankOptions,
};
use core_runtime::protocol::danmaku::DanmakuOptions;
use core_runtime::protocol::{
    DeviceProtocol, HttpRequest, HttpResponse, RedirectPolicy, Signature, SignatureBackend,
    SigningInput, V103BuiltinSignatureBackend, V103CatalogProtocol, V103DeviceProtocol, V103Signer,
};
use core_runtime::{
    DeviceLifecycleAction, RuntimeError, SeriesBatchDeviceLifecycleHost,
    merge_allowlisted_guest_cookies,
};
use serde::Serialize;
use serde_json::{Value, json};

#[cfg(test)]
use super::host::{CallbackHost, CallbackRegistrationEncoder, CallbackSignatureBackend};
use super::media_proxy::{
    DEFAULT_MAX_ACTIVE_PROXY_STREAMS, DEFAULT_METADATA_RANGE_CACHE_BYTES,
    DEFAULT_RANGE_CACHE_LIMIT_BYTES, MAX_ACTIVE_PROXY_STREAMS_LIMIT,
    MAX_METADATA_RANGE_CACHE_BYTES, MAX_TOTAL_RANGE_CACHE_BYTES, MIN_ACTIVE_PROXY_STREAMS,
};
use super::{ApiError, ApiResult, Client, api_error_from_core, lock_unpoison};

const MAX_TRACKED_SEARCH_SOURCES: usize = 8;

#[cfg(test)]
type FfiRegistrationEncoder = CallbackRegistrationEncoder;
#[cfg(not(test))]
type FfiRegistrationEncoder = V103RegistrationEnvelopeEncoder;

struct FfiSignatureBackend {
    #[cfg(test)]
    callback: CallbackSignatureBackend,
    #[cfg(not(test))]
    builtin: std::sync::Arc<V103BuiltinSignatureBackend>,
}

impl FfiSignatureBackend {
    #[cfg(test)]
    fn new(
        host: Option<std::sync::Arc<CallbackHost>>,
        builtin: std::sync::Arc<V103BuiltinSignatureBackend>,
    ) -> Self {
        Self {
            callback: CallbackSignatureBackend::with_builtin(host, builtin),
        }
    }

    #[cfg(not(test))]
    fn new(builtin: std::sync::Arc<V103BuiltinSignatureBackend>) -> Self {
        Self { builtin }
    }
}

impl SignatureBackend for FfiSignatureBackend {
    fn sign(
        &self,
        input: &SigningInput,
        cancel: &core_runtime::protocol::CancellationToken,
    ) -> Result<Signature, CoreError> {
        #[cfg(test)]
        {
            self.callback.sign(input, cancel)
        }
        #[cfg(not(test))]
        {
            self.builtin.sign(input, cancel)
        }
    }
}

fn map_service_error(error: core_runtime::services::ServiceError) -> ApiError {
    ApiError::new(error.code(), error.message())
}

fn service_array<'a>(args: &'a Value, field: &str) -> ApiResult<&'a [Value]> {
    args.get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| {
            ApiError::new(
                "invalid_argument",
                "A required service field must be an array.",
            )
        })
}

fn optional_service_array<'a>(args: &'a Value, field: &str) -> ApiResult<&'a [Value]> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(&[]),
        Some(value) => value.as_array().map(Vec::as_slice).ok_or_else(|| {
            ApiError::new(
                "invalid_argument",
                "An optional service field must be an array.",
            )
        }),
    }
}

fn service_usize(args: &Value, field: &str, default: usize) -> ApiResult<usize> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|number| usize::try_from(number).ok())
            .ok_or_else(|| {
                ApiError::new(
                    "invalid_argument",
                    &format!("Argument {field} must be an unsigned integer."),
                )
            }),
    }
}

fn service_u64(args: &Value, field: &str, default: u64) -> ApiResult<u64> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value.as_u64().ok_or_else(|| {
            ApiError::new(
                "invalid_argument",
                &format!("Argument {field} must be an unsigned integer."),
            )
        }),
    }
}

fn service_u64_compat(args: &Value, primary: &str, alias: &str, default: u64) -> ApiResult<u64> {
    match args.get(primary).or_else(|| args.get(alias)) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value.as_u64().ok_or_else(|| {
            ApiError::new(
                "invalid_argument",
                &format!("Argument {primary} must be an unsigned integer."),
            )
        }),
    }
}

fn service_bool(args: &Value, field: &str, default: bool) -> ApiResult<bool> {
    match args.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value.as_bool().ok_or_else(|| {
            ApiError::new(
                "invalid_argument",
                &format!("Argument {field} must be a boolean."),
            )
        }),
    }
}

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn json_identifier(value: Option<&Value>) -> Option<String> {
    value.and_then(|value| {
        value
            .as_str()
            .map(ToOwned::to_owned)
            .or_else(|| value.as_i64().map(|number| number.to_string()))
            .or_else(|| value.as_u64().map(|number| number.to_string()))
    })
}

fn feed_item_id(item: &Value) -> String {
    if let Some(value) = item.as_str() {
        return value.to_owned();
    }
    for key in [
        "id",
        "series_id",
        "seriesId",
        "book_id",
        "bookId",
        "short_id",
    ] {
        if let Some(value) = json_identifier(item.get(key)) {
            if !value.trim().is_empty() {
                return value;
            }
        }
    }
    String::new()
}

fn parse_search_suggestions(
    values: &[Value],
) -> ApiResult<Vec<core_runtime::services::SearchSuggestion>> {
    use core_runtime::services::SearchSuggestion;
    if values.len() > 1_000 {
        return Err(ApiError::new(
            "invalid_argument",
            "Each suggestion source is limited to 1000 rows.",
        ));
    }
    let mut output = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        let text = value
            .as_str()
            .or_else(|| value.get("text").and_then(Value::as_str))
            .or_else(|| value.get("title").and_then(Value::as_str));
        let Some(text) = text else {
            continue;
        };
        let default_score = i32::try_from(values.len().saturating_sub(index)).unwrap_or(0);
        let score = match value.get("score") {
            None | Some(Value::Null) => default_score,
            Some(raw_score) => {
                let number = raw_score.as_i64().ok_or_else(|| {
                    ApiError::new("invalid_argument", "Suggestion score must be an integer.")
                })?;
                number.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
            }
        };
        output.push(SearchSuggestion {
            text: text.to_owned(),
            score,
        });
    }
    Ok(output)
}

fn valid_source_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn parse_cdn_candidates(values: &[Value]) -> ApiResult<Vec<core_runtime::services::CdnCandidate>> {
    use core_runtime::services::CdnCandidate;
    const MAX_CDN_RESOLVED_ADDRESSES: usize = 32;
    if values.len() > 128 {
        return Err(ApiError::new(
            "invalid_argument",
            "CDN candidate list exceeds 128 entries.",
        ));
    }
    let mut candidates = Vec::with_capacity(values.len());
    for value in values {
        if !value.is_object() {
            return Err(ApiError::new(
                "invalid_argument",
                "Each CDN candidate must be a JSON object.",
            ));
        }
        let url = value.get("url").and_then(Value::as_str).ok_or_else(|| {
            ApiError::new("invalid_argument", "Each CDN candidate must have a URL.")
        })?;
        let addresses = match value
            .get("resolved_addresses")
            .or_else(|| value.get("resolvedAddresses"))
        {
            None | Some(Value::Null) => Vec::new(),
            Some(value) => {
                let items = value.as_array().ok_or_else(|| {
                    ApiError::new("invalid_argument", "resolved_addresses must be an array.")
                })?;
                if items.len() > MAX_CDN_RESOLVED_ADDRESSES {
                    return Err(ApiError::new(
                        "invalid_argument",
                        "resolved_addresses exceeds 32 entries.",
                    ));
                }
                items
                    .iter()
                    .map(|value| {
                        value.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                            ApiError::new(
                                "invalid_argument",
                                "resolved_addresses values must be strings.",
                            )
                        })
                    })
                    .collect::<ApiResult<Vec<_>>>()?
            }
        };
        let failure_count =
            u32::try_from(service_u64(value, "failure_count", 0)?).map_err(|_| {
                ApiError::new(
                    "invalid_argument",
                    "failure_count must fit an unsigned 32-bit integer.",
                )
            })?;
        candidates.push(CdnCandidate {
            url: url.to_owned(),
            latency_ms: service_u64(value, "latency_ms", 0)?,
            failure_count,
            circuit_open_until_ms: service_u64(value, "circuit_open_until_ms", 0)?,
            expires_at_ms: service_u64(value, "expires_at_ms", 0)?,
            resolved_addresses: addresses,
        });
    }
    Ok(candidates)
}

fn cdn_candidate_json(candidate: &core_runtime::services::CdnCandidate) -> Value {
    json!({
        "url": candidate.url,
        "latency_ms": candidate.latency_ms,
        "failure_count": candidate.failure_count,
        "circuit_open_until_ms": candidate.circuit_open_until_ms,
        "expires_at_ms": candidate.expires_at_ms,
        "resolved_addresses": candidate.resolved_addresses
    })
}

fn parse_danmaku_entries(
    values: &[Value],
    default_series_id: &str,
    default_episode_id: &str,
) -> ApiResult<Vec<core_runtime::services::DanmakuEntry>> {
    use core_runtime::services::DanmakuEntry;
    if values.len() > 10_000 {
        return Err(ApiError::new(
            "invalid_argument",
            "Each danmaku merge batch is limited to 10000 rows.",
        ));
    }
    let mut output = Vec::with_capacity(values.len());
    for value in values {
        if !value.is_object() {
            return Err(ApiError::new(
                "invalid_argument",
                "Danmaku batch entries must be objects.",
            ));
        }
        let series_id = json_identifier(value.get("series_id").or_else(|| value.get("seriesId")))
            .unwrap_or_else(|| default_series_id.to_owned());
        let episode_id =
            json_identifier(value.get("episode_id").or_else(|| value.get("episodeId")))
                .unwrap_or_else(|| default_episode_id.to_owned());
        let offset_ms = match value.get("offset_ms").or_else(|| value.get("offsetMs")) {
            None | Some(Value::Null) => -1,
            Some(raw) => raw.as_i64().ok_or_else(|| {
                ApiError::new("invalid_argument", "Danmaku offset_ms must be an integer.")
            })?,
        };
        let created_at_ms = service_u64_compat(value, "created_at_ms", "createdAtMs", 0)?;
        let likes = service_u64(value, "likes", 0)?;
        output.push(DanmakuEntry {
            id: json_identifier(value.get("id")).unwrap_or_default(),
            series_id,
            episode_id,
            text: value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            offset_ms,
            created_at_ms,
            likes,
            device_id: json_identifier(value.get("device_id").or_else(|| value.get("deviceId")))
                .unwrap_or_default(),
        });
    }
    Ok(output)
}

fn danmaku_entry_json(entry: &core_runtime::services::DanmakuEntry) -> Value {
    json!({
        "id": entry.id,
        "series_id": entry.series_id,
        "episode_id": entry.episode_id,
        "text": entry.text,
        "offset_ms": entry.offset_ms,
        "created_at_ms": entry.created_at_ms,
        "likes": entry.likes,
        "device_id": entry.device_id
    })
}

fn bounded_request_nonce(value: u32) -> u32 {
    value & i32::MAX as u32
}

const ACTIVE_CHECK_TTL_MS: u64 = 60_000;
const HEARTBEAT_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
const HEARTBEAT_RETRY_COOLDOWN_MS: i64 = 10 * 60 * 1000;

fn heartbeat_retry_is_due(
    now_ms: i64,
    last_heartbeat_at: i64,
    last_attempt_at: i64,
    force: bool,
) -> bool {
    force
        || ((last_attempt_at == 0
            || now_ms.saturating_sub(last_attempt_at) >= HEARTBEAT_RETRY_COOLDOWN_MS)
            && (last_heartbeat_at == 0
                || now_ms.saturating_sub(last_heartbeat_at) >= HEARTBEAT_INTERVAL_MS))
}

fn get_field_compat<'a>(
    map: &'a serde_json::Map<String, Value>,
    candidates: &[&str],
) -> Option<&'a Value> {
    for key in candidates {
        if let Some(value) = map.get(*key) {
            return Some(value);
        }
    }
    None
}

struct FfiV103LegacySigner<B: SignatureBackend> {
    signer: V103Signer<B>,
}

impl<B: SignatureBackend> core_playback::V103LegacySigner for FfiV103LegacySigner<B> {
    fn sign_legacy_playback(
        &self,
        mut request: core_playback::PlaybackRequest,
        metadata: &V103DeviceMetadata,
        now_unix_millis: u64,
    ) -> Result<core_playback::PlaybackRequest, core_playback::PlaybackError> {
        let (base, query) = request
            .url
            .split_once('?')
            .ok_or(core_playback::PlaybackError::InvalidArgument)?;
        let mut kept: Vec<&str> = query
            .split('&')
            .filter(|part| {
                !part.is_empty() && !part.starts_with("ts=") && !part.starts_with("_rticket=")
            })
            .collect();
        let ts_pair = format!("ts={}", now_unix_millis / 1000);
        let rt_pair = format!("_rticket={now_unix_millis}");
        kept.push(&ts_pair);
        kept.push(&rt_pair);
        let legacy_url = format!("{base}?{}", kept.join("&"));

        let signing_input = core_runtime::protocol::SigningInput {
            method: request.method.clone(),
            url: legacy_url,
            body: Some(request.body.clone()),
            profile: metadata.core_signing_profile(),
            family: core_runtime::protocol::SigningFamily::Legacy,
        };
        let cancel = core_runtime::protocol::CancellationToken::default();
        let signature = self
            .signer
            .sign(&signing_input, &cancel)
            .map_err(|_| core_playback::PlaybackError::Signature)?;
        request.url = signature.url;
        for (name, value) in signature.headers {
            request
                .headers
                .retain(|existing, _| !existing.eq_ignore_ascii_case(&name));
            request.headers.insert(name, value);
        }
        request.signing = core_playback::PlaybackSigningMode::PreSigned;
        Ok(request)
    }
}

impl Client {
    pub(super) fn dispatch_typed(&self, operation: &str, args: &Value) -> Option<ApiResult<Value>> {
        match operation {
            "SearchCatalog" => Some(self.search_catalog(args)),
            "SearchCatalogWithOptions" => Some(self.search_catalog_with_options(args)),
            "SearchSuggestions" => Some(self.search_suggestions(args)),
            "PlanDualSourceSearch" => Some(self.plan_dual_source_search(args)),
            "RecordSearchSourceResult" => Some(self.record_search_source_result(args)),
            "MergeSearchSuggestions" => Some(self.merge_search_suggestions(args)),
            "FilterForYouFeed" => Some(self.filter_for_you_feed(args)),
            "SelectCdnEndpoint" => Some(self.select_cdn_endpoint(args)),
            "Plan1080pPrewarm" => Some(self.plan_1080p_prewarm(args)),
            "MergeDanmakuPool" => Some(self.merge_danmaku_pool(args)),
            "SearchCues" => Some(self.search_cues()),
            "HotSearch" => Some(self.hot_search()),
            "SeriesBatch" => Some(self.series_batch(args)),
            "SeriesRecommendations" => Some(self.series_recommendations(args)),
            "SeriesSeasons" => Some(self.series_seasons(args)),
            "ShortRank" => Some(self.short_rank(args)),
            "NewReleases" => Some(self.new_releases(args)),
            "Person" => Some(self.person(args)),
            "PersonWorks" => Some(self.person_works(args)),
            "ShortFilterPanel" => Some(self.short_filter_panel(args)),
            "ShortFilter" => Some(self.short_filter(args)),
            "CatalogCategories" => Some(self.catalog_categories(args)),
            "CatalogCategoryLanding" => Some(self.catalog_category_landing(args)),
            "DiscoverCatalog" => Some(self.discover_catalog(args)),
            "CatalogRankGroups" => Some(self.catalog_rank_groups()),
            "CatalogRankRows" => Some(self.catalog_rank_rows(args)),
            "GetSeriesDetail" => Some(self.series_detail(args)),
            "ListDanmaku" => Some(self.list_danmaku(args)),
            "CatalogAlbum" => Some(self.catalog_album(args)),
            "EnsureActiveDevice" => Some(self.ensure_active_device_operation()),
            "ResolvePlayback" => Some(self.resolve_playback(args)),
            "StartMediaProxy" => Some(self.start_media_proxy(args)),
            "StopMediaProxy" => Some(self.stop_media_proxy()),
            "GetMediaProxyStatus" => Some(self.media_proxy_status()),
            "SetMediaProxyCacheLimit" => Some(self.set_media_proxy_cache_limit(args)),
            "SetMediaProxyStreamLimit" => Some(self.set_media_proxy_stream_limit(args)),
            "RegisterMediaProxyStream" => Some(self.register_media_proxy_stream(args)),
            "UnregisterMediaProxyStream" => Some(self.unregister_media_proxy_stream(args)),
            _ => None,
        }
    }

    fn start_media_proxy(&self, args: &Value) -> ApiResult<Value> {
        let upstream_url = Self::required_string(args, "url")?;
        let include_path_token_url = args
            .get("include_path_token_url")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.ensure_transport_available()?;
        let info = self
            .media_proxy
            .start(
                &upstream_url,
                std::sync::Arc::clone(&self.transport),
                std::sync::Arc::clone(&self.timeout_ms),
            )
            .map_err(|error| ApiError::new(error.code(), error.message()))?;
        let path_token_url = info.path_token_url;
        let mut result = json!({
            "url": info.url,
            "headers": { "X-BXG-Capability": info.capability },
            "active": true
        });
        if include_path_token_url {
            result["path_token_url"] = json!(path_token_url);
        }
        Ok(result)
    }

    fn stop_media_proxy(&self) -> ApiResult<Value> {
        Ok(json!({ "stopped": self.media_proxy.stop(), "active": false }))
    }

    fn set_media_proxy_cache_limit(&self, args: &Value) -> ApiResult<Value> {
        let max_bytes = service_usize(args, "max_bytes", DEFAULT_RANGE_CACHE_LIMIT_BYTES)?;
        if max_bytes > MAX_METADATA_RANGE_CACHE_BYTES {
            return Err(ApiError::new(
                "invalid_argument",
                "max_bytes exceeds the bounded Core native media Range-cache limit.",
            ));
        }
        let total = match args.get("max_total_bytes") {
            None | Some(Value::Null) => None,
            Some(_) => {
                let value = service_usize(args, "max_total_bytes", 0)?;
                if value > MAX_TOTAL_RANGE_CACHE_BYTES {
                    return Err(ApiError::new(
                        "invalid_argument",
                        "max_total_bytes exceeds the bounded Core native global media Range-cache limit.",
                    ));
                }
                Some(value)
            }
        };
        let (updated, total_limit) = if let Some(total_bytes) = total {
            self.media_proxy
                .set_range_cache_limits(max_bytes, Some(total_bytes))
                .map_err(|message| ApiError::new("invalid_state", message))?
        } else {
            let count = self
                .media_proxy
                .set_range_cache_limit_bytes(max_bytes)
                .map_err(|message| ApiError::new("invalid_state", message))?;
            (count, self.media_proxy.range_cache_total_limit_bytes())
        };
        Ok(json!({
            "max_bytes_per_stream":max_bytes,"active_streams_updated":updated,
            "max_bytes_per_stream_limit":MAX_METADATA_RANGE_CACHE_BYTES,
            "max_total_bytes":total_limit,"max_total_bytes_limit":MAX_TOTAL_RANGE_CACHE_BYTES,
            "body_range_cache_enabled":max_bytes>DEFAULT_METADATA_RANGE_CACHE_BYTES
        }))
    }

    fn set_media_proxy_stream_limit(&self, args: &Value) -> ApiResult<Value> {
        let max_streams = service_usize(args, "max_streams", DEFAULT_MAX_ACTIVE_PROXY_STREAMS)?;
        if !(MIN_ACTIVE_PROXY_STREAMS..=MAX_ACTIVE_PROXY_STREAMS_LIMIT).contains(&max_streams) {
            return Err(ApiError::new(
                "invalid_argument",
                "max_streams must be between 4 and 64.",
            ));
        }
        let active_streams = self
            .media_proxy
            .set_max_active_streams(max_streams)
            .map_err(|message| ApiError::new("invalid_state", message))?;
        Ok(
            json!({"max_active_streams":max_streams,"active_streams":active_streams,
            "min_active_streams":MIN_ACTIVE_PROXY_STREAMS,"max_active_streams_limit":MAX_ACTIVE_PROXY_STREAMS_LIMIT}),
        )
    }

    fn media_proxy_status(&self) -> ApiResult<Value> {
        Ok(json!({
            "active": self.media_proxy.is_active(),
            "active_streams": self.media_proxy.active_stream_count(),
            "max_active_streams": self.media_proxy.max_active_streams(),
            "min_active_streams": MIN_ACTIVE_PROXY_STREAMS,
            "max_active_streams_limit": MAX_ACTIVE_PROXY_STREAMS_LIMIT,
            "range_cache_per_stream_limit_bytes": self.media_proxy.range_cache_per_stream_limit_bytes(),
            "range_cache_total_bytes": self.media_proxy.range_cache_total_bytes(),
            "range_cache_total_limit_bytes": self.media_proxy.range_cache_total_limit_bytes(),
            "diagnostics": self.media_proxy.diagnostics_json(),
            "streams": self.media_proxy.streams_json()
        }))
    }

    fn register_media_proxy_stream(&self, args: &Value) -> ApiResult<Value> {
        let upstream_url = Self::required_string(args, "url")?;
        let include_path_token_url = args
            .get("include_path_token_url")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.ensure_transport_available()?;
        let info = self
            .media_proxy
            .register_stream(
                &upstream_url,
                std::sync::Arc::clone(&self.transport),
                std::sync::Arc::clone(&self.timeout_ms),
            )
            .map_err(|error| ApiError::new(error.code(), error.message()))?;
        let path_token_url = info.path_token_url;
        let mut result = json!({ "stream_id": info.stream_id, "url": info.url,
            "headers": { "X-BXG-Capability": info.capability }, "active": true,
            "reused": info.reused, "active_streams": info.active_streams });
        if include_path_token_url {
            result["path_token_url"] = json!(path_token_url);
        }
        Ok(result)
    }

    fn unregister_media_proxy_stream(&self, args: &Value) -> ApiResult<Value> {
        let stream_id = Self::required_string(args, "stream_id")?;
        let (removed, active_streams) = self.media_proxy.unregister_stream(&stream_id);
        Ok(
            json!({ "removed": removed, "active_streams": active_streams,
            "active": self.media_proxy.is_active() }),
        )
    }

    fn ensure_transport_available(&self) -> ApiResult<()> {
        #[cfg(test)]
        if self.host.is_none() && self.transport.native_transport().is_none() {
            return Err(ApiError::new(
                "capability_unavailable",
                "Network operations require a configured host adapter or native transport.",
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    fn maybe_require_host(&self) -> ApiResult<Option<std::sync::Arc<CallbackHost>>> {
        self.ensure_transport_available()?;
        Ok(self.host.clone())
    }

    fn device_protocol(&self) -> ApiResult<V103DeviceProtocol<FfiRegistrationEncoder>> {
        #[cfg(test)]
        {
            let host = self.maybe_require_host()?;
            Ok(V103DeviceProtocol::with_default_origins(
                CallbackRegistrationEncoder::new(host),
            ))
        }
        #[cfg(not(test))]
        {
            Ok(V103DeviceProtocol::with_default_origins(
                V103RegistrationEnvelopeEncoder,
            ))
        }
    }

    #[cfg(test)]
    fn signature_backend(&self) -> FfiSignatureBackend {
        FfiSignatureBackend::new(
            self.host.clone(),
            std::sync::Arc::clone(&self.builtin_signer),
        )
    }

    #[cfg(not(test))]
    fn signature_backend(&self) -> FfiSignatureBackend {
        FfiSignatureBackend::new(std::sync::Arc::clone(&self.builtin_signer))
    }

    pub(super) fn profile_snapshot(&self) -> ApiResult<DeviceProfile> {
        // ResetProfile drops identity material but retains the validated immutable
        // device descriptor. Lazily create a fresh anonymous profile on the next
        // profile-dependent operation so an explicit reset does not brick the client.
        let mut guard = lock_unpoison(&self.profile);
        if guard.is_none() {
            if self.closed.load(Ordering::Acquire) {
                return Err(ApiError::new("closed", "Client is closed."));
            }
            *guard = Some(super::new_anonymous_profile(self.device.clone())?);
        }
        let profile = guard.as_ref().cloned().ok_or_else(|| {
            ApiError::new("profile_missing", "No in-memory profile is available.")
        })?;
        drop(guard);
        profile.validate().map_err(|_| {
            ApiError::new(
                "profile_invalid",
                "The in-memory device profile failed validation.",
            )
        })?;
        Ok(profile)
    }

    fn request_clock() -> ApiResult<(u64, u32)> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| {
            ApiError::new(
                "clock_invalid",
                "The system clock is earlier than the Unix epoch.",
            )
        })?;
        let timestamp_ms = u64::try_from(now.as_millis()).map_err(|_| {
            ApiError::new(
                "clock_invalid",
                "The system clock is outside the supported range.",
            )
        })?;
        if timestamp_ms == 0 {
            return Err(ApiError::new(
                "clock_invalid",
                "The system clock is invalid.",
            ));
        }
        let mut nonce = [0_u8; 4];
        getrandom::getrandom(&mut nonce).map_err(|_| {
            ApiError::new(
                "entropy_unavailable",
                "Request nonce entropy is unavailable.",
            )
        })?;
        // Catalog protocol timestamps encode the nonce as a signed 32-bit
        // query value. Keep generated entropy inside that representable range.
        Ok((
            timestamp_ms,
            bounded_request_nonce(u32::from_be_bytes(nonce)),
        ))
    }

    fn timestamp_ms() -> ApiResult<i64> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| {
            ApiError::new(
                "clock_invalid",
                "The system clock is earlier than the Unix epoch.",
            )
        })?;
        i64::try_from(now.as_millis()).map_err(|_| {
            ApiError::new(
                "clock_invalid",
                "The system clock is outside the supported range.",
            )
        })
    }

    fn argument<'a>(args: &'a Value, name: &str) -> Option<&'a Value> {
        let alias = match name {
            "series_ids_json" => "seriesIDsJSON",
            "options_json" => "optionsJSON",
            "series_id" => "seriesID",
            "episode_id" => "episodeID",
            "user_id" => "userID",
            "album_id" => "albumID",
            "category_id" => "categoryID",
            "filters_json" => "filtersJSON",
            "selections_json" => "selectionsJSON",
            "cell_id" => "cellID",
            "start_ms" => "startMS",
            "stream_id" => "streamId",
            "page_size" => "pageSize",
            _ => name,
        };
        args.get(name).or_else(|| args.get(alias))
    }

    fn required_string(args: &Value, name: &str) -> ApiResult<String> {
        Self::argument(args, name)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| {
                ApiError::new(
                    "invalid_argument",
                    &format!("Argument {name} must be a string."),
                )
            })
    }

    fn optional_string(args: &Value, name: &str) -> String {
        Self::argument(args, name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    fn data_json<T: Serialize>(value: &T) -> ApiResult<Value> {
        serde_json::to_string(value)
            .map(Value::String)
            .map_err(|_| {
                ApiError::new("serialization_error", "The result could not be serialized.")
            })
    }

    fn unsigned_request(&self, request: &HttpRequest) -> ApiResult<HttpResponse> {
        self.ensure_transport_available()?;
        self.runtime
            .execute(request, RedirectPolicy::Deny)
            .map_err(api_error_from_core)
    }

    fn signed_request(
        &self,
        profile: &DeviceProfile,
        request: &HttpRequest,
    ) -> ApiResult<HttpResponse> {
        self.ensure_transport_available()?;
        let family =
            V103Signer::<FfiSignatureBackend>::family_for_request(&request.method, &request.url)
                .ok_or_else(|| {
                    ApiError::new("signature_invalid", "No signing family matches this route.")
                })?;
        let signer = V103Signer::new(self.signature_backend());
        self.runtime
            .execute_signed_request(&signer, request, profile, family)
            .map_err(api_error_from_core)
    }

    fn commit_response_profile(
        &self,
        profile: &mut DeviceProfile,
        response: &HttpResponse,
    ) -> ApiResult<()> {
        let mut current = lock_unpoison(&self.profile);
        if self.closed.load(Ordering::Acquire) {
            return Err(ApiError::new("closed", "Client is closed."));
        }
        let Some(current_profile) = current.as_mut() else {
            // Ignore stale cookies if the profile was reset while this read-only request was in flight.
            return Ok(());
        };
        if profile_identity_key(current_profile) != profile_identity_key(profile) {
            // Never merge cookies from an old identity into a newly rotated profile.
            return Ok(());
        }
        // Merge against the latest locked profile, never the stale request snapshot.
        merge_allowlisted_guest_cookies(current_profile, &response.headers)
            .map_err(api_error_from_core)?;
        current_profile.validate().map_err(api_error_from_core)?;
        *profile = current_profile.clone();
        Ok(())
    }

    fn merge_lifecycle_profile_update(
        &self,
        baseline: &DeviceProfile,
        updated: &DeviceProfile,
    ) -> Result<DeviceProfile, CoreError> {
        let mut current = lock_unpoison(&self.profile);
        if self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::Canceled,
                "ffi.lifecycle.client_closed",
            ));
        }
        let Some(active) = current.as_mut() else {
            *current = Some(updated.clone());
            return Ok(updated.clone());
        };
        if profile_identity_key(active) != profile_identity_key(baseline) {
            return Ok(active.clone());
        }

        let identity_changed = profile_identity_key(updated) != profile_identity_key(baseline);
        let mut merged = active.clone();
        if identity_changed {
            merged.cdid = updated.cdid.clone();
            merged.device_id = updated.device_id.clone();
            merged.install_id = updated.install_id.clone();
            merged.clientudid = updated.clientudid.clone();
            if !updated.registered_at.is_zero() {
                merged.registered_at = updated.registered_at.clone();
            }
        }
        // A field changed in current while the request was in flight belongs to
        // the concurrent response. Only copy a lifecycle response's field when
        // it is the sole change relative to the original snapshot.
        if active.klink_egdi == baseline.klink_egdi
            && !updated.klink_egdi.is_empty()
            && updated.klink_egdi != baseline.klink_egdi
        {
            merged.klink_egdi = updated.klink_egdi.clone();
        }
        if active.ttreq == baseline.ttreq
            && !updated.ttreq.is_empty()
            && updated.ttreq != baseline.ttreq
        {
            merged.ttreq = updated.ttreq.clone();
        }
        if active.store_region == baseline.store_region
            && !updated.store_region.is_empty()
            && updated.store_region != baseline.store_region
        {
            merged.store_region = updated.store_region.clone();
        }
        if active.store_region_src == baseline.store_region_src
            && !updated.store_region_src.is_empty()
            && updated.store_region_src != baseline.store_region_src
        {
            merged.store_region_src = updated.store_region_src.clone();
        }
        merged.last_device_heartbeat_at = merged
            .last_device_heartbeat_at
            .max(updated.last_device_heartbeat_at);
        merged.last_device_heartbeat_attempt_at = merged
            .last_device_heartbeat_attempt_at
            .max(updated.last_device_heartbeat_attempt_at);
        if merged.registered_at.is_zero() && !updated.registered_at.is_zero() {
            merged.registered_at = updated.registered_at.clone();
        }
        merged.validate()?;
        *active = merged.clone();
        Ok(merged)
    }

    fn ensure_active_profile(&self, force: bool) -> ApiResult<DeviceProfile> {
        self.ensure_active_profile_with_heartbeat(force, true)
    }

    fn ensure_active_profile_with_heartbeat(
        &self,
        force: bool,
        allow_heartbeat: bool,
    ) -> ApiResult<DeviceProfile> {
        let device_protocol = self.device_protocol()?;
        let now_ms = Self::timestamp_ms()?;
        let now_ms_u = u64::try_from(now_ms)
            .map_err(|_| ApiError::new("clock_invalid", "The system clock is invalid."))?;
        let snapshot = self.profile_snapshot()?;
        let pair = (snapshot.device_id.clone(), snapshot.install_id.clone());
        let activated = lock_unpoison(&self.activated_identity).as_ref() == Some(&pair);
        let last_check = self.last_active_check_ms.load(Ordering::Acquire);
        if !force
            && !snapshot.device_id.is_empty()
            && !snapshot.install_id.is_empty()
            && activated
            && now_ms_u.saturating_sub(last_check) < ACTIVE_CHECK_TTL_MS
        {
            return Ok(snapshot);
        }

        let _lifecycle = self.lock_lifecycle_transition()?;
        let mut profile = self.profile_snapshot()?;

        // Another ordinary caller may have completed registration/activation while
        // this thread waited. Re-read lifecycle state under the lock so it reuses
        // the completed result instead of issuing duplicate transition traffic.
        let now_ms = Self::timestamp_ms()?;
        let now_ms_u = u64::try_from(now_ms)
            .map_err(|_| ApiError::new("clock_invalid", "The system clock is invalid."))?;
        let active_pair = (profile.device_id.clone(), profile.install_id.clone());
        let active = lock_unpoison(&self.activated_identity).as_ref() == Some(&active_pair);
        let last_check = self.last_active_check_ms.load(Ordering::Acquire);
        if !force
            && !profile.device_id.is_empty()
            && !profile.install_id.is_empty()
            && active
            && now_ms_u.saturating_sub(last_check) < ACTIVE_CHECK_TTL_MS
        {
            return Ok(profile);
        }

        let was_registered = !profile.device_id.is_empty() && !profile.install_id.is_empty();

        if !was_registered {
            let registration_baseline = profile.clone();
            let request = device_protocol
                .build_registration_request(&profile, now_ms)
                .map_err(api_error_from_core)?;
            let response = self.unsigned_request(&request)?;
            if !(200..300).contains(&response.status) {
                return Err(ApiError::new(
                    "http_status",
                    "Device registration returned a non-success status.",
                ));
            }
            let registration = device_protocol
                .parse_registration_response(&response)
                .map_err(api_error_from_core)?;
            profile.device_id = registration.device_id;
            profile.install_id = registration.install_id;
            profile.klink_egdi = registration.klink_egdi;
            profile.registered_at =
                GoTime::parse(super::format_utc_timestamp((now_ms / 1000) as u64))
                    .map_err(|_| ApiError::new("clock_invalid", "Registration time is invalid."))?;
            merge_allowlisted_guest_cookies(&mut profile, &response.headers)
                .map_err(api_error_from_core)?;
            profile.validate().map_err(api_error_from_core)?;
            profile = self
                .merge_lifecycle_profile_update(&registration_baseline, &profile)
                .map_err(api_error_from_core)?;
        }

        let pair = (profile.device_id.clone(), profile.install_id.clone());
        let activated = lock_unpoison(&self.activated_identity).as_ref() == Some(&pair);
        if force || !activated {
            let activation_time = Self::timestamp_ms()?;
            let request = device_protocol
                .build_activation_request(&profile, activation_time)
                .map_err(api_error_from_core)?;
            let response = self.unsigned_request(&request)?;
            device_protocol
                .validate_activation_response(&response)
                .map_err(api_error_from_core)?;
            let mut activated = profile.clone();
            merge_allowlisted_guest_cookies(&mut activated, &response.headers)
                .map_err(api_error_from_core)?;
            activated.validate().map_err(api_error_from_core)?;
            profile = self
                .merge_lifecycle_profile_update(&profile, &activated)
                .map_err(api_error_from_core)?;
            *lock_unpoison(&self.activated_identity) = Some(pair);
        }

        let heartbeat_due = allow_heartbeat
            && was_registered
            && heartbeat_retry_is_due(
                now_ms,
                profile.last_device_heartbeat_at,
                profile.last_device_heartbeat_attempt_at,
                force,
            );
        if heartbeat_due {
            let attempt_time = Self::timestamp_ms()?;
            let baseline = profile.clone();
            let mut attempted = baseline.clone();
            attempted.last_device_heartbeat_attempt_at = attempt_time;
            profile = self
                .merge_lifecycle_profile_update(&baseline, &attempted)
                .map_err(api_error_from_core)?;
            let request = device_protocol
                .build_heartbeat_request(&profile, attempt_time)
                .map_err(api_error_from_core)?;
            let response = match self.unsigned_request(&request) {
                Ok(response) => Some(response),
                Err(error) if error.code == "canceled" => return Err(error),
                Err(_) => None,
            };
            if let Some(response) = response {
                if (200..300).contains(&response.status)
                    && !core_runtime::protocol::is_v103_device_rejection(
                        response.status,
                        &response.body,
                    )
                {
                    if let Ok(refreshed) = device_protocol.parse_registration_response(&response) {
                        if refreshed.device_id == profile.device_id
                            && refreshed.install_id == profile.install_id
                        {
                            let mut updated = profile.clone();
                            if !refreshed.klink_egdi.is_empty() {
                                updated.klink_egdi = refreshed.klink_egdi;
                            }
                            updated.last_device_heartbeat_at = attempt_time;
                            updated.last_device_heartbeat_attempt_at = attempt_time;
                            if merge_allowlisted_guest_cookies(&mut updated, &response.headers)
                                .is_ok()
                                && updated.validate().is_ok()
                            {
                                if let Ok(merged) =
                                    self.merge_lifecycle_profile_update(&profile, &updated)
                                {
                                    profile = merged;
                                }
                            }
                        }
                    }
                }
            }
        }

        *lock_unpoison(&self.recently_recovered_identity) = None;
        self.last_active_check_ms.store(now_ms_u, Ordering::Release);
        Ok(profile)
    }

    fn recover_rejected_catalog_profile(
        &self,
        rejected: &DeviceProfile,
    ) -> ApiResult<DeviceProfile> {
        let candidate = super::new_anonymous_profile(rejected.device.clone())?;
        let registration_time = Self::timestamp_ms()?;
        let device_protocol = self.device_protocol()?;
        let mut register = |candidate: &DeviceProfile| -> Result<DeviceProfile, CoreError> {
            let request =
                device_protocol.build_registration_request(candidate, registration_time)?;
            let response = self.runtime.execute(&request, RedirectPolicy::Deny)?;
            if !(200..300).contains(&response.status) {
                return Err(CoreError::new(
                    ErrorCode::HttpStatus,
                    "ffi.lifecycle.recovery_registration_status",
                ));
            }
            let registration = device_protocol.parse_registration_response(&response)?;
            let mut registered = candidate.clone();
            registered.device_id = registration.device_id;
            registered.install_id = registration.install_id;
            registered.klink_egdi = registration.klink_egdi;
            registered.registered_at = GoTime::parse(super::format_utc_timestamp(
                (registration_time / 1000) as u64,
            ))
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::DeviceRegistration,
                    "ffi.lifecycle.recovery_registered_at",
                )
            })?;
            merge_allowlisted_guest_cookies(&mut registered, &response.headers)?;
            registered.validate()?;
            Ok(registered)
        };
        let replacement = SeriesBatchDeviceLifecycleHost::recover_rejected_profile(
            self,
            rejected,
            &candidate,
            &mut register,
        )
        .map_err(api_error_from_core)?;

        // Activation is serialized by the lifecycle lock. A concurrent request that
        // completed the rotation first is reused rather than registering again.
        let result = self.ensure_active_profile_with_heartbeat(false, false);
        let recovered_identity = (
            replacement.device_id.clone(),
            replacement.install_id.clone(),
        );
        let mut recent = lock_unpoison(&self.recently_recovered_identity);
        if recent.as_ref() == Some(&recovered_identity) {
            *recent = None;
        }
        result
    }

    fn ensure_active_device_operation(&self) -> ApiResult<Value> {
        let profile = self.ensure_active_profile(true)?;
        Self::data_json(&json!({
            "active": !profile.device_id.is_empty() && !profile.install_id.is_empty(),
            "registered": !profile.device_id.is_empty() && !profile.install_id.is_empty(),
        }))
    }

    fn run_catalog_request<T, FBuild, FParse>(
        &self,
        mut build: FBuild,
        parse: FParse,
    ) -> ApiResult<Value>
    where
        T: Serialize,
        FBuild:
            FnMut(&V103CatalogProtocol, &DeviceProfile, u64, u32) -> Result<HttpRequest, CoreError>,
        FParse: FnOnce(&V103CatalogProtocol, u16, &[u8]) -> Result<T, CoreError>,
    {
        let mut profile = self.ensure_active_profile(false)?;
        let protocol = V103CatalogProtocol::default();
        let mut recovery_attempted = false;
        let response = self.exchange_catalog(
            &mut profile,
            &mut recovery_attempted,
            |profile, timestamp, nonce| build(&protocol, profile, timestamp, nonce),
        )?;
        let result =
            parse(&protocol, response.status, &response.body).map_err(api_error_from_core)?;
        Self::data_json(&result)
    }

    fn search_catalog(&self, args: &Value) -> ApiResult<Value> {
        let query = Self::required_string(args, "query")?;
        let cursor = Self::optional_string(args, "cursor");
        let page_size = Self::argument(args, "page_size")
            .and_then(Value::as_i64)
            .unwrap_or(20);
        let options = CatalogSearchOptions {
            query,
            cursor,
            page_size,
            filters: None,
        };
        self.search_catalog_options(options)
    }

    fn search_catalog_with_options(&self, args: &Value) -> ApiResult<Value> {
        let source = Self::required_string(args, "options_json")?;
        let options: CatalogSearchOptions = serde_json::from_str(&source)
            .map_err(|_| ApiError::new("invalid_argument", "Search options JSON is malformed."))?;
        self.search_catalog_options(options)
    }

    fn search_catalog_options(&self, options: CatalogSearchOptions) -> ApiResult<Value> {
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_search_request(profile, &options, timestamp, nonce)
            },
            |protocol, status, body| protocol.parse_search_response(status, body),
        )
    }

    fn search_suggestions(&self, args: &Value) -> ApiResult<Value> {
        let prefix = Self::required_string(args, "prefix")?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_search_suggestions_request(profile, &prefix, timestamp, nonce)
            },
            |protocol, status, body| protocol.parse_search_suggestions_response(status, body),
        )
    }

    fn plan_dual_source_search(&self, args: &Value) -> ApiResult<Value> {
        let prefix = Self::required_string(args, "prefix")?;
        if prefix.trim().is_empty() || prefix.len() > 512 || prefix.chars().any(char::is_control) {
            return Err(ApiError::new(
                "invalid_argument",
                "Search prefix must contain 1 to 512 bytes.",
            ));
        }
        let sources = service_array(args, "sources")?;
        if sources.len() != 2 {
            return Err(ApiError::new(
                "invalid_argument",
                "Exactly two configured suggestion sources are required.",
            ));
        }
        let now_ms = service_u64(args, "now_ms", current_epoch_ms())?;
        let mut seen_ids = HashSet::new();
        let mut validated_sources = Vec::with_capacity(2);
        for source in sources {
            if !source.is_object() {
                return Err(ApiError::new(
                    "invalid_argument",
                    "Each source entry must be a JSON object.",
                ));
            }
            let source_id = source.get("id").and_then(Value::as_str).ok_or_else(|| {
                ApiError::new("invalid_argument", "Each source requires a string id.")
            })?;
            if !valid_source_id(source_id) || !seen_ids.insert(source_id.to_owned()) {
                return Err(ApiError::new(
                    "invalid_argument",
                    "Suggestion source ids must be unique bounded identifiers.",
                ));
            }
            let timeout_ms = service_u64(source, "timeout_ms", 1_500)?;
            if !(250..=15_000).contains(&timeout_ms) {
                return Err(ApiError::new(
                    "invalid_argument",
                    "Each source timeout must be 250 to 15000 ms.",
                ));
            }
            validated_sources.push((source_id.to_owned(), timeout_ms));
        }

        let mut breakers = lock_unpoison(&self.source_circuit_breakers);
        let new_source_count = validated_sources
            .iter()
            .filter(|(source_id, _)| !breakers.contains_key(source_id))
            .count();
        if breakers.len().saturating_add(new_source_count) > MAX_TRACKED_SEARCH_SOURCES {
            return Err(ApiError::new(
                "service_limit_reached",
                "This client already tracks the maximum number of search sources.",
            ));
        }

        let mut eligible_sources = Vec::new();
        let mut skipped_sources = Vec::new();
        for (source_id, timeout_ms) in validated_sources {
            if !breakers.contains_key(&source_id) {
                breakers.insert(
                    source_id.clone(),
                    core_runtime::services::SourceCircuitBreaker::new(3, 30_000)
                        .map_err(map_service_error)?,
                );
            }
            let breaker = breakers.get_mut(&source_id).ok_or_else(|| {
                ApiError::new(
                    "internal_error",
                    "Suggestion source state could not be initialized.",
                )
            })?;
            if breaker.allow_request_with_probe_timeout(now_ms, timeout_ms) {
                eligible_sources.push(json!({"id": source_id, "timeout_ms": timeout_ms}));
            } else {
                skipped_sources.push(json!({"id": source_id, "reason": "circuit_open"}));
            }
        }
        Ok(json!({
            "prefix": prefix,
            "parallel_required": true,
            "per_source_timeouts": true,
            "eligible_sources": eligible_sources,
            "skipped_sources": skipped_sources
        }))
    }

    fn record_search_source_result(&self, args: &Value) -> ApiResult<Value> {
        let source_id = Self::required_string(args, "source_id")?;
        if !valid_source_id(&source_id) {
            return Err(ApiError::new("invalid_argument", "source_id is invalid."));
        }
        let success = args
            .get("success")
            .and_then(Value::as_bool)
            .ok_or_else(|| ApiError::new("invalid_argument", "success must be a boolean."))?;
        let now_ms = service_u64(args, "now_ms", current_epoch_ms())?;
        let mut breakers = lock_unpoison(&self.source_circuit_breakers);
        if !breakers.contains_key(&source_id) {
            if breakers.len() >= MAX_TRACKED_SEARCH_SOURCES {
                return Err(ApiError::new(
                    "service_limit_reached",
                    "This client already tracks the maximum number of search sources.",
                ));
            }
            breakers.insert(
                source_id.clone(),
                core_runtime::services::SourceCircuitBreaker::new(3, 30_000)
                    .map_err(map_service_error)?,
            );
        }
        let breaker = breakers.get_mut(&source_id).ok_or_else(|| {
            ApiError::new(
                "internal_error",
                "Suggestion source state could not be initialized.",
            )
        })?;
        if success {
            breaker.record_success();
        } else {
            breaker.record_failure(now_ms);
        }
        Ok(json!({
            "source_id": source_id,
            "success": success,
            "consecutive_failures": breaker.consecutive_failures(),
            "open_until_ms": breaker.open_until_ms()
        }))
    }

    fn merge_search_suggestions(&self, args: &Value) -> ApiResult<Value> {
        let primary = parse_search_suggestions(service_array(args, "primary")?)?;
        let secondary = parse_search_suggestions(service_array(args, "secondary")?)?;
        let limit = service_usize(args, "limit", 20)?;
        let suggestions =
            core_runtime::services::merge_search_suggestions(&primary, &secondary, limit)
                .map_err(map_service_error)?;
        Ok(json!({
            "suggestions": suggestions.iter().map(|item| json!({
                "text": item.text,
                "score": item.score,
                "sources": item.sources
            })).collect::<Vec<_>>()
        }))
    }

    fn filter_for_you_feed(&self, args: &Value) -> ApiResult<Value> {
        let items = service_array(args, "items")?;
        let ids = items.iter().map(feed_item_id).collect::<Vec<_>>();
        let seen_values = optional_service_array(args, "seen_ids")?;
        let seen_ids = seen_values
            .iter()
            .filter_map(|value| json_identifier(Some(value)))
            .collect::<Vec<_>>();
        let filtered = core_runtime::services::filter_feed_ids(
            &ids,
            &seen_ids,
            service_usize(args, "limit", 20)?,
            service_usize(args, "max_seen_ids", 5_000)?,
        )
        .map_err(map_service_error)?;
        let kept_items = filtered
            .kept_indices
            .iter()
            .filter_map(|index| items.get(*index).cloned())
            .collect::<Vec<_>>();
        Ok(json!({
            "items": kept_items,
            "next_seen_ids": filtered.next_seen_ids,
            "kept_ids": filtered.kept_ids,
            "dropped_duplicate_count": filtered.dropped_duplicate_count,
            "dropped_invalid_count": filtered.dropped_invalid_count
        }))
    }

    fn select_cdn_endpoint(&self, args: &Value) -> ApiResult<Value> {
        let candidates = parse_cdn_candidates(service_array(args, "candidates")?)?;
        let ranked = core_runtime::services::rank_cdn_candidates(
            &candidates,
            service_u64(args, "now_ms", current_epoch_ms())?,
        )
        .map_err(map_service_error)?;
        let selected = ranked.first().ok_or_else(|| {
            ApiError::new(
                "no_eligible_endpoint",
                "No healthy CDN candidate is available.",
            )
        })?;
        Ok(json!({
            "selected": cdn_candidate_json(selected),
            "ordered": ranked.iter().map(cdn_candidate_json).collect::<Vec<_>>(),
            "host_must_preserve_tls_sni": true
        }))
    }

    fn plan_1080p_prewarm(&self, args: &Value) -> ApiResult<Value> {
        use core_runtime::services::{PrewarmCandidate, PrewarmEnvironment, PrewarmPolicy};
        let values = service_array(args, "candidates")?;
        if values.len() > 256 {
            return Err(ApiError::new(
                "invalid_argument",
                "Prewarm candidate list exceeds 256 entries.",
            ));
        }
        let mut candidates = Vec::with_capacity(values.len());
        for value in values {
            let episode_id =
                json_identifier(value.get("episode_id").or_else(|| value.get("episodeId")))
                    .unwrap_or_default();
            let url_1080p = value
                .get("url_1080p")
                .or_else(|| value.get("url1080p"))
                .or_else(|| value.get("url"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            candidates.push(PrewarmCandidate {
                episode_id,
                url_1080p,
                estimated_bytes: service_u64_compat(value, "estimated_bytes", "estimatedBytes", 0)?,
                cached: service_bool(value, "cached", false)?,
            });
        }
        let environment = PrewarmEnvironment {
            on_wifi: service_bool(args, "on_wifi", false)?,
            metered: service_bool(args, "metered", true)?,
            low_power: service_bool(args, "low_power", false)?,
            app_foreground: service_bool(args, "app_foreground", true)?,
        };
        let max_total_bytes = service_u64(args, "max_total_bytes", 64 * 1024 * 1024)?;
        let max_item_bytes = match args.get("max_item_bytes") {
            None | Some(Value::Null) => (32 * 1024 * 1024u64).min(max_total_bytes),
            Some(_) => service_u64(args, "max_item_bytes", 32 * 1024 * 1024)?,
        };
        let policy = PrewarmPolicy {
            enabled: service_bool(args, "enabled", false)?,
            wifi_only: service_bool(args, "wifi_only", true)?,
            max_items: service_usize(args, "max_items", 2)?,
            max_total_bytes,
            max_item_bytes,
        };
        let plan = core_runtime::services::plan_1080p_prewarm(&candidates, environment, policy)
            .map_err(map_service_error)?;
        Ok(json!({
            "items": plan.items.iter().map(|item| json!({
                "episode_id": item.episode_id,
                "url": item.url,
                "estimated_bytes": item.estimated_bytes,
                "priority": item.priority
            })).collect::<Vec<_>>(),
            "reserved_bytes": plan.reserved_bytes,
            "skipped_cached": plan.skipped_cached,
            "skipped_invalid": plan.skipped_invalid,
            "skipped_budget": plan.skipped_budget,
            "skipped_environment": plan.skipped_environment,
            "downloads_performed": false
        }))
    }

    fn merge_danmaku_pool(&self, args: &Value) -> ApiResult<Value> {
        let series_id = Self::required_string(args, "series_id")?;
        let episode_id = Self::required_string(args, "episode_id")?;
        let local = parse_danmaku_entries(
            optional_service_array(args, "local")?,
            &series_id,
            &episode_id,
        )?;
        let remote = parse_danmaku_entries(
            optional_service_array(args, "remote")?,
            &series_id,
            &episode_id,
        )?;
        let merged = core_runtime::services::merge_danmaku_pool(
            &local,
            &remote,
            &series_id,
            &episode_id,
            service_u64(args, "now_ms", current_epoch_ms())?,
            service_usize(args, "max_items", 2_000)?,
            service_u64(args, "max_age_ms", 30 * 24 * 60 * 60 * 1_000)?,
        )
        .map_err(map_service_error)?;
        Ok(json!({
            "items": merged.items.iter().map(danmaku_entry_json).collect::<Vec<_>>(),
            "dropped_duplicate_count": merged.dropped_duplicate_count,
            "dropped_stale_count": merged.dropped_stale_count,
            "dropped_invalid_count": merged.dropped_invalid_count,
            "dropped_limit_count": merged.dropped_limit_count,
            "remote_sync_required_for_cross_device_sharing": true
        }))
    }

    fn search_cues(&self) -> ApiResult<Value> {
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_search_cues_request(profile, timestamp, nonce)
            },
            |protocol, status, body| protocol.parse_search_cues_response(status, body),
        )
    }

    fn hot_search(&self) -> ApiResult<Value> {
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_hot_search_request(profile, timestamp, nonce)
            },
            |protocol, status, body| protocol.parse_hot_search_response(status, body),
        )
    }

    fn catalog_album(&self, args: &Value) -> ApiResult<Value> {
        let album_id = Self::required_string(args, "album_id")?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_album_request(profile, &album_id, timestamp, nonce)
            },
            |protocol, status, body| protocol.parse_album_response(status, body, &album_id),
        )
    }

    fn series_detail(&self, args: &Value) -> ApiResult<Value> {
        let series_id = Self::required_string(args, "series_id")?;
        self.run_catalog_request(
            |protocol, profile, timestamp, _nonce| {
                protocol.build_series_detail_request(profile, &series_id, timestamp)
            },
            |protocol, status, body| protocol.parse_series_detail_response(status, body),
        )
    }

    fn series_seasons(&self, args: &Value) -> ApiResult<Value> {
        let series_id = Self::required_string(args, "series_id")?;
        let session_id = Self::random_uuid()?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_series_seasons_request(
                    profile,
                    &series_id,
                    &session_id,
                    timestamp,
                    nonce,
                )
            },
            |protocol, status, body| protocol.parse_series_seasons_response(status, body),
        )
    }

    fn series_recommendations(&self, args: &Value) -> ApiResult<Value> {
        let series_id = Self::required_string(args, "series_id")?;
        let session_id = Self::random_uuid()?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_series_recommendations_request(
                    profile,
                    &series_id,
                    &session_id,
                    timestamp,
                    nonce,
                )
            },
            |protocol, status, body| protocol.parse_series_recommendations_response(status, body),
        )
    }

    fn short_rank(&self, args: &Value) -> ApiResult<Value> {
        let options = CatalogShortRankOptions {
            content: Self::optional_string(args, "content"),
            board: Self::optional_string(args, "board"),
            cursor: Self::optional_string(args, "cursor"),
        };
        let resolved = V103CatalogProtocol::resolve_short_rank_options(&options)
            .map_err(api_error_from_core)?;
        self.run_catalog_request(
            |protocol, profile, timestamp, _nonce| {
                protocol.build_short_rank_request(profile, &resolved, timestamp)
            },
            |protocol, status, body| {
                let response = protocol.parse_short_rank_response(status, body)?;
                V103CatalogProtocol::build_short_rank_page(&response, &resolved)
            },
        )
    }

    fn new_releases(&self, args: &Value) -> ApiResult<Value> {
        let requested_date = Self::optional_string(args, "date").trim().to_owned();
        let cursor_token = Self::optional_string(args, "cursor");
        let (date, offset, session) =
            match V103CatalogProtocol::decode_new_releases_cursor(&cursor_token)
                .map_err(api_error_from_core)?
            {
                Some((bound_date, offset, session)) => {
                    if !requested_date.is_empty() && requested_date != bound_date {
                        return Err(ApiError::new(
                            "invalid_argument",
                            "The release cursor is bound to a different date.",
                        ));
                    }
                    (bound_date, offset, session)
                }
                None => (requested_date, 0, String::new()),
            };
        let mut profile = self.ensure_active_profile(false)?;
        let protocol = V103CatalogProtocol::default();
        let mut recovery_attempted = false;
        let response = self.exchange_catalog(
            &mut profile,
            &mut recovery_attempted,
            |profile, timestamp, nonce| {
                protocol
                    .build_new_releases_request(profile, &date, offset, &session, timestamp, nonce)
            },
        )?;
        let (mut page, next_offset, next_session) = protocol
            .parse_new_releases_response(response.status, &response.body)
            .map_err(api_error_from_core)?;
        if page.has_more {
            let cursor_date = if date.is_empty() {
                page.date.as_str()
            } else {
                date.as_str()
            };
            page.cursor = V103CatalogProtocol::encode_new_releases_cursor(
                next_offset,
                &next_session,
                cursor_date,
            )
            .map_err(api_error_from_core)?;
        }
        Self::data_json(&page)
    }

    fn person(&self, args: &Value) -> ApiResult<Value> {
        let user_id = Self::required_string(args, "user_id")?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_person_profile_request(profile, &user_id, timestamp, nonce)
            },
            |protocol, status, body| protocol.parse_person_profile_response(status, body),
        )
    }

    fn person_works(&self, args: &Value) -> ApiResult<Value> {
        let user_id = Self::required_string(args, "user_id")?;
        let cursor_token = Self::optional_string(args, "cursor");
        let previous = V103CatalogProtocol::decode_person_works_cursor(&cursor_token)
            .map_err(api_error_from_core)?;
        if previous
            .as_ref()
            .is_some_and(|cursor| cursor.user_id != user_id)
        {
            return Err(ApiError::new(
                "invalid_argument",
                "The person-works cursor belongs to a different user.",
            ));
        }

        let protocol = V103CatalogProtocol::default();
        let mut profile = self.ensure_active_profile(false)?;
        let mut recovery_attempted = false;
        let (tab, upstream_cursor) = if let Some(cursor) = previous.as_ref() {
            (cursor.tab.clone(), cursor.next_cursor.clone())
        } else {
            let response = self.exchange_catalog(
                &mut profile,
                &mut recovery_attempted,
                |profile, timestamp, nonce| {
                    protocol.build_person_works_tabs_request(profile, &user_id, timestamp, nonce)
                },
            )?;
            match protocol
                .parse_person_works_tabs_response(response.status, &response.body)
                .map_err(api_error_from_core)?
            {
                Some(tab) => (tab, String::new()),
                None => {
                    return Self::data_json(&CatalogPersonWorksPage {
                        items: Vec::new(),
                        has_more: false,
                        cursor: String::new(),
                    });
                }
            }
        };

        let response = self.exchange_catalog(
            &mut profile,
            &mut recovery_attempted,
            |profile, timestamp, nonce| {
                protocol.build_person_works_request(
                    profile,
                    &user_id,
                    &upstream_cursor,
                    &tab,
                    timestamp,
                    nonce,
                )
            },
        )?;
        let result = protocol
            .parse_person_works_response(response.status, &response.body)
            .map_err(api_error_from_core)?;
        let page = V103CatalogProtocol::build_person_works_page(
            &result,
            &user_id,
            previous.as_ref(),
            &tab,
        )
        .map_err(api_error_from_core)?;
        Self::data_json(&page)
    }

    fn short_filter_panel(&self, args: &Value) -> ApiResult<Value> {
        let genre = Self::optional_string(args, "genre");
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_short_filter_panel_request(profile, &genre, timestamp, nonce)
            },
            |protocol, status, body| {
                let result = protocol.parse_short_filter_response(status, body)?;
                Ok(result.rows)
            },
        )
    }

    fn short_filter(&self, args: &Value) -> ApiResult<Value> {
        let source = Self::optional_string(args, "selections_json");
        let parsed: Value = if source.trim().is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            serde_json::from_str(&source).map_err(|_| {
                ApiError::new(
                    "invalid_argument",
                    "Short-filter selections must be valid JSON.",
                )
            })?
        };
        let selections: BTreeMap<String, Vec<String>> = if parsed.is_null() {
            BTreeMap::new()
        } else {
            serde_json::from_value(parsed).map_err(|_| {
                ApiError::new(
                    "invalid_argument",
                    "Short-filter selections must be a JSON object of string arrays.",
                )
            })?
        };
        let options = CatalogShortFilterOptions {
            selections,
            cursor: Self::optional_string(args, "cursor"),
        };
        let resolved = V103CatalogProtocol::resolve_short_filter_options(&options)
            .map_err(api_error_from_core)?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_short_filter_request(profile, &resolved, timestamp, nonce)
            },
            |protocol, status, body| {
                let result = protocol.parse_short_filter_response(status, body)?;
                V103CatalogProtocol::build_short_filter_page(&result, &resolved)
            },
        )
    }

    fn catalog_categories(&self, args: &Value) -> ApiResult<Value> {
        let category_id = Self::required_string(args, "category_id")?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_category_front_request(profile, &category_id, timestamp, nonce)
            },
            |protocol, status, body| {
                let mut result = protocol.parse_category_front_response(status, body)?;
                result.category_id = category_id.clone();
                Ok(result)
            },
        )
    }

    fn catalog_category_landing(&self, args: &Value) -> ApiResult<Value> {
        let category_id = Self::required_string(args, "category_id")?;
        let tab = Self::optional_string(args, "tab");
        let cursor = Self::optional_string(args, "cursor");
        let filters_source = Self::optional_string(args, "filters_json");
        let filters_value = if filters_source.trim().is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            serde_json::from_str(&filters_source).map_err(|_| {
                ApiError::new("invalid_argument", "Category filters must be valid JSON.")
            })?
        };
        let filters: BTreeMap<String, String> = if filters_value.is_null() {
            BTreeMap::new()
        } else {
            serde_json::from_value(filters_value).map_err(|_| {
                ApiError::new(
                    "invalid_argument",
                    "Category filters must be a JSON object of string values.",
                )
            })?
        };
        let options = CatalogCategoryLandingOptions {
            tab,
            filters,
            cursor,
        };
        let resolved =
            V103CatalogProtocol::resolve_category_landing_options(&category_id, &options)
                .map_err(api_error_from_core)?;
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_category_landing_request(
                    profile,
                    &category_id,
                    &resolved,
                    timestamp,
                    nonce,
                )
            },
            |protocol, status, body| {
                let (mut page, next_offset) =
                    protocol.parse_category_landing_response(status, body)?;
                if page.has_more {
                    page.cursor = V103CatalogProtocol::encode_category_landing_cursor(
                        &category_id,
                        &resolved.tab,
                        &resolved.filters,
                        next_offset,
                    )?;
                }
                Ok(page)
            },
        )
    }

    fn discover_catalog(&self, args: &Value) -> ApiResult<Value> {
        let options = CatalogDiscoverOptions {
            channel: Self::optional_string(args, "channel"),
            cursor: Self::optional_string(args, "cursor"),
        };
        let protocol = V103CatalogProtocol::default();
        let resolved = protocol
            .resolve_discover_options(&options)
            .map_err(api_error_from_core)?;
        let mut profile = self.ensure_active_profile(false)?;
        let mut recovery_attempted = false;

        if let Some(current) = resolved.continuation.as_ref() {
            let response = self.exchange_catalog(
                &mut profile,
                &mut recovery_attempted,
                |profile, timestamp, nonce| {
                    protocol.build_discover_cell_change_request(profile, current, timestamp, nonce)
                },
            )?;
            let change = protocol
                .parse_discover_cell_change_response(response.status, &response.body)
                .map_err(api_error_from_core)?;
            let page = V103CatalogProtocol::finish_discover_page(
                &[],
                current,
                &change,
                &resolved.channel.name,
            )
            .map_err(api_error_from_core)?;
            return Self::data_json(&page);
        }

        let response = self.exchange_catalog(
            &mut profile,
            &mut recovery_attempted,
            |profile, timestamp, nonce| {
                protocol.build_discover_tab_request(profile, &resolved.channel, timestamp, nonce)
            },
        )?;
        let tab = protocol
            .parse_discover_tab_response(response.status, &response.body, &resolved.channel)
            .map_err(api_error_from_core)?;

        if let Some(current) = tab.continuation.as_ref() {
            let response = self.exchange_catalog(
                &mut profile,
                &mut recovery_attempted,
                |profile, timestamp, nonce| {
                    protocol.build_discover_cell_change_request(profile, current, timestamp, nonce)
                },
            )?;
            let change = protocol
                .parse_discover_cell_change_response(response.status, &response.body)
                .map_err(api_error_from_core)?;
            let page = V103CatalogProtocol::finish_discover_page(
                &tab.items,
                current,
                &change,
                &resolved.channel.name,
            )
            .map_err(api_error_from_core)?;
            return Self::data_json(&page);
        }

        Self::data_json(&CatalogPage {
            items: Some(tab.items),
            has_more: false,
            ..CatalogPage::default()
        })
    }

    fn catalog_rank_groups(&self) -> ApiResult<Value> {
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_rank_groups_request(profile, timestamp, nonce)
            },
            |protocol, status, body| protocol.parse_rank_groups_response(status, body),
        )
    }

    fn catalog_rank_rows(&self, args: &Value) -> ApiResult<Value> {
        let options = CatalogRankRowsOptions {
            cell_id: Self::optional_string(args, "cell_id"),
            offset: Self::argument(args, "offset")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        };
        self.run_catalog_request(
            |protocol, profile, timestamp, nonce| {
                protocol.build_rank_rows_request(profile, &options, timestamp, nonce)
            },
            |protocol, status, body| {
                protocol.parse_rank_rows_response(status, body, options.offset)
            },
        )
    }

    fn list_danmaku(&self, args: &Value) -> ApiResult<Value> {
        let series_id = Self::required_string(args, "series_id")?;
        let episode_id = Self::required_string(args, "episode_id")?;
        let options = DanmakuOptions {
            cursor: Self::optional_string(args, "cursor"),
            start_ms: Self::argument(args, "start_ms")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            page_size: match Self::argument(args, "page_size").and_then(Value::as_i64) {
                Some(value) => usize::try_from(value).map_err(|_| {
                    ApiError::new("invalid_argument", "Danmaku page size is invalid.")
                })?,
                None => 0,
            },
        };
        let protocol = V103CatalogProtocol::default();
        let mut profile = self.ensure_active_profile(false)?;
        let mut recovery_attempted = false;
        let caller_duration_ms = args
            .get("duration_ms")
            .or_else(|| args.get("durationMS"))
            .and_then(Value::as_i64)
            .filter(|value| *value > 0);
        let fallback_duration_ms = if let Some(duration_ms) = caller_duration_ms {
            duration_ms
        } else if options.cursor.is_empty() {
            let detail_response = self.exchange_catalog(
                &mut profile,
                &mut recovery_attempted,
                |profile, timestamp, _nonce| {
                    protocol.build_series_detail_request(profile, &series_id, timestamp)
                },
            )?;
            let detail = protocol
                .parse_series_detail_response(detail_response.status, &detail_response.body)
                .map_err(api_error_from_core)?;
            let episode = detail
                .episodes
                .iter()
                .find(|episode| episode.id == episode_id)
                .ok_or_else(|| {
                    ApiError::new(
                        "episode_not_found",
                        "The requested episode was not present in the series detail.",
                    )
                })?;
            if episode.duration_seconds <= 0 {
                return Err(ApiError::new(
                    "invalid_argument",
                    "The episode duration is unavailable for a new danmaku cursor.",
                ));
            }
            episode.duration_seconds.checked_mul(1000).ok_or_else(|| {
                ApiError::new(
                    "invalid_argument",
                    "The episode duration exceeds the supported range.",
                )
            })?
        } else {
            1
        };
        let resolved = protocol
            .resolve_danmaku_options(&series_id, &episode_id, fallback_duration_ms, &options)
            .map_err(api_error_from_core)?;
        let response = self.exchange_catalog(
            &mut profile,
            &mut recovery_attempted,
            |profile, timestamp, _nonce| {
                protocol.build_danmaku_request(profile, &resolved, timestamp)
            },
        )?;
        let page = protocol
            .parse_danmaku_response(response.status, &response.body, &resolved)
            .map_err(api_error_from_core)?;
        Self::data_json(&page)
    }

    fn resolve_playback(&self, args: &Value) -> ApiResult<Value> {
        let episode_id = Self::required_string(args, "episode_id")?;
        let options_source = Self::optional_string(args, "options_json");
        let raw_options: Value = if options_source.trim().is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            serde_json::from_str(&options_source).map_err(|_| {
                ApiError::new("invalid_argument", "Playback options must be valid JSON.")
            })?
        };
        let Some(root_map) = raw_options.as_object() else {
            return Err(ApiError::new(
                "invalid_argument",
                "Playback options must be a JSON object.",
            ));
        };
        let quality = get_field_compat(root_map, &["quality", "Quality"])
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let requested_content_type =
            match get_field_compat(root_map, &["content_type", "contentType", "ContentType"]) {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let content_type = value
                        .as_i64()
                        .and_then(|number| i32::try_from(number).ok())
                        .ok_or_else(|| {
                            ApiError::new(
                                "invalid_argument",
                                "Playback content_type must be a supported integer.",
                            )
                        })?;
                    if !matches!(
                        content_type,
                        1 | 2 | 3 | 4 | 5 | 6 | 7 | 1000 | 1001 | 1002 | 1003 | 1004
                    ) {
                        return Err(ApiError::new(
                            "invalid_argument",
                            "Playback content_type is not supported.",
                        ));
                    }
                    Some(content_type)
                }
            };
        let cap_map = get_field_compat(root_map, &["capabilities", "Capabilities"])
            .and_then(Value::as_object)
            .unwrap_or(root_map);
        let decode_codecs = |candidates: &[&str]| -> ApiResult<Vec<String>> {
            match get_field_compat(cap_map, candidates) {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(Value::Array(items)) if items.len() <= 32 => items
                    .iter()
                    .map(|item| {
                        item.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                            ApiError::new(
                                "invalid_argument",
                                "Playback codec capabilities must be arrays of strings.",
                            )
                        })
                    })
                    .collect(),
                _ => Err(ApiError::new(
                    "invalid_argument",
                    "Playback codec capabilities must be bounded arrays of strings.",
                )),
            }
        };
        let playback_options = PlaybackOptions {
            quality,
            capabilities: PlaybackCapabilities {
                supported_codecs: decode_codecs(&[
                    "supported_codecs",
                    "supportedCodecs",
                    "SupportedCodecs",
                ])?,
                preferred_codecs: decode_codecs(&[
                    "preferred_codecs",
                    "preferredCodecs",
                    "PreferredCodecs",
                ])?,
            },
        };

        let profile = self.ensure_active_profile(false)?;
        let runtime_lease =
            self.runtime
                .runtime()
                .begin_operation()
                .map_err(|error| match error {
                    RuntimeError::Saturated => ApiError::new(
                        "concurrency_limit",
                        "The client operation concurrency limit has been reached.",
                    ),
                    RuntimeError::Closed => {
                        ApiError::new("closed", "The client runtime is closed.")
                    }
                    _ => ApiError::new(
                        "invalid_argument",
                        "The client could not allocate a playback operation.",
                    ),
                })?;
        let runtime_context = runtime_lease.context();
        self.ensure_transport_available()?;
        let round_tripper = std::sync::Arc::clone(&self.transport);
        let signer = V103Signer::new(self.signature_backend());
        let resolved_config = self.runtime.resolved_config();
        let max_request_body_bytes = usize::try_from(resolved_config.max_request_body_bytes)
            .map_err(|_| {
                ApiError::new(
                    "invalid_argument",
                    "Playback request body limit is invalid.",
                )
            })?;
        let max_concurrent_requests = usize::try_from(resolved_config.max_concurrent_requests)
            .map_err(|_| {
                ApiError::new("invalid_argument", "Playback concurrency limit is invalid.")
            })?;
        let transport = V103PlaybackTransport::new(round_tripper, signer)
            .with_shared_active_requests(std::sync::Arc::clone(&self.playback_active_requests))
            .with_config(V103TransportConfig {
                request_timeout_ms: self.timeout_ms.load(Ordering::Acquire),
                max_request_body_bytes,
                max_concurrent_requests,
            })
            .map_err(|_| {
                ApiError::new(
                    "invalid_argument",
                    "The playback transport configuration is invalid.",
                )
            })?;
        let legacy_signer = FfiV103LegacySigner {
            signer: V103Signer::new(self.signature_backend()),
        };
        let mut protocol = V103PlaybackProtocol::default();
        if let Some(content_type) = requested_content_type {
            protocol = protocol.with_content_type(content_type);
        }
        let protocol = protocol.with_legacy_signer(&legacy_signer);
        let budget_limit = u32::try_from(self.runtime.resolved_config().playback_request_budget)
            .map_err(|_| {
                ApiError::new(
                    "invalid_argument",
                    "The playback request budget is invalid.",
                )
            })?;
        let budget = PlaybackRequestBudget::new(budget_limit).map_err(|_| {
            ApiError::new(
                "invalid_argument",
                "The playback request budget is invalid.",
            )
        })?;
        let cancellation = PlaybackCancellationToken::new();
        let _cancellation_registration =
            self.register_playback_cancellation(cancellation.clone())?;
        if self.closed.load(Ordering::Acquire) || runtime_context.is_cancelled() {
            cancellation.cancel();
            return Err(ApiError::new(
                "canceled",
                "Playback was canceled before the operation started.",
            ));
        }
        let now_ms = Self::timestamp_ms()?;
        let playback_profile = FfiPlaybackProfile::new(profile);
        let identity_provider = core_playback::PassportMiniReelIdentityProvider::system();
        let resolved = PlaybackResolver::new(&protocol, &transport, &budget)
            .with_identity(&identity_provider, &self.playback_identity_cache)
            .with_max_response_bytes(4 * 1024 * 1024)
            .resolve(
                &playback_profile,
                &episode_id,
                &playback_options,
                u64::try_from(now_ms)
                    .map_err(|_| ApiError::new("clock_invalid", "The system clock is invalid."))?,
                &cancellation,
            );
        // The Runtime lease remains alive for the entire resolver/fallback sequence.
        // Runtime cancellation is also mirrored by Client::cancel_active_playback.
        if runtime_context.is_cancelled() {
            cancellation.cancel();
        }

        let playback_value = match resolved.resolution.playback.as_ref() {
            Some(playback) => serde_json::to_value(playback).map_err(|_| {
                ApiError::new("serialization_error", "Playback could not be serialized.")
            })?,
            None => Value::Null,
        };
        let selected_stream_value = match resolved.resolution.selection.as_ref() {
            Some(selection) => serde_json::to_value(&selection.stream).map_err(|_| {
                ApiError::new(
                    "serialization_error",
                    "The selected stream could not be serialized.",
                )
            })?,
            None => Value::Null,
        };

        // Register protected MP4 keys, but retain bounded diagnostics instead of
        // swallowing key-derivation or URL-registration failures.
        let selected_stream_url = resolved
            .resolution
            .selection
            .as_ref()
            .map(|selection| selection.stream.url.as_str());
        let playback_streams = resolved
            .resolution
            .playback
            .as_ref()
            .map_or(&[][..], |playback| playback.streams.as_slice());
        let cenc_registration =
            register_playback_cenc_keys(&self.media_proxy, playback_streams, selected_stream_url);
        let cenc_key_failures = cenc_registration.failures;
        let cenc_registered_url_count = cenc_registration.registered_url_count;
        let cenc_proxy_decryption_armed = cenc_registration.selected_stream_armed;
        let selected_stream_protected = resolved
            .resolution
            .selection
            .as_ref()
            .is_some_and(|selection| selection.stream.protected);
        let diagnostics = &resolved.resolution.diagnostics;
        let attempts = diagnostics
            .attempts
            .iter()
            .map(|attempt| {
                json!({
                    "route": attempt.route.as_ref().map(|route| format!("{route:?}")),
                    "attempt": attempt.attempt,
                    "stage": attempt.stage,
                    "failure": attempt.failure.as_ref().map(|failure| format!("{failure:?}")),
                    "http_status": attempt.http_status,
                    "fallback": attempt.fallback,
                    "variant": attempt.variant
                })
            })
            .collect::<Vec<_>>();
        let failure = resolved.failure.as_ref().map(|failure| {
            json!({
                "kind": format!("{:?}", failure.kind),
                "route": failure.route.as_ref().map(|route| format!("{route:?}")),
                "stage": failure.stage,
                "http_status": failure.http_status
            })
        });
        let has_playback = resolved.resolution.playback.is_some();
        Self::data_json(&json!({
            "success": has_playback,
            "playback": playback_value,
            "selected_stream": selected_stream_value,
            "diagnostics": {
                "attempts": attempts,
                "requests": diagnostics.requests,
                "request_budget": diagnostics.request_budget,
                "fallback_used": diagnostics.fallback_used,
                "selected_route": diagnostics.selected_route.as_ref().map(|route| format!("{route:?}")),
                "selected_definition": diagnostics.selected_definition,
                "selected_codec": diagnostics.selected_codec,
                "capabilities_known": diagnostics.capabilities_known
            },
            "protection": {
                "contains_protected_streams": resolved.resolution.playback.as_ref().is_some_and(|p| p.contains_protected_streams()),
                "all_streams_protected": resolved.resolution.playback.as_ref().is_some_and(|p| p.all_streams_protected()),
                "selected_stream_protected": selected_stream_protected,
                "cenc_proxy_decryption_armed": cenc_proxy_decryption_armed,
                "cenc_registered_url_count": cenc_registered_url_count,
                "cenc_key_failures": cenc_key_failures
            },
            "failure": failure
        }))
    }

    pub(super) fn replace_profile_candidate(&self) -> ApiResult<String> {
        // Keep one transition admission across registration/activation callbacks so a
        // synchronous same-client re-entry is rejected instead of mutating this profile.
        let _lifecycle = self.lock_lifecycle_transition()?;
        let original = self.profile_snapshot()?;
        self.cancel_active_playback();
        self.runtime.runtime().cancel_all();
        self.runtime.runtime().cancel_prefetch();
        #[cfg(test)]
        if let Some(host) = &self.host {
            host.cancel_all();
        }
        self.playback_identity_cache.invalidate();

        let mut candidate = super::new_anonymous_profile(original.device.clone())?;
        let device_protocol = self.device_protocol()?;

        let registration_time = Self::timestamp_ms()?;
        let registration_request = device_protocol
            .build_registration_request(&candidate, registration_time)
            .map_err(api_error_from_core)?;
        let registration_response = self.unsigned_request(&registration_request)?;
        if !(200..300).contains(&registration_response.status) {
            return Err(ApiError::new(
                "http_status",
                "Device replacement registration returned a non-success status.",
            ));
        }
        let registration = device_protocol
            .parse_registration_response(&registration_response)
            .map_err(api_error_from_core)?;
        candidate.device_id = registration.device_id;
        candidate.install_id = registration.install_id;
        candidate.klink_egdi = registration.klink_egdi;
        candidate.registered_at = GoTime::parse(super::format_utc_timestamp(
            (registration_time / 1000) as u64,
        ))
        .map_err(|_| ApiError::new("clock_invalid", "The registration time is invalid."))?;
        merge_allowlisted_guest_cookies(&mut candidate, &registration_response.headers)
            .map_err(api_error_from_core)?;
        candidate.validate().map_err(api_error_from_core)?;

        let activation_time = Self::timestamp_ms()?;
        let activation_request = device_protocol
            .build_activation_request(&candidate, activation_time)
            .map_err(api_error_from_core)?;
        let activation_response = self.unsigned_request(&activation_request)?;
        device_protocol
            .validate_activation_response(&activation_response)
            .map_err(api_error_from_core)?;
        merge_allowlisted_guest_cookies(&mut candidate, &activation_response.headers)
            .map_err(api_error_from_core)?;
        candidate.validate().map_err(api_error_from_core)?;

        // A fresh registration is already active; do not immediately heartbeat it.
        candidate.validate().map_err(api_error_from_core)?;

        let now_ms = Self::timestamp_ms()?;
        let now_ms_u = u64::try_from(now_ms)
            .map_err(|_| ApiError::new("clock_invalid", "The system clock is invalid."))?;
        let mut current = lock_unpoison(&self.profile);
        if self.closed.load(Ordering::Acquire) {
            return Err(ApiError::new("closed", "Client is closed."));
        }
        let unchanged = current
            .as_ref()
            .is_some_and(|value| profile_identity_key(value) == profile_identity_key(&original));
        if !unchanged {
            return Err(ApiError::new(
                "profile_changed",
                "The profile changed while replacement was being prepared; the previous active profile was preserved.",
            ));
        }
        *current = Some(candidate.clone());
        let identity = (candidate.device_id.clone(), candidate.install_id.clone());
        *lock_unpoison(&self.activated_identity) = Some(identity);
        *lock_unpoison(&self.recently_recovered_identity) = None;
        self.last_active_check_ms.store(now_ms_u, Ordering::Release);
        Self::data_json(&candidate).map(|value| value.as_str().unwrap_or_default().to_owned())
    }

    fn random_uuid() -> ApiResult<String> {
        let mut bytes = [0_u8; 16];
        getrandom::getrandom(&mut bytes).map_err(|_| {
            ApiError::new(
                "entropy_unavailable",
                "Session identity entropy is unavailable.",
            )
        })?;
        super::uuid_v4(&bytes).ok_or_else(|| {
            ApiError::new(
                "entropy_unavailable",
                "Session identity could not be represented.",
            )
        })
    }

    fn exchange_catalog<FBuild>(
        &self,
        profile: &mut DeviceProfile,
        recovery_attempted: &mut bool,
        mut build: FBuild,
    ) -> ApiResult<HttpResponse>
    where
        FBuild: FnMut(&DeviceProfile, u64, u32) -> Result<HttpRequest, CoreError>,
    {
        loop {
            let (timestamp, nonce) = Self::request_clock()?;
            let request = build(profile, timestamp, nonce).map_err(api_error_from_core)?;
            let response = self.signed_request(profile, &request)?;
            if core_runtime::protocol::is_v103_device_rejection(response.status, &response.body) {
                if *recovery_attempted {
                    return Err(ApiError::new(
                        "device_registration",
                        "The service rejected the device again after one recovery attempt.",
                    ));
                }
                *recovery_attempted = true;
                *profile = self.recover_rejected_catalog_profile(profile)?;
                continue;
            }
            self.commit_response_profile(profile, &response)?;
            return Ok(response);
        }
    }

    fn series_batch(&self, args: &Value) -> ApiResult<Value> {
        let source = Self::required_string(args, "series_ids_json")?;
        let series_ids: Vec<String> = serde_json::from_str(&source).map_err(|_| {
            ApiError::new(
                "invalid_argument",
                "Series IDs JSON must be an array of strings.",
            )
        })?;
        let device_protocol = self.device_protocol()?;
        let profile = self.profile_snapshot()?;
        let timestamp = Self::request_clock()?.0;
        let protocol = V103CatalogProtocol::default();
        let batch_request_budget = i64::try_from(
            self.runtime.resolved_config().series_batch_request_budget,
        )
        .map_err(|_| {
            ApiError::new(
                "invalid_argument",
                "Series batch request budget is invalid.",
            )
        })?;
        let plan = protocol
            .resolve_series_batch_plan(&series_ids, batch_request_budget)
            .map_err(api_error_from_core)?;
        let signer = V103Signer::new(self.signature_backend());
        let operation = self
            .runtime
            .begin_operation()
            .map_err(api_error_from_core)?;
        let mut batch = operation
            .begin_catalog_series_batch(&plan)
            .map_err(api_error_from_core)?;
        let result = batch
            .execute_series_batch(
                &protocol,
                &device_protocol,
                self,
                &profile,
                &signer,
                timestamp,
            )
            .map_err(api_error_from_core)?;
        Self::data_json(&result.items)
    }
}

#[derive(Clone)]
struct FfiPlaybackProfile {
    profile: DeviceProfile,
    metadata: V103DeviceMetadata,
}

impl FfiPlaybackProfile {
    fn new(profile: DeviceProfile) -> Self {
        let metadata = playback_metadata(&profile);
        Self { profile, metadata }
    }
}

impl PlaybackProfile for FfiPlaybackProfile {
    fn with_playback_identity(&self, identity: &core_playback::PlaybackIdentity) -> Self {
        let mut profile = self.profile.clone();
        profile.device_id = identity.device_id().to_owned();
        profile.install_id = identity.install_id().to_owned();
        profile.cdid = identity.cdid().to_owned();
        profile.openudid = identity.open_udid().to_owned();
        profile.clientudid = identity.client_udid().to_owned();
        profile.klink_egdi = identity.egdi().to_owned();
        profile.ttreq.clear();
        let mut metadata = self.metadata.clone();
        metadata.device_id = identity.device_id().to_owned();
        metadata.install_id = identity.install_id().to_owned();
        metadata.cdid = identity.cdid().to_owned();
        metadata.open_udid = identity.open_udid().to_owned();
        metadata.client_udid = identity.client_udid().to_owned();
        metadata.egdi = identity.egdi().to_owned();
        metadata.guest_cookie.clear();
        Self { profile, metadata }
    }
}

impl V103PlaybackProfile for FfiPlaybackProfile {
    fn v103_device_metadata(&self) -> &V103DeviceMetadata {
        &self.metadata
    }

    fn core_signing_profile(&self) -> DeviceProfile {
        let mut profile = self.profile.clone();
        profile.device_id = self.metadata.device_id.clone();
        profile.install_id = self.metadata.install_id.clone();
        profile.cdid = self.metadata.cdid.clone();
        profile.openudid = self.metadata.open_udid.clone();
        profile.clientudid = self.metadata.client_udid.clone();
        profile.klink_egdi = self.metadata.egdi.clone();
        profile.store_region = self.metadata.store_region.clone();
        profile.store_region_src = self.metadata.store_region_src.clone();
        // Keep ttreq as the raw profile token; guest_cookie is a full Cookie header.
        profile
    }
}

fn playback_metadata(profile: &DeviceProfile) -> V103DeviceMetadata {
    let ttreq = profile.ttreq.trim();
    let guest_cookie = if ttreq.is_empty() {
        String::new()
    } else {
        format!(
            "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={ttreq}",
            profile.store_region, profile.store_region_src, profile.install_id
        )
    };
    V103DeviceMetadata {
        device_id: profile.device_id.clone(),
        install_id: profile.install_id.clone(),
        cdid: profile.cdid.clone(),
        open_udid: profile.openudid.clone(),
        client_udid: profile.clientudid.clone(),
        egdi: profile.klink_egdi.clone(),
        channel: profile.device.channel.clone(),
        resolution: profile.device.resolution.clone(),
        dpi: u32::try_from(profile.device.dpi).unwrap_or_default(),
        model: profile.device.model.clone(),
        brand: profile.device.brand.clone(),
        os_api: u32::try_from(profile.device.os_api).unwrap_or_default(),
        os_version: profile.device.os_version.clone(),
        build: profile.device.build.clone(),
        rom_version: profile.device.playback_rom_version(),
        store_region: profile.store_region.clone(),
        store_region_src: profile.store_region_src.clone(),
        guest_cookie,
    }
}

struct CencProxyRegistration {
    failures: Vec<Value>,
    registered_url_count: usize,
    selected_stream_armed: bool,
}

fn register_playback_cenc_keys(
    media_proxy: &crate::media_proxy::MediaProxyManager,
    streams: &[core_playback::PlaybackStream],
    selected_stream_url: Option<&str>,
) -> CencProxyRegistration {
    let mut failures = Vec::new();
    let mut registered_url_count = 0usize;
    let mut deferred_selected = None;

    for stream in streams {
        if !stream.protected {
            continue;
        }
        if is_cenc_manifest_stream(&stream.url, stream.hls, stream.dash) {
            failures.push(json!({
                "definition": stream.definition,
                "reason": "protected_container_not_supported_by_mp4_proxy"
            }));
            continue;
        }
        let derived = match stream.derive_content_key_diagnostic() {
            Ok(derived) => derived,
            Err(reason) => {
                failures.push(json!({
                    "definition": stream.definition,
                    "reason": reason,
                    "spade_a_chars": stream.key_material_encoded_len()
                }));
                continue;
            }
        };
        let key = match derived.aes128_key() {
            Ok(key) => key,
            Err(_) => {
                failures.push(json!({
                    "definition": stream.definition,
                    "reason": "derived_hex_len_not_32",
                    "derived_hex_chars": derived.hex_len()
                }));
                continue;
            }
        };
        let mut source_urls = vec![stream.url.clone()];
        if !stream.backup_url.is_empty() && stream.backup_url != stream.url {
            source_urls.push(stream.backup_url.clone());
        }
        if selected_stream_url == Some(stream.url.as_str()) {
            deferred_selected = Some((stream.definition.clone(), source_urls, key));
        } else {
            let expected_urls = source_urls.len();
            let registered = media_proxy.register_cenc_key(source_urls, key);
            registered_url_count = registered_url_count.saturating_add(registered);
            if registered != expected_urls {
                failures.push(json!({
                    "definition": stream.definition,
                    "reason": "proxy_key_registration_incomplete",
                    "expected_urls": expected_urls,
                    "registered_urls": registered
                }));
            }
        }
    }
    if let Some((definition, source_urls, key)) = deferred_selected {
        let expected_urls = source_urls.len();
        let registered = media_proxy.register_cenc_key(source_urls, key);
        registered_url_count = registered_url_count.saturating_add(registered);
        if registered != expected_urls {
            failures.push(json!({
                "definition": definition,
                "reason": "selected_proxy_key_registration_incomplete",
                "expected_urls": expected_urls,
                "registered_urls": registered
            }));
        }
    }

    let selected_stream_armed =
        selected_stream_url.is_some_and(|url| media_proxy.has_cenc_key_for_url(url));
    CencProxyRegistration {
        failures,
        registered_url_count,
        selected_stream_armed,
    }
}

fn is_cenc_manifest_stream(url: &str, hls: bool, dash: bool) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    hls || path.ends_with(".m3u8") || (dash && path.ends_with(".mpd"))
}

fn profile_identity_key(profile: &DeviceProfile) -> (String, String, String, String) {
    (
        profile.cdid.clone(),
        profile.device_id.clone(),
        profile.install_id.clone(),
        profile.clientudid.clone(),
    )
}

impl SeriesBatchDeviceLifecycleHost for Client {
    fn prepare_profile(
        &self,
        candidate: &DeviceProfile,
        now_ms: i64,
        action: &mut dyn FnMut(
            DeviceLifecycleAction,
            &DeviceProfile,
        ) -> Result<DeviceProfile, CoreError>,
    ) -> Result<DeviceProfile, CoreError> {
        candidate.validate()?;
        let _lifecycle = self
            .lock_lifecycle_transition()
            .map_err(|_| CoreError::new(ErrorCode::ConcurrencyLimit, "ffi.lifecycle.busy"))?;
        let mut active = lock_unpoison(&self.profile)
            .as_ref()
            .cloned()
            .unwrap_or_else(|| candidate.clone());
        active.validate()?;
        let was_registered = !active.device_id.is_empty() && !active.install_id.is_empty();

        if active.device_id.is_empty() || active.install_id.is_empty() {
            let before_register = active.clone();
            let registered = action(DeviceLifecycleAction::Register, &before_register)?;
            registered.validate()?;
            if registered.device_id.is_empty() || registered.install_id.is_empty() {
                return Err(CoreError::new(
                    ErrorCode::DeviceRegistration,
                    "ffi.lifecycle.registration_unregistered",
                ));
            }
            active = self.merge_lifecycle_profile_update(&before_register, &registered)?;
            active.validate()?;
            if active.device_id.is_empty() || active.install_id.is_empty() {
                return Err(CoreError::new(
                    ErrorCode::DeviceRegistration,
                    "ffi.lifecycle.registration_unregistered",
                ));
            }
            *lock_unpoison(&self.activated_identity) = None;
        }

        let recovery_identity = (active.device_id.clone(), active.install_id.clone());
        let just_recovered =
            lock_unpoison(&self.recently_recovered_identity).as_ref() == Some(&recovery_identity);
        let heartbeat_due = was_registered
            && !just_recovered
            && heartbeat_retry_is_due(
                now_ms,
                active.last_device_heartbeat_at,
                active.last_device_heartbeat_attempt_at,
                false,
            );
        if heartbeat_due {
            let mut attempted = active.clone();
            attempted.last_device_heartbeat_attempt_at = now_ms;
            active = self.merge_lifecycle_profile_update(&active, &attempted)?;
            let attempted = active.clone();
            match action(DeviceLifecycleAction::Heartbeat, &attempted) {
                Ok(mut refreshed) => {
                    refreshed.last_device_heartbeat_at = now_ms;
                    refreshed.last_device_heartbeat_attempt_at = now_ms;
                    refreshed.validate()?;
                    active = self.merge_lifecycle_profile_update(&attempted, &refreshed)?;
                }
                Err(error) if error.code() == ErrorCode::Canceled => return Err(error),
                Err(_) => {
                    let mut failed_attempt = attempted.clone();
                    failed_attempt.last_device_heartbeat_attempt_at = now_ms;
                    active = self.merge_lifecycle_profile_update(&attempted, &failed_attempt)?;
                }
            }
        }

        let identity = (active.device_id.clone(), active.install_id.clone());
        if lock_unpoison(&self.activated_identity).as_ref() != Some(&identity) {
            let before_activate = active.clone();
            let activated = action(DeviceLifecycleAction::Activate, &before_activate)?;
            activated.validate()?;
            active = self.merge_lifecycle_profile_update(&before_activate, &activated)?;
            *lock_unpoison(&self.activated_identity) =
                Some((active.device_id.clone(), active.install_id.clone()));
        }
        *lock_unpoison(&self.recently_recovered_identity) = None;
        self.last_active_check_ms
            .store(now_ms as u64, Ordering::Release);
        Ok(active)
    }

    fn merge_response_headers(
        &self,
        request_profile: &DeviceProfile,
        headers: &[(String, String)],
    ) -> Result<(), CoreError> {
        let mut guard = lock_unpoison(&self.profile);
        if self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::Canceled,
                "ffi.batch_cookie.client_closed",
            ));
        }
        let Some(current) = guard.as_mut() else {
            // Ignore stale cookies if the profile was reset while this read-only request was in flight.
            return Ok(());
        };
        if profile_identity_key(current) != profile_identity_key(request_profile) {
            // Do not merge cookies from a concurrently superseded identity.
            return Ok(());
        }
        merge_allowlisted_guest_cookies(current, headers)?;
        current.validate()?;
        Ok(())
    }

    fn recover_rejected_profile(
        &self,
        rejected: &DeviceProfile,
        fresh_candidate: &DeviceProfile,
        register: &mut dyn FnMut(&DeviceProfile) -> Result<DeviceProfile, CoreError>,
    ) -> Result<DeviceProfile, CoreError> {
        let _lifecycle = self
            .lock_lifecycle_transition()
            .map_err(|_| CoreError::new(ErrorCode::ConcurrencyLimit, "ffi.lifecycle.busy"))?;
        let current = {
            let profile = lock_unpoison(&self.profile);
            if self.closed.load(Ordering::Acquire) {
                return Err(CoreError::new(
                    ErrorCode::Canceled,
                    "ffi.lifecycle.client_closed",
                ));
            }
            profile
                .as_ref()
                .cloned()
                .unwrap_or_else(|| rejected.clone())
        };
        current.validate()?;
        if profile_identity_key(&current) != profile_identity_key(rejected) {
            if !current.device_id.is_empty() && !current.install_id.is_empty() {
                return Ok(current);
            }
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "ffi.lifecycle.recovery_generation_changed",
            ));
        }
        fresh_candidate.validate()?;
        let replacement = register(fresh_candidate)?;
        replacement.validate()?;
        if replacement.device_id.is_empty()
            || replacement.install_id.is_empty()
            || (replacement.device_id == rejected.device_id
                && replacement.install_id == rejected.install_id)
        {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "ffi.lifecycle.recovery_identity_unchanged",
            ));
        }
        {
            let mut profile = lock_unpoison(&self.profile);
            if self.closed.load(Ordering::Acquire) {
                return Err(CoreError::new(
                    ErrorCode::Canceled,
                    "ffi.lifecycle.client_closed",
                ));
            }
            *profile = Some(replacement.clone());
            *lock_unpoison(&self.activated_identity) = None;
            *lock_unpoison(&self.recently_recovered_identity) = Some((
                replacement.device_id.clone(),
                replacement.install_id.clone(),
            ));
        }
        self.playback_identity_cache.invalidate();
        self.last_active_check_ms.store(0, Ordering::Release);
        Ok(replacement)
    }
}

#[cfg(test)]
mod mobile_argument_tests {
    use super::*;

    #[test]
    fn dynamic_dash_fmp4_registers_cenc_key_but_mpd_manifest_does_not()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m4/dynamic_dash_response.json"
        ))?;
        let mut model = fixture
            .pointer("/data/1/video_model")
            .cloned()
            .ok_or("fixture video model missing")?;
        model["video_duration"] = json!("64.12");
        model["fallback_api"] = json!("https://vod.bytedanceapi.com/playback?token=synthetic");
        let rows = model
            .pointer_mut("/dynamic_video/dynamic_video_list")
            .and_then(Value::as_array_mut)
            .ok_or("dynamic video rows missing")?;
        let stream_row = rows.first_mut().ok_or("dynamic video row missing")?;
        stream_row["main_url"] = json!("https://media.example.invalid/dynamic.mp4?token=synthetic");
        let mut encrypt_info = stream_row
            .get("encrypt_info")
            .and_then(Value::as_object)
            .cloned()
            .ok_or("encrypt_info missing")?;
        encrypt_info.remove("encryption_method");
        stream_row["encrypt_info"] = Value::String(serde_json::to_string(&encrypt_info)?);
        rows.push(json!({
            "main_url":"https://media.example.invalid/broken.mp4",
            "video_meta":{"definition":"480p","codec_type":"h264","vtype":"dash"},
            "encrypt_info":{"encrypt":true,"encryption_method":"spade"}
        }));

        let body = serde_json::to_vec(&json!({"code":0,"data":model}))?;
        let parsed = core_playback::parse_v103_playback_response(&body, "video-m4-001")?;
        assert_eq!(parsed.duration_seconds, 64);
        assert_eq!(
            parsed.fallback_api,
            "https://vod.bytedanceapi.com/playback?token=synthetic"
        );
        assert_eq!(
            parsed.streams.len(),
            1,
            "malformed alternate poisoned a valid stream"
        );
        let stream = &parsed.streams[0];
        assert!(stream.protected);
        assert!(stream.dash);
        assert_eq!(
            stream.url,
            "https://media.example.invalid/dynamic.mp4?token=synthetic"
        );
        assert!(stream.key_material().is_some());
        assert!(!is_cenc_manifest_stream(
            &stream.url,
            stream.hls,
            stream.dash
        ));
        assert!(is_cenc_manifest_stream(
            "https://media.example.invalid/video.mpd?token=synthetic",
            false,
            true
        ));
        assert!(is_cenc_manifest_stream(
            "https://media.example.invalid/video.m3u8",
            false,
            true
        ));

        let playback = core_playback::build_playback(parsed.clone(), "video-m4-001", 0)?;
        let playback_streams = playback.streams;
        let playback_stream = playback_streams
            .first()
            .ok_or("normalized playback stream missing")?;
        assert!(playback_stream.protected);
        assert!(playback_stream.derive_content_key_diagnostic().is_ok());

        let manager = crate::media_proxy::MediaProxyManager::default();
        let registration =
            register_playback_cenc_keys(&manager, &playback_streams, Some(&playback_stream.url));
        assert!(registration.selected_stream_armed);
        assert_eq!(registration.registered_url_count, 1);
        assert!(registration.failures.is_empty());
        assert!(manager.has_cenc_key_for_url(&playback_stream.url));

        let mut manifest_stream = playback_stream.clone();
        manifest_stream.url = "https://media.example.invalid/video.mpd?token=synthetic".to_owned();
        manifest_stream.hls = false;
        manifest_stream.dash = true;
        let manifest_manager = crate::media_proxy::MediaProxyManager::default();
        let manifest_registration = register_playback_cenc_keys(
            &manifest_manager,
            &[manifest_stream],
            Some("https://media.example.invalid/video.mpd?token=synthetic"),
        );
        assert!(!manifest_registration.selected_stream_armed);
        assert!(
            !manifest_manager
                .has_cenc_key_for_url("https://media.example.invalid/video.mpd?token=synthetic")
        );
        assert!(manifest_registration.failures.iter().any(|failure| {
            failure.get("reason").and_then(Value::as_str)
                == Some("protected_container_not_supported_by_mp4_proxy")
        }));
        Ok(())
    }

    #[test]
    fn ffi_legacy_signer_signs_video_model_route_and_preserves_post_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let metadata = V103DeviceMetadata {
            device_id: "1234567890123456".to_owned(),
            install_id: "1234567890123456".to_owned(),
            cdid: "01234567-89ab-4cde-8fab-0123456789ab".to_owned(),
            open_udid: "0123456789abcdef".to_owned(),
            client_udid: "0123456789abcdef".to_owned(),
            egdi: "0123456789abcdef".to_owned(),
            brand: "Synthetic".to_owned(),
            model: "Model-X".to_owned(),
            channel: "demo".to_owned(),
            os_version: "17".to_owned(),
            os_api: 35,
            build: "BUILD.123".to_owned(),
            resolution: "2400*1080".to_owned(),
            dpi: 420,
            ..V103DeviceMetadata::default()
        };
        let signer = FfiV103LegacySigner {
            signer: V103Signer::new(CallbackSignatureBackend::with_builtin(
                None,
                std::sync::Arc::new(core_runtime::protocol::V103BuiltinSignatureBackend::new()),
            )),
        };
        let mut request = core_playback::PlaybackRequest::new(
            "POST",
            "https://api.example.invalid/novel/player/video_model/v1/?aid=8662&_rticket=1800000000000",
            core_playback::PlaybackSigningMode::PreSigned,
        );
        request.body = br#"{"video_id":"episode-3"}"#.to_vec();
        request.headers.insert(
            "Content-Type".to_owned(),
            "application/json; charset=UTF-8".to_owned(),
        );
        request
            .headers
            .insert("x-ss-stub".to_owned(), "synthetic-body-md5".to_owned());

        let signed = core_playback::V103LegacySigner::sign_legacy_playback(
            &signer,
            request,
            &metadata,
            1_800_000_000_000,
        )?;
        assert!(signed.url.contains("ts=1800000000"));
        assert!(signed.url.contains("_rticket=1800000000000"));
        assert_eq!(
            signed.signing,
            core_playback::PlaybackSigningMode::PreSigned
        );
        assert_eq!(
            signed.headers.get("Content-Type").map(String::as_str),
            Some("application/json; charset=UTF-8")
        );
        assert_eq!(
            signed.headers.get("x-ss-stub").map(String::as_str),
            Some("synthetic-body-md5")
        );
        assert!(
            signed
                .headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("x-gorgon")),
            "builtin Legacy signature headers should be attached"
        );
        Ok(())
    }

    #[test]
    fn wrappers_accept_the_documented_camel_case_argument_keys() {
        let args = json!({
            "seriesIDsJSON": "[\"1001\",\"1002\"]",
            "optionsJSON": "{\"query\":\"drama\"}",
            "seriesID": "1001",
            "episodeID": "1002",
            "userID": "42",
            "albumID": "88",
            "categoryID": "68",
            "filtersJSON": "{\"genre\":\"1\"}",
            "selectionsJSON": "{\"genre\":\"1\"}",
            "cellID": "9",
            "startMS": 1234,
            "pageSize": 20
        });

        assert_eq!(
            Client::required_string(&args, "series_ids_json")
                .ok()
                .as_deref(),
            Some("[\"1001\",\"1002\"]")
        );
        assert_eq!(
            Client::required_string(&args, "options_json")
                .ok()
                .as_deref(),
            Some("{\"query\":\"drama\"}")
        );
        assert_eq!(
            Client::required_string(&args, "series_id").ok().as_deref(),
            Some("1001")
        );
        assert_eq!(
            Client::required_string(&args, "episode_id").ok().as_deref(),
            Some("1002")
        );
        assert_eq!(
            Client::required_string(&args, "user_id").ok().as_deref(),
            Some("42")
        );
        assert_eq!(
            Client::required_string(&args, "album_id").ok().as_deref(),
            Some("88")
        );
        assert_eq!(
            Client::required_string(&args, "category_id")
                .ok()
                .as_deref(),
            Some("68")
        );
        assert_eq!(
            Client::required_string(&args, "filters_json")
                .ok()
                .as_deref(),
            Some("{\"genre\":\"1\"}")
        );
        assert_eq!(
            Client::required_string(&args, "selections_json")
                .ok()
                .as_deref(),
            Some("{\"genre\":\"1\"}")
        );
        assert_eq!(
            Client::required_string(&args, "cell_id").ok().as_deref(),
            Some("9")
        );
        assert_eq!(
            Client::argument(&args, "start_ms").and_then(Value::as_i64),
            Some(1234)
        );
        assert_eq!(
            Client::argument(&args, "page_size").and_then(Value::as_i64),
            Some(20)
        );
    }

    #[test]
    fn ffi_uses_shared_go_compatible_guest_cookie_merger() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut profile: DeviceProfile = serde_json::from_str(include_str!(
            "../../../fixtures/m3/registered_device_profile.json"
        ))?;
        profile.ttreq = "old-value".to_owned();
        merge_allowlisted_guest_cookies(
            &mut profile,
            &[
                (
                    "Set-Cookie".to_owned(),
                    "TtReQ=\"new-value\"; Path=/".to_owned(),
                ),
                ("set-cookie".to_owned(), "ttreq=; Path=/".to_owned()),
                (
                    "SET-COOKIE".to_owned(),
                    format!("ttreq={}", "x".repeat(4097)),
                ),
                (
                    "Set-Cookie".to_owned(),
                    "store-region=US; Path=/".to_owned(),
                ),
            ],
        )?;
        assert_eq!(profile.ttreq, "new-value");
        assert_eq!(profile.store_region, "US");
        Ok(())
    }

    #[test]
    fn series_batch_first_registration_does_not_immediately_send_heartbeat()
    -> Result<(), Box<dyn std::error::Error>> {
        let device = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = crate::invoke_create(device, "")?;
        let handle = created["handle"].as_u64().ok_or("missing client handle")?;
        let client = crate::lookup_client(handle)?;
        let candidate = client.profile_snapshot()?;
        let mut heartbeat_calls = 0usize;
        let mut register_calls = 0usize;
        let mut activate_calls = 0usize;
        let mut action = |kind: DeviceLifecycleAction, profile: &DeviceProfile| {
            let mut next = profile.clone();
            match kind {
                DeviceLifecycleAction::Register => {
                    register_calls += 1;
                    next.device_id = "registered-device".to_owned();
                    next.install_id = "registered-install".to_owned();
                    next.registered_at = GoTime::parse("2026-12-10T00:00:00Z")
                        .map_err(|_| CoreError::new(ErrorCode::DeviceRegistration, "test.time"))?;
                }
                DeviceLifecycleAction::Heartbeat => {
                    heartbeat_calls += 1;
                    next.last_device_heartbeat_at = 1_797_000_000_000;
                }
                DeviceLifecycleAction::Activate => {
                    activate_calls += 1;
                }
            }
            Ok(next)
        };
        let active = SeriesBatchDeviceLifecycleHost::prepare_profile(
            &*client,
            &candidate,
            1_797_000_000_000,
            &mut action,
        )?;
        assert!(!active.device_id.is_empty());
        assert_eq!(register_calls, 1);
        assert_eq!(activate_calls, 1);
        assert_eq!(heartbeat_calls, 0);
        let _ = crate::invoke_close(handle, 1_000);
        Ok(())
    }

    #[test]
    fn concurrent_rejected_profile_recovery_registers_once_for_shared_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let device = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = crate::invoke_create(device, "")?;
        let handle = created["handle"].as_u64().ok_or("missing client handle")?;
        let client = crate::lookup_client(handle)?;
        let mut rejected = client.profile_snapshot()?;
        rejected.device_id = "rejected-device".to_owned();
        rejected.install_id = "rejected-install".to_owned();
        rejected.registered_at = GoTime::parse("2026-12-09T00:00:00Z")?;
        *lock_unpoison(&client.profile) = Some(rejected.clone());
        let candidate = crate::new_anonymous_profile(rejected.device.clone())?;
        let registration_calls = Arc::new(AtomicUsize::new(0));
        let (registration_started_tx, registration_started_rx) = mpsc::channel();

        let client_a = Arc::clone(&client);
        let rejected_a = rejected.clone();
        let candidate_a = candidate.clone();
        let calls_a = Arc::clone(&registration_calls);
        let first = std::thread::spawn(move || {
            let mut register = |fresh: &DeviceProfile| {
                calls_a.fetch_add(1, Ordering::SeqCst);
                let _ = registration_started_tx.send(());
                std::thread::sleep(Duration::from_millis(40));
                let mut replacement = fresh.clone();
                replacement.device_id = "replacement-device".to_owned();
                replacement.install_id = "replacement-install".to_owned();
                replacement.registered_at = GoTime::parse("2026-12-10T00:00:00Z")
                    .map_err(|_| CoreError::new(ErrorCode::DeviceRegistration, "test.time"))?;
                Ok(replacement)
            };
            SeriesBatchDeviceLifecycleHost::recover_rejected_profile(
                &*client_a,
                &rejected_a,
                &candidate_a,
                &mut register,
            )
        });
        registration_started_rx.recv_timeout(Duration::from_secs(1))?;

        let client_b = Arc::clone(&client);
        let rejected_b = rejected.clone();
        let candidate_b = candidate.clone();
        let calls_b = Arc::clone(&registration_calls);
        let second = std::thread::spawn(move || {
            let mut register = |fresh: &DeviceProfile| {
                calls_b.fetch_add(1, Ordering::SeqCst);
                let mut replacement = fresh.clone();
                replacement.device_id = "duplicate-device".to_owned();
                replacement.install_id = "duplicate-install".to_owned();
                replacement.registered_at = GoTime::parse("2026-12-10T00:00:00Z")
                    .map_err(|_| CoreError::new(ErrorCode::DeviceRegistration, "test.time"))?;
                Ok(replacement)
            };
            SeriesBatchDeviceLifecycleHost::recover_rejected_profile(
                &*client_b,
                &rejected_b,
                &candidate_b,
                &mut register,
            )
        });

        let first_result = first
            .join()
            .map_err(|_| std::io::Error::other("first recovery thread panicked"))??;
        let second_result = second
            .join()
            .map_err(|_| std::io::Error::other("second recovery thread panicked"))??;
        assert_eq!(first_result.device_id, "replacement-device");
        assert_eq!(second_result.device_id, "replacement-device");
        assert_eq!(registration_calls.load(Ordering::SeqCst), 1);
        let _ = crate::invoke_close(handle, 1_000);
        Ok(())
    }

    #[test]
    fn request_nonce_stays_within_signed_catalog_query_range() {
        assert_eq!(bounded_request_nonce(0), 0);
        assert_eq!(bounded_request_nonce(i32::MAX as u32), i32::MAX as u32);
        assert_eq!(bounded_request_nonce(0x8000_0000), 0);
        assert_eq!(bounded_request_nonce(u32::MAX), i32::MAX as u32);
    }

    #[test]
    fn concurrent_stale_profile_commits_do_not_erase_new_guest_cookie()
    -> Result<(), Box<dyn std::error::Error>> {
        let device = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = crate::invoke_create(device, "")?;
        let handle = created["handle"].as_u64().ok_or("missing client handle")?;
        let client = crate::lookup_client(handle)?;
        let mut initial = client.profile_snapshot()?;
        initial.ttreq = "old-cookie".to_owned();
        *lock_unpoison(&client.profile) = Some(initial.clone());

        let mut request_a_snapshot = initial.clone();
        let mut request_b_snapshot = initial.clone();
        let response_a = HttpResponse {
            status: 200,
            final_url: "https://api.example.invalid/catalog".to_owned(),
            headers: vec![(
                "Set-Cookie".to_owned(),
                "ttreq=new-cookie; Path=/".to_owned(),
            )],
            body: Vec::new(),
        };
        let response_b = HttpResponse {
            status: 200,
            final_url: "https://api.example.invalid/catalog".to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        client.commit_response_profile(&mut request_a_snapshot, &response_a)?;
        client.commit_response_profile(&mut request_b_snapshot, &response_b)?;

        assert_eq!(client.profile_snapshot()?.ttreq, "new-cookie");
        let _ = crate::invoke_close(handle, 1_000);
        Ok(())
    }

    #[test]
    fn lifecycle_writeback_preserves_concurrent_guest_cookie_updates()
    -> Result<(), Box<dyn std::error::Error>> {
        let device = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = crate::invoke_create(device, "")?;
        let handle = created["handle"].as_u64().ok_or("missing client handle")?;
        let client = crate::lookup_client(handle)?;

        let mut baseline = client.profile_snapshot()?;
        baseline.ttreq = "baseline-cookie".to_owned();
        baseline.store_region = "baseline-region".to_owned();
        *lock_unpoison(&client.profile) = Some(baseline.clone());

        // This simulates a normal request committing a newer Set-Cookie while a
        // heartbeat/activation request is still in flight on the old snapshot.
        let mut concurrent = baseline.clone();
        concurrent.ttreq = "newer-request-cookie".to_owned();
        *lock_unpoison(&client.profile) = Some(concurrent);

        let mut lifecycle_response = baseline.clone();
        lifecycle_response.ttreq = "stale-heartbeat-cookie".to_owned();
        lifecycle_response.store_region = "new-region".to_owned();
        lifecycle_response.last_device_heartbeat_at = 1_797_000_000_000;
        let merged = client.merge_lifecycle_profile_update(&baseline, &lifecycle_response)?;

        assert_eq!(merged.ttreq, "newer-request-cookie");
        assert_eq!(merged.store_region, "new-region");
        assert_eq!(merged.last_device_heartbeat_at, 1_797_000_000_000);
        crate::invoke_close(handle, 1_000)?;
        Ok(())
    }

    #[test]
    fn lifecycle_writeback_does_not_resurrect_profile_after_close()
    -> Result<(), Box<dyn std::error::Error>> {
        let device = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = crate::invoke_create(device, "")?;
        let handle = created["handle"].as_u64().ok_or("missing client handle")?;
        let client = crate::lookup_client(handle)?;
        let baseline = client.profile_snapshot()?;
        let updated = baseline.clone();

        crate::invoke_close(handle, 1_000)?;
        assert!(client.closed.load(Ordering::Acquire));
        assert!(lock_unpoison(&client.profile).is_none());

        let error = client
            .merge_lifecycle_profile_update(&baseline, &updated)
            .err()
            .ok_or("lifecycle writeback unexpectedly succeeded after close")?;
        assert_eq!(error.code(), ErrorCode::Canceled);
        assert!(lock_unpoison(&client.profile).is_none());
        Ok(())
    }

    #[test]
    fn profile_identity_compare_key_changes_when_registered_identity_changes() {
        let original = DeviceProfile {
            cdid: "cdid-a".to_owned(),
            device_id: "device-a".to_owned(),
            install_id: "install-a".to_owned(),
            clientudid: "client-a".to_owned(),
            ..DeviceProfile::default()
        };

        let mut replacement = original.clone();
        replacement.install_id = "install-b".to_owned();
        assert_ne!(
            profile_identity_key(&original),
            profile_identity_key(&replacement)
        );
        assert_eq!(
            profile_identity_key(&original),
            profile_identity_key(&original.clone())
        );
    }

    #[test]
    fn cross_platform_services_validate_inputs_and_bound_half_open_probe()
    -> Result<(), Box<dyn std::error::Error>> {
        let device = r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#;
        let created = crate::invoke_create(device, "")?;
        let handle = created["handle"].as_u64().ok_or("missing client handle")?;

        assert!(
            crate::invoke_call(
                handle,
                "SelectCdnEndpoint",
                r#"{"candidates":[{"url":"https://cdn.example.test/v.mp4","expires_at_ms":"100"}]}"#
            )
            .is_err()
        );
        assert!(
            crate::invoke_call(
                handle,
                "SelectCdnEndpoint",
                r#"{"candidates":[{"url":"https://cdn.example.test/v.mp4","circuit_open_until_ms":-1}]}"#
            )
            .is_err()
        );
        assert!(
            crate::invoke_call(
                handle,
                "Plan1080pPrewarm",
                r#"{"enabled":true,"low_power":"true","candidates":[]}"#
            )
            .is_err()
        );
        assert!(
            crate::invoke_call(
                handle,
                "Plan1080pPrewarm",
                r#"{"enabled":true,"max_items":-5,"candidates":[]}"#
            )
            .is_err()
        );

        let too_many_addresses = (0..33).map(|_| "203.0.113.1").collect::<Vec<_>>();
        let bad_cdn = json!({"candidates": [{
            "url": "https://cdn.example.test/v.mp4",
            "resolved_addresses": too_many_addresses
        }]})
        .to_string();
        assert!(crate::invoke_call(handle, "SelectCdnEndpoint", &bad_cdn).is_err());

        let suggestions = crate::invoke_call(
            handle,
            "MergeSearchSuggestions",
            r#"{"primary":[{"text":" Star Light ","score":4}],"secondary":[{"text":"star light","score":8}],"limit":20}"#,
        )?;
        assert_eq!(suggestions["suggestions"].as_array().map(Vec::len), Some(1));

        let filtered = crate::invoke_call(
            handle,
            "FilterForYouFeed",
            r#"{"items":[{"id":"a"},{"id":"b"},{"id":"b"}],"seen_ids":[" a "],"limit":20,"max_seen_ids":20}"#,
        )?;
        assert_eq!(filtered["items"].as_array().map(Vec::len), Some(1));

        let selected = crate::invoke_call(
            handle,
            "SelectCdnEndpoint",
            r#"{"candidates":[{"url":"https://cdn.example.test/v.mp4","latency_ms":12}]}"#,
        )?;
        assert_eq!(
            selected["selected"]["url"].as_str(),
            Some("https://cdn.example.test/v.mp4")
        );

        let prewarm = crate::invoke_call(
            handle,
            "Plan1080pPrewarm",
            r#"{"enabled":true,"wifi_only":true,"on_wifi":true,"metered":false,"low_power":false,"app_foreground":true,"candidates":[{"episode_id":" ep1 ","url_1080p":"https://cdn.example.test/ep1.mp4","estimated_bytes":1024,"cached":false}]}"#,
        )?;
        assert_eq!(prewarm["items"].as_array().map(Vec::len), Some(1));

        let danmaku = crate::invoke_call(
            handle,
            "MergeDanmakuPool",
            r#"{"series_id":"s1","episode_id":"ep1","now_ms":100000,"max_age_ms":1000000,"local":[{"id":" ","series_id":"s1","episode_id":"ep1","text":" Hello ","offset_ms":12,"created_at_ms":95000,"likes":1,"device_id":" phone "}]}"#,
        )?;
        assert_eq!(danmaku["items"].as_array().map(Vec::len), Some(1));

        for ts in [1_000_u64, 2_000, 3_000] {
            let args = json!({"source_id": "source-a", "success": false, "now_ms": ts}).to_string();
            let _ = crate::invoke_call(handle, "RecordSearchSourceResult", &args)?;
        }
        let blocked = crate::invoke_call(
            handle,
            "PlanDualSourceSearch",
            r#"{"prefix":"spring","now_ms":10000,"sources":[{"id":"source-a","timeout_ms":1000},{"id":"source-b","timeout_ms":1000}]}"#,
        )?;
        assert_eq!(
            blocked["eligible_sources"].as_array().map(Vec::len),
            Some(1)
        );

        let probe = crate::invoke_call(
            handle,
            "PlanDualSourceSearch",
            r#"{"prefix":"spring","now_ms":33000,"sources":[{"id":"source-a","timeout_ms":1000},{"id":"source-b","timeout_ms":1000}]}"#,
        )?;
        assert_eq!(probe["eligible_sources"].as_array().map(Vec::len), Some(2));
        let during_probe = crate::invoke_call(
            handle,
            "PlanDualSourceSearch",
            r#"{"prefix":"spring","now_ms":33500,"sources":[{"id":"source-a","timeout_ms":1000},{"id":"source-b","timeout_ms":1000}]}"#,
        )?;
        assert_eq!(
            during_probe["eligible_sources"].as_array().map(Vec::len),
            Some(1)
        );
        let after_lease = crate::invoke_call(
            handle,
            "PlanDualSourceSearch",
            r#"{"prefix":"spring","now_ms":34000,"sources":[{"id":"source-a","timeout_ms":1000},{"id":"source-b","timeout_ms":1000}]}"#,
        )?;
        assert_eq!(
            after_lease["eligible_sources"].as_array().map(Vec::len),
            Some(2)
        );

        crate::invoke_close(handle, 1_000)?;
        Ok(())
    }
}

#[cfg(test)]
mod heartbeat_retry_regressions {
    use super::{HEARTBEAT_RETRY_COOLDOWN_MS, heartbeat_retry_is_due};

    #[test]
    fn failed_heartbeat_is_cooled_down_but_force_bypasses_it() {
        let last_attempt = 1_800_000_000_000_i64;
        assert!(!heartbeat_retry_is_due(
            last_attempt + 30_000,
            0,
            last_attempt,
            false
        ));
        assert!(heartbeat_retry_is_due(
            last_attempt + HEARTBEAT_RETRY_COOLDOWN_MS,
            0,
            last_attempt,
            false
        ));
        assert!(heartbeat_retry_is_due(
            last_attempt + 30_000,
            0,
            last_attempt,
            true
        ));
        assert!(!heartbeat_retry_is_due(
            last_attempt + HEARTBEAT_RETRY_COOLDOWN_MS,
            last_attempt + HEARTBEAT_RETRY_COOLDOWN_MS - 1,
            last_attempt,
            false
        ));
    }
}
