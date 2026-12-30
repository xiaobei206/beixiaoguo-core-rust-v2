//! Narrow C-ABI boundary and mobile lifecycle facade.
//!
//! Construction is local and inert. Production networking is handled by the Rust
//! Reqwest transport; callback adapters remain test-only compatibility scaffolding.

#![deny(unsafe_code)]

pub mod ffi;

#[cfg(test)]
#[allow(unsafe_code)]
pub(crate) mod host;
#[cfg(test)]
pub(crate) const HOST_CALLBACKS_ABI_VERSION: u32 = crate::host::HOST_CALLBACKS_ABI_VERSION;

#[cfg(test)]
pub use host::{BxgHostCallbacks, BxgHostJsonCallback, BxgHostVoidCallback};

mod client_ops;
mod media_proxy;

pub mod verify;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(test)]
use crate::host::{CallbackHost, CallbackRoundTripper};
use core_runtime::native_http::NativeHttpConfig;
#[cfg(not(test))]
use core_runtime::native_http::NativeHttpTransport;

#[cfg(test)]
pub(crate) type ClientTransport = CallbackRoundTripper;
#[cfg(not(test))]
pub(crate) type ClientTransport = NativeHttpTransport;
use core_model::{CoreConfig, CoreError, DeviceDescriptor, DeviceProfile, GoTime};
use core_playback::{CancellationToken as PlaybackCancellationToken, PlaybackIdentityCache};
use core_runtime::{CoreRuntime, RuntimeLimits};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const ABI_VERSION: u32 = 2;
const MAX_INPUT_BYTES: usize = 64 * 1024;
const MAX_OPERATION_INPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_TIMEOUT_MS: u64 = 300_000;
const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MAX_MANIFEST_ASSETS: usize = 8;
const MAX_ASSET_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const PUBLIC_OPERATIONS: &[&str] = &[
    "SearchCatalog",
    "SearchCatalogWithOptions",
    "SearchSuggestions",
    "PlanDualSourceSearch",
    "RecordSearchSourceResult",
    "MergeSearchSuggestions",
    "FilterForYouFeed",
    "SelectCdnEndpoint",
    "Plan1080pPrewarm",
    "MergeDanmakuPool",
    "SearchCues",
    "HotSearch",
    "SeriesBatch",
    "SeriesRecommendations",
    "SeriesSeasons",
    "ShortRank",
    "NewReleases",
    "Person",
    "PersonWorks",
    "ShortFilterPanel",
    "ShortFilter",
    "CatalogCategories",
    "CatalogCategoryLanding",
    "DiscoverCatalog",
    "CatalogRankGroups",
    "CatalogRankRows",
    "GetSeriesDetail",
    "ListDanmaku",
    "CatalogAlbum",
    "EnsureActiveDevice",
    "ResolvePlayback",
    "ResetProfile",
    "ReplaceDeviceProfile",
    "ProfileJSON",
    "SetOperationTimeoutMillis",
    "Cancel",
    "CancelPlayback",
    "ResetNetworkPool",
    "Close",
    "StartMediaProxy",
    "StopMediaProxy",
    "GetMediaProxyStatus",
    "SetMediaProxyCacheLimit",
    "SetMediaProxyStreamLimit",
    "RegisterMediaProxyStream",
    "UnregisterMediaProxyStream",
    "ValidateUpdateManifest",
    "VerifyUpdateAsset",
];

#[derive(Clone, Debug)]
pub(crate) struct ApiError {
    code: String,
    message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_owned(),
            message: message.to_owned(),
        }
    }
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

thread_local! {
    // Host callbacks are invoked synchronously on the operation thread. Tracking
    // lifecycle locks per thread rejects recursive same-client entry while letting
    // unrelated callers wait for the in-flight transition.
    static ACTIVE_LIFECYCLE_LOCKS: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
}

struct LifecycleTransitionGuard<'a> {
    client_key: usize,
    guard: Option<MutexGuard<'a, ()>>,
}

impl Drop for LifecycleTransitionGuard<'_> {
    fn drop(&mut self) {
        // Release the mutex before clearing the recursion marker. No host callback
        // runs between these operations.
        drop(self.guard.take());
        ACTIVE_LIFECYCLE_LOCKS.with(|active| {
            active.borrow_mut().remove(&self.client_key);
        });
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
struct ClientConfig {
    max_concurrent_operations: usize,
    max_concurrent_requests: usize,
    connect_timeout_ms: u64,
    request_timeout_ms: u64,
    proxy_url: Option<String>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            max_concurrent_operations: 64,
            max_concurrent_requests: 64,
            connect_timeout_ms: 5_000,
            request_timeout_ms: DEFAULT_TIMEOUT_MS,
            proxy_url: None,
        }
    }
}

fn normalize_concurrency(value: usize, default: usize) -> usize {
    if value == 0 {
        default
    } else {
        value.clamp(1, 64)
    }
}

fn normalize_timeout_ms(value: u64, default: u64, min: u64, max: u64) -> u64 {
    if value == 0 {
        default
    } else {
        value.clamp(min, max)
    }
}

struct Client {
    device: DeviceDescriptor,
    profile: Mutex<Option<DeviceProfile>>,
    runtime: CoreRuntime<ClientTransport>,
    transport: Arc<ClientTransport>,
    #[cfg(test)]
    host: Option<Arc<CallbackHost>>,
    builtin_signer: Arc<core_runtime::protocol::V103BuiltinSignatureBackend>,
    media_proxy: media_proxy::MediaProxyManager,
    timeout_ms: Arc<AtomicU64>,
    lifecycle_lock: Mutex<()>,
    activated_identity: Mutex<Option<(String, String)>>,
    recently_recovered_identity: Mutex<Option<(String, String)>>,
    playback_identity_cache: PlaybackIdentityCache,
    active_playback: Mutex<HashMap<u64, PlaybackCancellationToken>>,
    playback_active_requests: Arc<AtomicUsize>,
    next_playback_operation_id: AtomicU64,
    source_circuit_breakers: Mutex<HashMap<String, core_runtime::services::SourceCircuitBreaker>>,
    last_active_check_ms: AtomicU64,
    closed: AtomicBool,
    call_gate: ClientCallGate,
    #[cfg(test)]
    test_dispatch_hook: Mutex<Option<TestDispatchHook>>,
}

#[derive(Default)]
struct CallAdmissionState {
    closing: bool,
    active_calls: usize,
}

#[derive(Default)]
struct ClientCallGate {
    state: Mutex<CallAdmissionState>,
    drained: Condvar,
}

struct ClientCallLease<'a> {
    gate: &'a ClientCallGate,
}

impl ClientCallGate {
    fn enter(&self) -> ApiResult<ClientCallLease<'_>> {
        let mut state = lock_unpoison(&self.state);
        if state.closing {
            return Err(ApiError::new("closed", "Client is closed."));
        }
        state.active_calls = state
            .active_calls
            .checked_add(1)
            .ok_or_else(|| ApiError::new("concurrency_limit", "Client call count is exhausted."))?;
        Ok(ClientCallLease { gate: self })
    }

    fn stop_admission(&self) {
        let mut state = lock_unpoison(&self.state);
        state.closing = true;
        if state.active_calls == 0 {
            self.drained.notify_all();
        }
    }

    fn wait_for_drain(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock_unpoison(&self.state);
        while state.active_calls != 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(now);
            match self.drained.wait_timeout(state, remaining) {
                Ok((next, result)) => {
                    state = next;
                    if result.timed_out() && state.active_calls != 0 {
                        return false;
                    }
                }
                Err(poisoned) => {
                    let (next, _) = poisoned.into_inner();
                    state = next;
                }
            }
        }
        true
    }

    #[cfg(test)]
    fn is_closing(&self) -> bool {
        lock_unpoison(&self.state).closing
    }
}

impl Drop for ClientCallLease<'_> {
    fn drop(&mut self) {
        let mut state = lock_unpoison(&self.gate.state);
        state.active_calls = state.active_calls.saturating_sub(1);
        if state.active_calls == 0 {
            self.gate.drained.notify_all();
        }
    }
}

#[cfg(test)]
type TestDispatchHook = Arc<dyn Fn(&str) + Send + Sync>;

struct PlaybackCancellationGuard<'a> {
    registry: &'a Mutex<HashMap<u64, PlaybackCancellationToken>>,
    operation_id: u64,
}

impl Drop for PlaybackCancellationGuard<'_> {
    fn drop(&mut self) {
        lock_unpoison(self.registry).remove(&self.operation_id);
    }
}

impl Client {
    fn register_playback_cancellation(
        &self,
        cancellation: PlaybackCancellationToken,
    ) -> ApiResult<PlaybackCancellationGuard<'_>> {
        // Use a compare-exchange loop instead of AtomicU64::fetch_update. The latter
        // is deprecated by newer toolchains, while try_update exceeds this crate's
        // Rust 1.85 MSRV.
        let mut current = self.next_playback_operation_id.load(Ordering::Acquire);
        let operation_id = loop {
            if current == 0 {
                return Err(ApiError::new(
                    "operation_id_exhausted",
                    "No additional playback operation identifiers can be allocated.",
                ));
            }
            let Some(next) = current.checked_add(1) else {
                return Err(ApiError::new(
                    "operation_id_exhausted",
                    "No additional playback operation identifiers can be allocated.",
                ));
            };
            match self.next_playback_operation_id.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break current,
                Err(actual) => current = actual,
            }
        };
        {
            let mut active = lock_unpoison(&self.active_playback);
            if active.contains_key(&operation_id) {
                return Err(ApiError::new(
                    "operation_id_collision",
                    "A playback operation identifier was already active.",
                ));
            }
            active.insert(operation_id, cancellation);
        }
        Ok(PlaybackCancellationGuard {
            registry: &self.active_playback,
            operation_id,
        })
    }

    fn lock_lifecycle_transition(&self) -> ApiResult<LifecycleTransitionGuard<'_>> {
        let client_key = &self.lifecycle_lock as *const Mutex<()> as usize;
        let reentrant = ACTIVE_LIFECYCLE_LOCKS.with(|active| active.borrow().contains(&client_key));
        if reentrant {
            return Err(ApiError::new(
                "concurrency_limit",
                "Synchronous same-client lifecycle callback re-entry is rejected.",
            ));
        }

        // Independent operations serialize here. They re-check lifecycle state
        // after acquiring the mutex rather than failing on incidental contention.
        let guard = lock_unpoison(&self.lifecycle_lock);
        ACTIVE_LIFECYCLE_LOCKS.with(|active| {
            active.borrow_mut().insert(client_key);
        });
        Ok(LifecycleTransitionGuard {
            client_key,
            guard: Some(guard),
        })
    }

    fn cancel_active_playback(&self) {
        let active = lock_unpoison(&self.active_playback)
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for cancellation in active {
            cancellation.cancel();
        }
    }

    fn profile_json(&self) -> ApiResult<String> {
        let profile = self.profile_snapshot()?;
        serde_json::to_string(&profile)
            .map_err(|_| ApiError::new("serialization_error", "Profile serialization failed."))
    }

    fn dispatch(&self, operation: &str, args: Value) -> ApiResult<Value> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ApiError::new("closed", "Client is closed."));
        }

        #[cfg(test)]
        if let Some(hook) = lock_unpoison(&self.test_dispatch_hook).clone() {
            hook(operation);
        }

        if let Some(result) = self.dispatch_typed(operation, &args) {
            return result;
        }

        match operation {
            "ProfileJSON" => Ok(Value::String(self.profile_json()?)),
            "SetOperationTimeoutMillis" => {
                let value = args
                    .get("milliseconds")
                    .and_then(Value::as_i64)
                    .filter(|value| (1_000..=MAX_TIMEOUT_MS as i64).contains(value))
                    .ok_or_else(|| {
                        ApiError::new(
                            "invalid_argument",
                            "Operation timeout must be between 1000 and 300000 milliseconds.",
                        )
                    })?;
                self.runtime
                    .set_request_timeout_ms(value as u64)
                    .map_err(api_error_from_core)?;
                self.timeout_ms.store(value as u64, Ordering::Release);
                Ok(Value::String(String::new()))
            }
            "Cancel" => {
                self.cancel_active_playback();
                self.runtime.runtime().cancel_all();
                self.runtime.runtime().cancel_prefetch();
                #[cfg(test)]
                if let Some(host) = &self.host {
                    host.cancel_all();
                }
                Ok(Value::String(String::new()))
            }
            "CancelPlayback" => {
                // Playback generation changes must not disconnect unrelated catalog
                // requests (notably video_detail on the same client).
                self.cancel_active_playback();
                Ok(Value::String(String::new()))
            }
            "ResetNetworkPool" => {
                #[cfg(test)]
                self.transport
                    .reset_native_pool()
                    .map_err(api_error_from_core)?;
                #[cfg(not(test))]
                self.transport.reset_pool().map_err(api_error_from_core)?;
                Ok(Value::String(String::new()))
            }
            "ResetProfile" => {
                let _lifecycle = self.lock_lifecycle_transition()?;
                self.cancel_active_playback();
                self.runtime.runtime().cancel_all();
                self.runtime.runtime().cancel_prefetch();
                #[cfg(test)]
                if let Some(host) = &self.host {
                    host.cancel_all();
                }
                *lock_unpoison(&self.profile) = None;
                *lock_unpoison(&self.activated_identity) = None;
                *lock_unpoison(&self.recently_recovered_identity) = None;
                self.playback_identity_cache.invalidate();
                self.last_active_check_ms.store(0, Ordering::Release);
                Ok(Value::String(String::new()))
            }
            "ReplaceDeviceProfile" => Ok(Value::String(self.replace_profile_candidate()?)),
            "GetRuntimeDiagnostics" => {
                let stats = self.runtime.runtime().stats();
                Ok(json!({
                    "abi_version": ABI_VERSION,
                    "closed": stats.closed,
                    "active_operations": stats.active_operations,
                    "max_concurrent_operations": stats.max_concurrent_operations,
                    "cache_entries": stats.cache.entries,
                    "cache_bytes": stats.cache.bytes,
                    "prefetch_queued": stats.prefetch.queued,
                    "prefetch_in_flight": stats.prefetch.in_flight,
                    "operation_timeout_ms": self.timeout_ms.load(Ordering::Acquire)
                }))
            }
            "ValidateUpdateManifest" => {
                let source = args
                    .get("manifest_json")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::new(
                            "invalid_update_manifest",
                            "manifest_json must be a JSON string.",
                        )
                    })?;
                let manifest = validate_update_manifest(source)?;
                Ok(json!({
                    "valid": true,
                    "schema_version": manifest.schema_version,
                    "core_version": manifest.core_version,
                    "minimum_abi_version": manifest.minimum_abi_version,
                    "maximum_abi_version": manifest.maximum_abi_version,
                    "asset_count": manifest.assets.len()
                }))
            }
            "VerifyUpdateAsset" => {
                let source = args
                    .get("manifest_json")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::new(
                            "invalid_update_asset",
                            "manifest_json must be a JSON string.",
                        )
                    })?;
                let platform = args
                    .get("platform")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::new("invalid_update_asset", "platform must be a string.")
                    })?;
                let architecture = args
                    .get("architecture")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::new("invalid_update_asset", "architecture must be a string.")
                    })?;
                let actual_sha256 = args
                    .get("actual_sha256")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ApiError::new("invalid_update_asset", "actual_sha256 must be a string.")
                    })?;
                let actual_size_bytes = args
                    .get("actual_size_bytes")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| {
                        ApiError::new(
                            "invalid_update_asset",
                            "actual_size_bytes must be an unsigned integer.",
                        )
                    })?;
                let actual_core_version = args
                    .get("actual_core_version")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                    ApiError::new(
                        "invalid_update_asset",
                        "actual_core_version must be a string.",
                    )
                })?;
                let actual_abi_version = args
                    .get("actual_abi_version")
                    .and_then(Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or_else(|| {
                        ApiError::new("invalid_update_asset", "actual_abi_version must fit u32.")
                    })?;
                verify_update_asset(
                    source,
                    platform,
                    architecture,
                    actual_sha256,
                    actual_size_bytes,
                    actual_core_version,
                    actual_abi_version,
                )
            }
            _ if PUBLIC_OPERATIONS.contains(&operation) => Err(ApiError::new(
                "capability_unavailable",
                "The public operation has no registered implementation in this Core build.",
            )),
            _ => Err(ApiError::new(
                "unknown_operation",
                "The requested operation is not part of the supported API.",
            )),
        }
    }
}

static CLIENTS: OnceLock<Mutex<HashMap<u64, Arc<Client>>>> = OnceLock::new();
static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

fn clients() -> &'static Mutex<HashMap<u64, Arc<Client>>> {
    CLIENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_unpoison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn allocate_handle() -> ApiResult<u64> {
    let mut current = NEXT_HANDLE.load(Ordering::Acquire);
    loop {
        if current == 0 || current == u64::MAX {
            return Err(ApiError::new(
                "handle_exhausted",
                "No additional client handles can be allocated.",
            ));
        }
        match NEXT_HANDLE.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Ok(current),
            Err(actual) => current = actual,
        }
    }
}

fn lookup_client(handle: u64) -> ApiResult<Arc<Client>> {
    lock_unpoison(clients())
        .get(&handle)
        .cloned()
        .ok_or_else(|| ApiError::new("invalid_handle", "The client handle is invalid or closed."))
}

fn create_client(
    device_json: &str,
    profile_json: &str,
    config_json: &str,
    #[cfg(test)] callbacks: Option<BxgHostCallbacks>,
    #[cfg(test)] use_native_transport: bool,
) -> ApiResult<Value> {
    // Tests may supply a host adapter to exercise the callback ABI. Production
    // builds use NativeHttpTransport directly and do not compile callback code.
    #[cfg(test)]
    let host = callbacks
        .map(CallbackHost::new)
        .transpose()
        .map_err(api_error_from_core)?;

    if device_json.is_empty()
        || device_json.len() > MAX_INPUT_BYTES
        || profile_json.len() > MAX_INPUT_BYTES
        || config_json.len() > MAX_INPUT_BYTES
    {
        return Err(ApiError::new(
            "invalid_argument",
            "Device/profile/config JSON is empty or exceeds the input limit.",
        ));
    }
    let client_config: ClientConfig = if config_json.trim().is_empty() {
        ClientConfig::default()
    } else {
        serde_json::from_str(config_json).map_err(|_| {
            ApiError::new(
                "invalid_argument",
                "configJSON must be a valid JSON object.",
            )
        })?
    };
    let defaults = ClientConfig::default();
    let max_concurrent_operations = normalize_concurrency(
        client_config.max_concurrent_operations,
        defaults.max_concurrent_operations,
    );
    let max_concurrent_requests = normalize_concurrency(
        client_config.max_concurrent_requests,
        defaults.max_concurrent_requests,
    );
    let connect_timeout = Duration::from_millis(normalize_timeout_ms(
        client_config.connect_timeout_ms,
        defaults.connect_timeout_ms,
        500,
        60_000,
    ));
    let initial_timeout_ms = normalize_timeout_ms(
        client_config.request_timeout_ms,
        defaults.request_timeout_ms,
        1_000,
        MAX_TIMEOUT_MS,
    );

    let input_device: DeviceDescriptor = serde_json::from_str(device_json).map_err(|_| {
        ApiError::new(
            "invalid_argument",
            "deviceJSON must contain a valid device descriptor.",
        )
    })?;
    input_device.validate().map_err(|_| {
        ApiError::new(
            "invalid_argument",
            "The device descriptor failed validation.",
        )
    })?;

    let profile = if profile_json.is_empty() {
        Some(new_anonymous_profile(input_device)?)
    } else {
        let profile: DeviceProfile = serde_json::from_str(profile_json).map_err(|_| {
            ApiError::new(
                "profile_invalid",
                "profileJSON must contain a valid versioned profile.",
            )
        })?;
        profile.validate().map_err(|_| {
            ApiError::new("profile_invalid", "The saved profile failed validation.")
        })?;
        // As in the source contract, a restored profile's embedded descriptor is authoritative.
        Some(profile)
    };

    let timeout_ms = Arc::new(AtomicU64::new(initial_timeout_ms));
    #[cfg(test)]
    let transport = match host.clone() {
        Some(host) => Arc::new(CallbackRoundTripper::new(
            Some(host),
            Arc::clone(&timeout_ms),
        )),
        None if use_native_transport => Arc::new(
            CallbackRoundTripper::new_native(
                Arc::clone(&timeout_ms),
                NativeHttpConfig {
                    connect_timeout,
                    proxy_url: client_config.proxy_url.clone(),
                    ..NativeHttpConfig::default()
                },
            )
            .map_err(api_error_from_core)?,
        ),
        None => Arc::new(CallbackRoundTripper::new(None, Arc::clone(&timeout_ms))),
    };
    #[cfg(not(test))]
    let transport = Arc::new(
        NativeHttpTransport::new(NativeHttpConfig {
            connect_timeout,
            proxy_url: client_config.proxy_url.clone(),
            ..NativeHttpConfig::default()
        })
        .map_err(api_error_from_core)?,
    );
    let config = CoreConfig {
        request_timeout_ms: initial_timeout_ms as i64,
        max_concurrent_requests: max_concurrent_requests as i64,
        ..CoreConfig::default()
    };
    let runtime_limits = RuntimeLimits {
        max_concurrent_operations,
        ..RuntimeLimits::default()
    };
    let runtime = CoreRuntime::new(Arc::clone(&transport), config, runtime_limits)
        .map_err(api_error_from_core)?;
    let shared_active_requests = runtime.shared_active_requests();
    let handle = allocate_handle()?;
    let playback_identity_cache = PlaybackIdentityCache::new(Duration::from_secs(2 * 60 * 60))
        .map_err(|_| {
            ApiError::new(
                "internal_error",
                "Playback identity cache could not be initialized.",
            )
        })?;
    let client_device = profile
        .as_ref()
        .map(|saved| saved.device.clone())
        .ok_or_else(|| ApiError::new("profile_missing", "Initial profile is missing."))?;
    let client = Arc::new(Client {
        device: client_device,
        profile: Mutex::new(profile),
        runtime,
        transport,
        #[cfg(test)]
        host,
        builtin_signer: Arc::new(core_runtime::protocol::V103BuiltinSignatureBackend::new()),
        media_proxy: media_proxy::MediaProxyManager::default(),
        timeout_ms,
        lifecycle_lock: Mutex::new(()),
        activated_identity: Mutex::new(None),
        recently_recovered_identity: Mutex::new(None),
        playback_identity_cache,
        active_playback: Mutex::new(HashMap::new()),
        playback_active_requests: shared_active_requests,
        next_playback_operation_id: AtomicU64::new(1),
        source_circuit_breakers: Mutex::new(HashMap::new()),
        last_active_check_ms: AtomicU64::new(0),
        closed: AtomicBool::new(false),
        call_gate: ClientCallGate::default(),
        #[cfg(test)]
        test_dispatch_hook: Mutex::new(None),
    });
    lock_unpoison(clients()).insert(handle, client);

    Ok(json!({ "handle": handle, "abi_version": ABI_VERSION }))
}

fn call_client(handle: u64, operation: &str, args_json: &str) -> ApiResult<Value> {
    if operation == "Close" {
        return close_client(handle, 5_000);
    }
    if operation.is_empty() || operation.len() > 128 {
        return Err(ApiError::new(
            "invalid_argument",
            "Operation name is empty or too long.",
        ));
    }
    if args_json.len() > MAX_OPERATION_INPUT_BYTES {
        return Err(ApiError::new(
            "resource_limit",
            "Operation arguments exceed the input limit.",
        ));
    }
    let args: Value = if args_json.is_empty() {
        json!({})
    } else {
        serde_json::from_str(args_json).map_err(|_| {
            ApiError::new(
                "invalid_argument",
                "Operation arguments must be valid JSON.",
            )
        })?
    };
    if !args.is_object() {
        return Err(ApiError::new(
            "invalid_argument",
            "Operation arguments must be a JSON object.",
        ));
    }
    let client = lookup_client(handle)?;
    let _call_lease = client.call_gate.enter()?;
    client.dispatch(operation, args)
}

fn close_client(handle: u64, grace_ms: u32) -> ApiResult<Value> {
    let client = {
        let mut registry = lock_unpoison(clients());
        registry.remove(&handle).ok_or_else(|| {
            ApiError::new(
                "invalid_handle",
                "The client handle is invalid or already closed.",
            )
        })?
    };

    let grace = Duration::from_millis(u64::from(grace_ms.min(30_000)));
    let deadline = Instant::now() + grace;

    // Stop all future C-ABI call admission before cancellation. Calls that already
    // hold a client lease are allowed to finish; no callback is invoked under this lock.
    client.call_gate.stop_admission();
    client.closed.store(true, Ordering::Release);
    client.playback_identity_cache.close();
    // Deliver non-blocking cancellation signals before proxy.close joins its worker.
    client.cancel_active_playback();
    client.runtime.runtime().cancel_all();
    client.runtime.runtime().cancel_prefetch();
    #[cfg(test)]
    if let Some(host) = &client.host {
        host.cancel_all();
    }
    client.media_proxy.close();

    let remaining = deadline.saturating_duration_since(Instant::now());
    if !client.call_gate.wait_for_drain(remaining) {
        // Reassert shutdown after admitted operations stop, including the timeout path.
        client.media_proxy.close();
        // Still close Core's transport/runtime and notify the host even when a
        // previously admitted C-ABI caller outlives the grace deadline.
        let _ = client.runtime.close(Duration::ZERO);
        #[cfg(test)]
        if let Some(host) = &client.host {
            host.close();
        }
        {
            let mut profile = lock_unpoison(&client.profile);
            *profile = None;
            *lock_unpoison(&client.activated_identity) = None;
            *lock_unpoison(&client.recently_recovered_identity) = None;
        }
        return Err(ApiError::new(
            "close_timeout",
            "The client is closed; admitted C-ABI calls did not drain before the grace deadline.",
        ));
    }
    // The handle is closed to new calls and the C-ABI call gate has drained.
    // Re-clear listeners, streams and CENC material after all in-flight operations.
    client.media_proxy.close();
    {
        let mut profile = lock_unpoison(&client.profile);
        *profile = None;
        *lock_unpoison(&client.activated_identity) = None;
        *lock_unpoison(&client.recently_recovered_identity) = None;
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !client.runtime.close(remaining) {
        return Err(ApiError::new(
            "close_timeout",
            "The client is closed; runtime operations or callbacks did not drain before the grace deadline.",
        ));
    }
    #[cfg(test)]
    let remaining = deadline.saturating_duration_since(Instant::now());
    #[cfg(test)]
    if let Some(host) = &client.host {
        if !host.wait_for_close(remaining) {
            return Err(ApiError::new(
                "close_timeout",
                "The client is closed; host lifecycle notifications did not finish before the grace deadline.",
            ));
        }
    }
    Ok(Value::String(String::new()))
}

fn new_anonymous_profile(device: DeviceDescriptor) -> ApiResult<DeviceProfile> {
    let mut random = [0_u8; 72];
    getrandom::getrandom(&mut random).map_err(|_| {
        ApiError::new(
            "entropy_unavailable",
            "Secure profile entropy is unavailable.",
        )
    })?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| {
        ApiError::new(
            "clock_invalid",
            "The system clock is earlier than the Unix epoch.",
        )
    })?;
    let created_at = GoTime::parse(format_utc_timestamp(now.as_secs())).map_err(|_| {
        ApiError::new(
            "clock_invalid",
            "The system clock could not be represented as RFC3339.",
        )
    })?;
    let cdid = uuid_v4(&random[0..16]).ok_or_else(|| {
        ApiError::new(
            "entropy_unavailable",
            "Secure profile identity could not be represented.",
        )
    })?;
    let clientudid = uuid_v4(&random[24..40]).ok_or_else(|| {
        ApiError::new(
            "entropy_unavailable",
            "Secure profile identity could not be represented.",
        )
    })?;
    let oaid = uuid_v4(&random[40..56]).ok_or_else(|| {
        ApiError::new(
            "entropy_unavailable",
            "Secure profile identity could not be represented.",
        )
    })?;
    let request_id = uuid_v4(&random[56..72]).ok_or_else(|| {
        ApiError::new(
            "entropy_unavailable",
            "Secure profile identity could not be represented.",
        )
    })?;

    Ok(DeviceProfile {
        schema_version: 1,
        device,
        cdid,
        openudid: hex(&random[16..24]),
        clientudid,
        oaid,
        request_id,
        created_at,
        ..DeviceProfile::default()
    })
}
fn format_utc_timestamp(unix_seconds: u64) -> String {
    let seconds = unix_seconds % 86_400;
    let days = (unix_seconds / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    let hour = seconds / 3_600;
    let minute = (seconds % 3_600) / 60;
    let second = seconds % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn hex(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        value.push(char::from(TABLE[usize::from(byte >> 4)]));
        value.push(char::from(TABLE[usize::from(byte & 0x0f)]));
    }
    value
}

fn uuid_v4(bytes: &[u8]) -> Option<String> {
    let source: &[u8; 16] = bytes.try_into().ok()?;
    let mut raw = *source;
    raw[6] = (raw[6] & 0x0f) | 0x40;
    raw[8] = (raw[8] & 0x3f) | 0x80;
    let encoded = hex(&raw);
    Some(format!(
        "{}-{}-{}-{}-{}",
        &encoded[0..8],
        &encoded[8..12],
        &encoded[12..16],
        &encoded[16..20],
        &encoded[20..32]
    ))
}

#[derive(Debug, Deserialize, Serialize)]
struct UpdateManifest {
    schema_version: u32,
    core_version: String,
    minimum_abi_version: u32,
    maximum_abi_version: u32,
    assets: Vec<UpdateAsset>,
}

#[derive(Debug, Deserialize, Serialize)]
struct UpdateAsset {
    platform: String,
    architecture: String,
    url: String,
    sha256: String,
    size_bytes: u64,
}

fn supported_update_target(platform: &str, architecture: &str) -> bool {
    matches!(
        (platform, architecture),
        ("android", "arm64-v8a") | ("android", "x86_64") | ("ios", "arm64-device")
    )
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_version(value: &str) -> bool {
    let parts = value.split('.').collect::<Vec<_>>();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (*part == "0" || !part.starts_with('0'))
                && part.parse::<u32>().is_ok()
        })
}

pub(crate) fn validate_update_manifest(source: &str) -> ApiResult<UpdateManifest> {
    if source.len() > MAX_INPUT_BYTES {
        return Err(ApiError::new(
            "invalid_update_manifest",
            "The update manifest exceeds the input limit.",
        ));
    }
    let manifest: UpdateManifest = serde_json::from_str(source).map_err(|_| {
        ApiError::new(
            "invalid_update_manifest",
            "The update manifest JSON is malformed.",
        )
    })?;
    if manifest.schema_version != 1
        || !valid_version(&manifest.core_version)
        || manifest.minimum_abi_version == 0
        || manifest.minimum_abi_version > ABI_VERSION
        || manifest.maximum_abi_version < ABI_VERSION
        || manifest.minimum_abi_version > manifest.maximum_abi_version
        || manifest.assets.is_empty()
        || manifest.assets.len() > MAX_MANIFEST_ASSETS
    {
        return Err(ApiError::new(
            "invalid_update_manifest",
            "The manifest version, ABI range, or asset count is invalid.",
        ));
    }

    let mut seen = std::collections::HashSet::new();
    for asset in &manifest.assets {
        if !supported_update_target(&asset.platform, &asset.architecture)
            || !valid_https_asset_url(&asset.url)
            || !valid_sha256(&asset.sha256)
            || asset.size_bytes == 0
            || asset.size_bytes > MAX_ASSET_BYTES
            || !seen.insert(format!("{}:{}", asset.platform, asset.architecture))
        {
            return Err(ApiError::new(
                "invalid_update_manifest",
                "An asset has an invalid platform, URL, digest, size, or duplicate target.",
            ));
        }
    }
    Ok(manifest)
}

/// Verifies host-observed metadata for the exact downloaded update asset.
/// The host must hash and count the downloaded bytes before calling this function.
pub(crate) fn verify_update_asset(
    source: &str,
    platform: &str,
    architecture: &str,
    actual_sha256: &str,
    actual_size_bytes: u64,
    actual_core_version: &str,
    actual_abi_version: u32,
) -> ApiResult<Value> {
    let manifest = validate_update_manifest(source)
        .map_err(|_| ApiError::new("invalid_update_asset", "The update manifest is invalid."))?;
    if !supported_update_target(platform, architecture)
        || !valid_sha256(actual_sha256)
        || actual_size_bytes == 0
        || actual_size_bytes > MAX_ASSET_BYTES
        || !valid_version(actual_core_version)
        || actual_core_version != manifest.core_version
        || actual_abi_version != ABI_VERSION
        || actual_abi_version < manifest.minimum_abi_version
        || actual_abi_version > manifest.maximum_abi_version
    {
        return Err(ApiError::new(
            "invalid_update_asset",
            "Observed asset metadata does not match the supported platform, version, ABI, digest or size contract.",
        ));
    }

    let asset = manifest
        .assets
        .iter()
        .find(|asset| asset.platform == platform && asset.architecture == architecture)
        .ok_or_else(|| {
            ApiError::new(
                "invalid_update_asset",
                "The manifest does not declare this supported platform/architecture target.",
            )
        })?;
    if actual_sha256 != asset.sha256 || actual_size_bytes != asset.size_bytes {
        return Err(ApiError::new(
            "invalid_update_asset",
            "The downloaded asset SHA-256 or byte length does not match the manifest.",
        ));
    }

    Ok(json!({
        "valid": true,
        "platform": platform,
        "architecture": architecture,
        "core_version": actual_core_version,
        "abi_version": actual_abi_version,
        "sha256": actual_sha256,
        "size_bytes": actual_size_bytes
    }))
}

/// Strict, dependency-free RFC 3986 HTTPS URI subset for update assets.
/// Authority syntax is validated separately so user-info and empty hosts cannot pass.
fn valid_https_asset_url(raw: &str) -> bool {
    if raw.is_empty()
        || raw.len() > 2_048
        || !raw.is_ascii()
        || raw
            .bytes()
            .any(|byte| byte <= 0x20 || byte == 0x7f || byte == b'\\')
    {
        return false;
    }

    let Some((scheme, remainder)) = raw.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }

    let authority_end = remainder.find(['/', '?', '#']).unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    if !valid_https_authority(authority) {
        return false;
    }

    // Fragments are not sent in HTTP requests and are not part of an asset locator.
    let suffix = &remainder[authority_end..];
    if suffix.contains('#') || !valid_uri_component(suffix) {
        return false;
    }
    suffix.is_empty() || suffix.starts_with('/') || suffix.starts_with('?')
}

fn valid_https_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((address, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        if address.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        return suffix.is_empty()
            || suffix
                .strip_prefix(':')
                .map(valid_uri_port)
                .unwrap_or(false);
    }

    if authority.matches(':').count() > 1 {
        return false;
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    valid_dns_or_ipv4_host(host) && port.map(valid_uri_port).unwrap_or(true)
}

fn valid_uri_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok()
        && port != "0"
}

fn valid_dns_or_ipv4_host(host: &str) -> bool {
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric())
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn valid_uri_component(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return false;
            }
            index += 3;
            continue;
        }
        let allowed = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
                    | b'/'
                    | b'?'
            );
        if !allowed {
            return false;
        }
        index += 1;
    }
    true
}

pub(crate) fn validate_manifest_for_verifier(source: &str) -> Result<Value, String> {
    validate_update_manifest(source)
        .map(|manifest| json!({ "valid": true, "schema_version": manifest.schema_version, "core_version": manifest.core_version, "asset_count": manifest.assets.len() }))
        .map_err(|error| error.message)
}

fn error_value(error: ApiError) -> Value {
    json!({ "ok": false, "error": { "code": error.code, "message": error.message } })
}

fn ascii_json(source: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if source.is_ascii() {
        return source.to_owned();
    }
    let mut output = String::with_capacity(source.len().saturating_add(source.len() / 4));
    for ch in source.chars() {
        if ch.is_ascii() {
            output.push(ch);
        } else {
            let mut encoded = [0_u16; 2];
            for &unit in ch.encode_utf16(&mut encoded).iter() {
                output.push('\\');
                output.push('u');
                output.push(char::from(HEX[usize::from((unit >> 12) & 0x0f)]));
                output.push(char::from(HEX[usize::from((unit >> 8) & 0x0f)]));
                output.push(char::from(HEX[usize::from((unit >> 4) & 0x0f)]));
                output.push(char::from(HEX[usize::from(unit & 0x0f)]));
            }
        }
    }
    output
}

fn response_json(value: Value) -> String {
    let json = match serde_json::to_string(&value) {
        Ok(json) => json,
        Err(_) => String::from(
            r#"{"ok":false,"error":{"code":"serialization_error","message":"Response serialization failed."}}"#,
        ),
    };
    ascii_json(&json)
}

fn api_error_from_core(error: CoreError) -> ApiError {
    ApiError {
        code: error.code().as_str().to_owned(),
        message: error.to_string(),
    }
}

/// Explicit no-transport constructor for tests that verify unavailable-backend behavior.
/// Production creation and native-transport tests use `invoke_create_with_config`.
#[cfg(test)]
pub(crate) fn invoke_create(device_json: &str, profile_json: &str) -> ApiResult<Value> {
    create_client(device_json, profile_json, "", None, false)
}

pub(crate) fn invoke_create_with_config(
    device_json: &str,
    profile_json: &str,
    config_json: &str,
) -> ApiResult<Value> {
    #[cfg(test)]
    {
        create_client(device_json, profile_json, config_json, None, true)
    }
    #[cfg(not(test))]
    {
        create_client(device_json, profile_json, config_json)
    }
}

#[cfg(test)]
pub(crate) fn invoke_create_with_host(
    device_json: &str,
    profile_json: &str,
    callbacks: BxgHostCallbacks,
) -> ApiResult<Value> {
    create_client(device_json, profile_json, "", Some(callbacks), true)
}

pub(crate) fn invoke_call(handle: u64, operation: &str, args_json: &str) -> ApiResult<Value> {
    call_client(handle, operation, args_json)
}

pub(crate) fn invoke_close(handle: u64, grace_ms: u32) -> ApiResult<Value> {
    close_client(handle, grace_ms)
}

pub(crate) fn invoke_response(result: ApiResult<Value>) -> String {
    match result {
        Ok(value) => response_json(json!({ "ok": true, "result": value })),
        Err(error) => response_json(error_value(error)),
    }
}

pub(crate) fn invoke_panic_response() -> String {
    response_json(error_value(ApiError::new(
        "panic",
        "An internal panic was contained at the FFI boundary.",
    )))
}

pub(crate) fn input_limit() -> usize {
    MAX_INPUT_BYTES
}

pub(crate) fn operation_input_limit() -> usize {
    MAX_OPERATION_INPUT_BYTES
}

pub fn abi_version() -> u32 {
    ABI_VERSION
}

pub fn public_mobile_operations() -> &'static [&'static str] {
    PUBLIC_OPERATIONS
}

#[cfg(test)]
mod tests {
    use super::{
        abi_version, invoke_call, invoke_close, invoke_create, public_mobile_operations,
        validate_update_manifest, verify_update_asset,
    };
    use serde_json::{Value, json};
    fn valid_device_json() -> &'static str {
        r#"{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}"#
    }

    #[test]
    fn client_config_zero_values_use_defaults_while_nonzero_values_are_bounded() {
        let defaults = super::ClientConfig::default();
        assert_eq!(
            super::normalize_concurrency(0, defaults.max_concurrent_operations),
            64
        );
        assert_eq!(
            super::normalize_concurrency(0, defaults.max_concurrent_requests),
            64
        );
        assert_eq!(
            super::normalize_timeout_ms(0, defaults.connect_timeout_ms, 500, 60_000),
            5_000
        );
        assert_eq!(
            super::normalize_timeout_ms(
                0,
                defaults.request_timeout_ms,
                1_000,
                super::MAX_TIMEOUT_MS
            ),
            15_000
        );
        assert_eq!(
            super::normalize_concurrency(99, defaults.max_concurrent_operations),
            64
        );
        assert_eq!(
            super::normalize_timeout_ms(
                50,
                defaults.request_timeout_ms,
                1_000,
                super::MAX_TIMEOUT_MS
            ),
            1_000
        );
    }

    #[test]
    fn native_client_transport_round_trips_against_local_http_server()
    -> Result<(), Box<dyn std::error::Error>> {
        use core_runtime::protocol::{
            CancellationToken, HttpRequest, RoundTripper, TransportLimits,
        };
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let server = std::thread::spawn(move || -> std::io::Result<()> {
            let (mut socket, _) = listener.accept()?;
            let mut request = [0_u8; 4096];
            let _ = socket.read(&mut request)?;
            socket.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            )?;
            Ok(())
        });

        let created = super::invoke_create_with_config(valid_device_json(), "", "{}")?;
        let handle = created["handle"].as_u64().ok_or("missing handle")?;
        let client = super::lookup_client(handle)?;
        assert!(client.transport.native_transport().is_some());

        let request = HttpRequest {
            method: "GET".to_owned(),
            url: format!("http://{address}/client-native-transport"),
            headers: Vec::new(),
            body: None,
            signed: false,
        };
        let response = client.transport.round_trip(
            &request,
            &CancellationToken::default(),
            Instant::now() + Duration::from_secs(3),
            TransportLimits::default(),
        )?;
        assert_eq!(response.status, 200);
        assert_eq!(response.final_url, request.url);
        assert_eq!(response.body, b"ok");
        server
            .join()
            .map_err(|_| std::io::Error::other("local HTTP server panicked"))??;
        super::invoke_close(handle, 1_000)?;
        Ok(())
    }

    fn assert_uuid_v4(value: &str) {
        let bytes = value.as_bytes();
        assert_eq!(bytes.len(), 36);
        for index in [8, 13, 18, 23] {
            assert_eq!(bytes.get(index), Some(&b'-'));
        }
        assert_eq!(bytes.get(14), Some(&b'4'));
        assert!(matches!(
            bytes.get(19).copied(),
            Some(b'8' | b'9' | b'a' | b'b')
        ));
        assert!(bytes.iter().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
            }
        }));
    }

    #[test]
    fn creates_anonymous_profile_and_round_trips_profile_json()
    -> Result<(), Box<dyn std::error::Error>> {
        let created = invoke_create(valid_device_json(), "")?;
        let handle = created["handle"].as_u64().ok_or("missing handle")?;
        assert_eq!(created["abi_version"].as_u64(), Some(abi_version() as u64));
        let profile_result = invoke_call(handle, "ProfileJSON", "{}")?;
        let encoded = profile_result
            .as_str()
            .ok_or("profile JSON result is not a string")?;
        let profile: Value = serde_json::from_str(encoded)?;
        assert_eq!(profile["schema_version"].as_u64(), Some(1));
        assert_eq!(profile["device"]["brand"].as_str(), Some("Synthetic"));
        for key in ["cdid", "clientudid", "oaid", "req_id"] {
            assert_uuid_v4(profile[key].as_str().ok_or("missing profile UUID")?);
        }
        let openudid = profile["openudid"].as_str().ok_or("missing openudid")?;
        assert_eq!(openudid.len(), 16);
        assert!(
            openudid
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        let closed = invoke_close(handle, 100);
        assert!(closed.is_ok());
        Ok(())
    }

    #[test]
    fn replacement_without_registration_backend_preserves_existing_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        let created = invoke_create(valid_device_json(), "")?;
        let handle = created["handle"].as_u64().ok_or("missing handle")?;
        let before = invoke_call(handle, "ProfileJSON", "{}")?;

        let replacement = invoke_call(handle, "ReplaceDeviceProfile", "{}");
        let error = replacement
            .err()
            .ok_or("replacement must not fake registration success")?;
        assert_eq!(error.code, "capability_unavailable");

        let after = invoke_call(handle, "ProfileJSON", "{}")?;
        assert_eq!(after, before);
        assert!(invoke_close(handle, 100).is_ok());
        Ok(())
    }

    #[test]
    fn profile_descriptor_is_authoritative_and_invalid_timeouts_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let created = invoke_create(valid_device_json(), "")?;
        let first_handle = created["handle"].as_u64().ok_or("missing handle")?;
        let profile_result = invoke_call(first_handle, "ProfileJSON", "{}")?;
        let profile_text = profile_result
            .as_str()
            .ok_or("profile JSON result is not a string")?;
        let mut restored_profile: Value = serde_json::from_str(profile_text)?;
        restored_profile["device"]["brand"] = Value::String("Restored-Device".to_owned());
        let restored_text = restored_profile.to_string();
        let restored = invoke_create(valid_device_json(), &restored_text)?;
        let restored_handle = restored["handle"]
            .as_u64()
            .ok_or("missing restored handle")?;
        let restored_result = invoke_call(restored_handle, "ProfileJSON", "{}")?;
        let restored_json = restored_result
            .as_str()
            .ok_or("restored profile JSON result is not a string")?;
        let restored_value: Value = serde_json::from_str(restored_json)?;
        assert_eq!(
            restored_value["device"]["brand"].as_str(),
            Some("Restored-Device")
        );

        let invalid = invoke_call(
            first_handle,
            "SetOperationTimeoutMillis",
            r#"{"milliseconds":999}"#,
        );
        assert!(invalid.is_err());
        for milliseconds in [1_000_i64, 300_000_i64] {
            let args = json!({ "milliseconds": milliseconds }).to_string();
            assert!(invoke_call(first_handle, "SetOperationTimeoutMillis", &args).is_ok());
        }
        assert!(invoke_close(restored_handle, 100).is_ok());
        assert!(invoke_close(first_handle, 100).is_ok());
        Ok(())
    }

    #[test]
    fn catalog_calls_never_fake_success_when_backend_is_missing()
    -> Result<(), Box<dyn std::error::Error>> {
        let created = invoke_create(valid_device_json(), "")?;
        let handle = created["handle"].as_u64().ok_or("missing handle")?;
        let result = invoke_call(
            handle,
            "SearchCatalog",
            r#"{"query":"synthetic","cursor":"","pageSize":20}"#,
        );
        assert!(result.is_err());
        if let Err(error) = result {
            assert_eq!(error.code, "capability_unavailable");
        }
        assert!(invoke_close(handle, 100).is_ok());
        Ok(())
    }

    #[test]
    fn public_methods_cover_the_stable_mobile_inventory() {
        let required = [
            "SearchCatalog",
            "SearchCatalogWithOptions",
            "SearchSuggestions",
            "PlanDualSourceSearch",
            "RecordSearchSourceResult",
            "MergeSearchSuggestions",
            "FilterForYouFeed",
            "SelectCdnEndpoint",
            "Plan1080pPrewarm",
            "MergeDanmakuPool",
            "SearchCues",
            "HotSearch",
            "SeriesBatch",
            "SeriesRecommendations",
            "SeriesSeasons",
            "ShortRank",
            "NewReleases",
            "Person",
            "PersonWorks",
            "ShortFilterPanel",
            "ShortFilter",
            "CatalogCategories",
            "CatalogCategoryLanding",
            "DiscoverCatalog",
            "CatalogRankGroups",
            "CatalogRankRows",
            "GetSeriesDetail",
            "ListDanmaku",
            "CatalogAlbum",
            "EnsureActiveDevice",
            "ResolvePlayback",
            "ResetProfile",
            "ReplaceDeviceProfile",
            "ProfileJSON",
            "SetOperationTimeoutMillis",
            "Cancel",
            "CancelPlayback",
            "ResetNetworkPool",
            "Close",
            "StartMediaProxy",
            "StopMediaProxy",
            "GetMediaProxyStatus",
            "SetMediaProxyCacheLimit",
            "SetMediaProxyStreamLimit",
            "RegisterMediaProxyStream",
            "UnregisterMediaProxyStream",
            "ValidateUpdateManifest",
            "VerifyUpdateAsset",
        ];
        assert_eq!(public_mobile_operations(), required);
    }

    #[test]
    fn update_manifest_validates_https_uri_authority_and_components() {
        let base = r#"{"schema_version":1,"core_version":"0.1.0","minimum_abi_version":2,"maximum_abi_version":2,"assets":[{"platform":"ios","architecture":"arm64-device","url":"https://updates.example.invalid/a.aar","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size_bytes":42}]}"#;

        for url in [
            "https://updates.example.invalid/a.aar",
            "HTTPS://updates.example.invalid:443/release/a.aar?channel=stable&build=7",
            "https://[2001:db8::1]:8443/releases/core.xcframework.zip",
            "https://127.0.0.1:8080/@private/a.aar",
            "https://updates.example.invalid/%40release/a.aar",
            "https://xn--bcher-kva.example/a.aar",
        ] {
            let candidate = base.replace("https://updates.example.invalid/a.aar", url);
            assert!(
                validate_update_manifest(&candidate).is_ok(),
                "valid URL rejected: {url}"
            );
        }

        for url in [
            "https://",
            "https:///asset.aar",
            "https://user:secret@updates.example.invalid/a.aar",
            "https://updates.example.invalid:/a.aar",
            "https://updates.example.invalid:65536/a.aar",
            "https://updates.example.invalid:0/a.aar",
            "https://updates..example.invalid/a.aar",
            "https://-updates.example.invalid/a.aar",
            "https://updates.example.invalid/a%2",
            "https://updates.example.invalid/a%GG",
            "https://updates.example.invalid/a b",
            "https://updates.example.invalid\\\\evil/a.aar",
            "https://[:::]/a.aar",
            "http://updates.example.invalid/a.aar",
            "https://updates.example.invalid/a.aar#fragment",
        ] {
            let candidate = base.replace("https://updates.example.invalid/a.aar", url);
            assert!(
                validate_update_manifest(&candidate).is_err(),
                "invalid URL accepted: {url}"
            );
        }
    }

    #[test]
    fn update_manifest_rejects_unsupported_platform_architecture_pairs() {
        let base = r#"{"schema_version":1,"core_version":"0.1.0","minimum_abi_version":2,"maximum_abi_version":2,"assets":[{"platform":"android","architecture":"arm64-v8a","url":"https://updates.example.invalid/a.aar","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size_bytes":42}]}"#;
        for (platform, architecture) in [
            ("ios", "x86_64"),
            ("ios", "arm64"),
            ("android", "arm64-device"),
            ("android", "arm64"),
            ("android", "armeabi-v7a"),
        ] {
            let candidate = base
                .replace(
                    "\"platform\":\"android\"",
                    &format!("\"platform\":\"{platform}\""),
                )
                .replace(
                    "\"architecture\":\"arm64-v8a\"",
                    &format!("\"architecture\":\"{architecture}\""),
                );
            assert!(
                validate_update_manifest(&candidate).is_err(),
                "unsupported target accepted: {platform}/{architecture}"
            );
        }
    }

    #[test]
    fn update_asset_verification_compares_hash_size_target_version_and_abi() {
        let manifest = r#"{"schema_version":1,"core_version":"0.1.0","minimum_abi_version":2,"maximum_abi_version":2,"assets":[{"platform":"android","architecture":"arm64-v8a","url":"https://updates.example.invalid/a.aar","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size_bytes":42}]}"#;
        let hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let valid = verify_update_asset(manifest, "android", "arm64-v8a", hash, 42, "0.1.0", 2);
        assert!(
            valid
                .as_ref()
                .is_ok_and(|value| value["valid"].as_bool() == Some(true)),
            "valid asset metadata rejected: {valid:?}"
        );

        let wrong_hash = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        assert!(
            verify_update_asset(manifest, "android", "arm64-v8a", wrong_hash, 42, "0.1.0", 2)
                .is_err()
        );
        assert!(
            verify_update_asset(manifest, "android", "arm64-v8a", hash, 41, "0.1.0", 2).is_err()
        );
        assert!(verify_update_asset(manifest, "ios", "x86_64", hash, 42, "0.1.0", 2).is_err());
        assert!(
            verify_update_asset(manifest, "android", "arm64-device", hash, 42, "0.1.0", 2).is_err()
        );
        assert!(
            verify_update_asset(manifest, "android", "arm64-v8a", hash, 42, "0.2.0", 1).is_err()
        );
        assert!(
            verify_update_asset(manifest, "android", "arm64-v8a", hash, 42, "0.1.0", 1).is_err()
        );
        assert!(
            verify_update_asset(
                manifest,
                "android",
                "arm64-v8a",
                "not-a-digest",
                42,
                "0.1.0",
                2
            )
            .is_err()
        );
    }

    #[test]
    fn update_manifest_rejects_incompatible_abi_and_bad_digests() {
        let valid = r#"{"schema_version":1,"core_version":"0.1.0","minimum_abi_version":2,"maximum_abi_version":2,"assets":[{"platform":"android","architecture":"arm64-v8a","url":"https://updates.example.invalid/a.aar","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size_bytes":42}]}"#;
        assert!(validate_update_manifest(valid).is_ok());
        let bad = valid.replace("\"minimum_abi_version\":2", "\"minimum_abi_version\":3");
        assert!(validate_update_manifest(&bad).is_err());
        let bad_digest = valid.replace(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "xyz",
        );
        assert!(validate_update_manifest(&bad_digest).is_err());
    }

    #[allow(unsafe_code)]
    mod lifecycle_callback_regressions {
        use super::valid_device_json;
        use crate::{
            BxgHostCallbacks, HOST_CALLBACKS_ABI_VERSION, TestDispatchHook, invoke_call,
            invoke_close, invoke_create, invoke_create_with_host, lock_unpoison, lookup_client,
        };
        use serde_json::{Value, json};
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex, mpsc};
        use std::time::{Duration, Instant};

        unsafe extern "C" fn unavailable_json(
            _context: *mut c_void,
            _input: *const u8,
            _input_len: usize,
            _output: *mut u8,
            _output_capacity: usize,
            output_len: *mut usize,
        ) -> i32 {
            if !output_len.is_null() {
                // SAFETY: the callback ABI supplies a writable output-length pointer.
                unsafe { *output_len = 0 };
            }
            1
        }

        struct BlockedCancelContext {
            entered: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
            close_finished: mpsc::Sender<()>,
            close_count: Arc<AtomicUsize>,
            alive: Arc<AtomicBool>,
        }

        unsafe extern "C" fn block_cancel_all(context: *mut c_void) {
            // SAFETY: the test transfers a live context until the ordered close callback.
            let context = unsafe { &*(context as *const BlockedCancelContext) };
            let _ = context.entered.send(());
            let release = match context.release.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let _ = release.recv();
        }

        unsafe extern "C" fn finish_blocked_cancel_context(context: *mut c_void) {
            // SAFETY: Close is queued once and only after block_cancel_all has returned.
            let context = unsafe { Box::from_raw(context as *mut BlockedCancelContext) };
            context.close_count.fetch_add(1, Ordering::SeqCst);
            context.alive.store(false, Ordering::SeqCst);
            let _ = context.close_finished.send(());
        }

        #[test]
        fn call_gate_timeout_still_closes_runtime_and_clears_profile()
        -> Result<(), Box<dyn std::error::Error>> {
            let created = invoke_create(valid_device_json(), "")?;
            let handle = created["handle"].as_u64().ok_or("missing client handle")?;
            let client = lookup_client(handle)?;
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let release = Arc::new(Mutex::new(release_rx));
            let hook: TestDispatchHook = {
                let release = Arc::clone(&release);
                Arc::new(move |_operation| {
                    let _ = entered_tx.send(());
                    if let Ok(guard) = release.lock() {
                        let _ = guard.recv();
                    }
                })
            };
            *lock_unpoison(&client.test_dispatch_hook) = Some(hook);

            let call = std::thread::spawn(move || invoke_call(handle, "ProfileJSON", "{}"));
            entered_rx.recv_timeout(Duration::from_secs(1))?;
            let closed = invoke_close(handle, 0);
            assert_eq!(
                closed.err().map(|error| error.code),
                Some("close_timeout".to_owned())
            );
            assert!(client.runtime.runtime().stats().closed);
            assert!(lock_unpoison(&client.profile).is_none());

            release_tx.send(())?;
            let _ = call
                .join()
                .map_err(|_| std::io::Error::other("blocked call panicked"))?;
            Ok(())
        }

        #[test]
        fn blocked_cancel_callback_does_not_extend_close_grace_or_release_context_early()
        -> Result<(), Box<dyn std::error::Error>> {
            let (cancel_entered_tx, cancel_entered_rx) = mpsc::channel();
            let (cancel_release_tx, cancel_release_rx) = mpsc::channel();
            let (close_finished_tx, close_finished_rx) = mpsc::channel();
            let close_count = Arc::new(AtomicUsize::new(0));
            let alive = Arc::new(AtomicBool::new(true));
            let context = Box::new(BlockedCancelContext {
                entered: cancel_entered_tx,
                release: Mutex::new(cancel_release_rx),
                close_finished: close_finished_tx,
                close_count: Arc::clone(&close_count),
                alive: Arc::clone(&alive),
            });
            let callbacks = BxgHostCallbacks {
                abi_version: HOST_CALLBACKS_ABI_VERSION,
                struct_size: std::mem::size_of::<BxgHostCallbacks>(),
                context: Box::into_raw(context) as *mut c_void,
                exchange: Some(unavailable_json),
                sign: Some(unavailable_json),
                registration_encode: None,
                cancel_all: Some(block_cancel_all),
                close: Some(finish_blocked_cancel_context),
            };
            let created = invoke_create_with_host(valid_device_json(), "", callbacks)?;
            let handle = created["handle"].as_u64().ok_or("missing client handle")?;
            let started = Instant::now();
            let result = invoke_close(handle, 40);
            assert!(started.elapsed() < Duration::from_millis(500));
            assert_eq!(
                result.err().map(|error| error.code),
                Some("close_timeout".to_owned())
            );
            cancel_entered_rx.recv_timeout(Duration::from_secs(1))?;
            assert!(alive.load(Ordering::SeqCst));
            assert_eq!(close_count.load(Ordering::SeqCst), 0);
            cancel_release_tx.send(())?;
            close_finished_rx.recv_timeout(Duration::from_secs(1))?;
            assert_eq!(close_count.load(Ordering::SeqCst), 1);
            assert!(!alive.load(Ordering::SeqCst));
            Ok(())
        }

        struct BlockedCloseContext {
            entered: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
            finished: mpsc::Sender<()>,
            close_count: Arc<AtomicUsize>,
            alive: Arc<AtomicBool>,
        }

        unsafe extern "C" fn block_and_finish_close(context: *mut c_void) {
            // SAFETY: the lifecycle worker exclusively owns this context until callback return.
            let context = unsafe { Box::from_raw(context as *mut BlockedCloseContext) };
            let _ = context.entered.send(());
            let release = match context.release.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let _ = release.recv();
            context.close_count.fetch_add(1, Ordering::SeqCst);
            context.alive.store(false, Ordering::SeqCst);
            let _ = context.finished.send(());
        }

        #[test]
        fn blocked_close_callback_keeps_context_alive_after_close_timeout()
        -> Result<(), Box<dyn std::error::Error>> {
            let (close_entered_tx, close_entered_rx) = mpsc::channel();
            let (close_release_tx, close_release_rx) = mpsc::channel();
            let (close_finished_tx, close_finished_rx) = mpsc::channel();
            let close_count = Arc::new(AtomicUsize::new(0));
            let alive = Arc::new(AtomicBool::new(true));
            let context = Box::new(BlockedCloseContext {
                entered: close_entered_tx,
                release: Mutex::new(close_release_rx),
                finished: close_finished_tx,
                close_count: Arc::clone(&close_count),
                alive: Arc::clone(&alive),
            });
            let callbacks = BxgHostCallbacks {
                abi_version: HOST_CALLBACKS_ABI_VERSION,
                struct_size: std::mem::size_of::<BxgHostCallbacks>(),
                context: Box::into_raw(context) as *mut c_void,
                exchange: Some(unavailable_json),
                sign: Some(unavailable_json),
                registration_encode: None,
                cancel_all: None,
                close: Some(block_and_finish_close),
            };
            let created = invoke_create_with_host(valid_device_json(), "", callbacks)?;
            let handle = created["handle"].as_u64().ok_or("missing client handle")?;
            let client = crate::lookup_client(handle)?;
            let started = Instant::now();
            let result = invoke_close(handle, 40);
            assert!(started.elapsed() < Duration::from_millis(500));
            assert_eq!(
                result.err().map(|error| error.code),
                Some("close_timeout".to_owned())
            );
            assert!(
                lock_unpoison(&client.profile).is_none(),
                "profile state must be cleared even when host Close notification times out"
            );
            close_entered_rx.recv_timeout(Duration::from_secs(1))?;
            assert!(alive.load(Ordering::SeqCst));
            assert_eq!(close_count.load(Ordering::SeqCst), 0);
            close_release_tx.send(())?;
            close_finished_rx.recv_timeout(Duration::from_secs(1))?;
            assert_eq!(close_count.load(Ordering::SeqCst), 1);
            assert!(!alive.load(Ordering::SeqCst));
            Ok(())
        }

        struct ReentryContext {
            handle: AtomicU64,
            nested_result: mpsc::Sender<String>,
        }

        unsafe extern "C" fn reenter_same_client(
            context: *mut c_void,
            _input: *const u8,
            _input_len: usize,
            _output: *mut u8,
            _output_capacity: usize,
            output_len: *mut usize,
        ) -> i32 {
            // SAFETY: CallbackHost retains this context until its one-shot close callback.
            let context = unsafe { &*(context as *const ReentryContext) };
            if !output_len.is_null() {
                // SAFETY: the callback ABI supplies a writable output-length pointer.
                unsafe { *output_len = 0 };
            }
            let nested = invoke_call(context.handle.load(Ordering::SeqCst), "ResetProfile", "{}");
            let result = match nested {
                Ok(_) => "unexpected_success".to_owned(),
                Err(error) => error.code,
            };
            let _ = context.nested_result.send(result);
            1
        }

        unsafe extern "C" fn drop_reentry_context(context: *mut c_void) {
            // SAFETY: the worker queues one Close notification after admitted callbacks drain.
            let _ = unsafe { Box::from_raw(context as *mut ReentryContext) };
        }

        #[test]
        fn same_client_reentry_during_profile_replacement_is_rejected_without_deadlock()
        -> Result<(), Box<dyn std::error::Error>> {
            let seed = invoke_create(valid_device_json(), "")?;
            let seed_handle = seed["handle"].as_u64().ok_or("missing seed handle")?;
            let profile_value = invoke_call(seed_handle, "ProfileJSON", "{}")?;
            let profile_text = profile_value
                .as_str()
                .ok_or("profile JSON was not a string")?;
            let mut profile: Value = serde_json::from_str(profile_text)?;
            profile["device_id_str"] = json!("synthetic-device-reentry");
            profile["install_id_str"] = json!("synthetic-install-reentry");
            let profile_json = profile.to_string();
            assert!(invoke_close(seed_handle, 100).is_ok());

            let (nested_tx, nested_rx) = mpsc::channel();
            let context = Box::new(ReentryContext {
                handle: AtomicU64::new(0),
                nested_result: nested_tx,
            });
            let context_ptr = Box::into_raw(context);
            let callbacks = BxgHostCallbacks {
                abi_version: HOST_CALLBACKS_ABI_VERSION,
                struct_size: std::mem::size_of::<BxgHostCallbacks>(),
                context: context_ptr as *mut c_void,
                exchange: Some(unavailable_json),
                sign: Some(unavailable_json),
                registration_encode: Some(reenter_same_client),
                cancel_all: None,
                close: Some(drop_reentry_context),
            };
            let created = invoke_create_with_host(valid_device_json(), &profile_json, callbacks)?;
            let handle = created["handle"]
                .as_u64()
                .ok_or("missing re-entry client handle")?;
            // SAFETY: context_ptr remains owned by CallbackHost until its close callback.
            unsafe { (*context_ptr).handle.store(handle, Ordering::SeqCst) };
            // ReplaceDeviceProfile holds the lifecycle transition admission while it
            // performs the foreign registration exchange. The callback re-enters the
            // same client through ResetProfile and must receive a bounded busy error.
            let outer = invoke_call(handle, "ReplaceDeviceProfile", "{}");
            assert!(outer.is_err());
            assert_eq!(
                nested_rx.recv_timeout(Duration::from_secs(1))?,
                "concurrency_limit"
            );
            assert!(invoke_close(handle, 1_000).is_ok());
            Ok(())
        }

        struct ConcurrentLifecycleControls {
            block_registration: AtomicBool,
            block_heartbeat: AtomicBool,
            registration_encodes: AtomicUsize,
            heartbeat_encodes: AtomicUsize,
        }

        struct ConcurrentLifecycleContext {
            controls: Arc<ConcurrentLifecycleControls>,
            registration_entered: mpsc::Sender<()>,
            registration_release: Mutex<mpsc::Receiver<()>>,
            heartbeat_entered: mpsc::Sender<()>,
            heartbeat_release: Mutex<mpsc::Receiver<()>>,
        }

        fn write_lifecycle_callback_output(
            output: *mut u8,
            output_capacity: usize,
            output_len: *mut usize,
            value: &str,
        ) -> i32 {
            if output.is_null() || output_len.is_null() || value.len() > output_capacity {
                return 4;
            }
            // SAFETY: the callback ABI supplies a writable output buffer and length pointer.
            unsafe {
                std::ptr::copy_nonoverlapping(value.as_ptr(), output, value.len());
                *output_len = value.len();
            }
            0
        }

        unsafe extern "C" fn concurrent_lifecycle_exchange(
            _context: *mut c_void,
            input: *const u8,
            input_len: usize,
            output: *mut u8,
            output_capacity: usize,
            output_len: *mut usize,
        ) -> i32 {
            if input.is_null() || input_len == 0 {
                return 1;
            }
            // SAFETY: CallbackHost owns the input buffer for this callback invocation.
            let request_bytes = unsafe { std::slice::from_raw_parts(input, input_len) };
            let request: Value = match serde_json::from_slice(request_bytes) {
                Ok(value) => value,
                Err(_) => return 1,
            };
            let url = request
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let body_base64 = if url.contains("/reading/bookapi/search/tab/v") {
                "eyJjb2RlIjoiMCIsInNlYXJjaF90YWJzIjpbXX0="
            } else if url.contains("/service/2/app_alert_check/") {
                "e30="
            } else {
                "eyJkZXZpY2VfaWRfc3RyIjoiNzEwMDAwMDAwMDAwMDAxMSIsImluc3RhbGxfaWRfc3RyIjoiNzIwMDAwMDAwMDAwMDAyMiIsImtsaW5rX2VnZGkiOiJzeW50aGV0aWMtZWdkaSJ9"
            };
            let response = json!({
                "status": 200,
                "final_url": url,
                "headers": [],
                "body_base64": body_base64
            })
            .to_string();
            write_lifecycle_callback_output(output, output_capacity, output_len, &response)
        }

        unsafe extern "C" fn concurrent_lifecycle_sign(
            _context: *mut c_void,
            input: *const u8,
            input_len: usize,
            output: *mut u8,
            output_capacity: usize,
            output_len: *mut usize,
        ) -> i32 {
            if input.is_null() || input_len == 0 {
                return 1;
            }
            // SAFETY: CallbackHost owns the input buffer for this callback invocation.
            let request_bytes = unsafe { std::slice::from_raw_parts(input, input_len) };
            let request: Value = match serde_json::from_slice(request_bytes) {
                Ok(value) => value,
                Err(_) => return 1,
            };
            let url = request
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let response = json!({
                "url": url,
                "headers": []
            })
            .to_string();
            write_lifecycle_callback_output(output, output_capacity, output_len, &response)
        }

        unsafe extern "C" fn concurrent_lifecycle_registration_encode(
            context: *mut c_void,
            input: *const u8,
            input_len: usize,
            output: *mut u8,
            output_capacity: usize,
            output_len: *mut usize,
        ) -> i32 {
            if context.is_null() || input.is_null() || input_len == 0 {
                return 1;
            }
            // SAFETY: CallbackHost retains this context and input buffer for this call.
            let context = unsafe { &*(context as *const ConcurrentLifecycleContext) };
            let input_bytes = unsafe { std::slice::from_raw_parts(input, input_len) };
            let request: Value = match serde_json::from_slice(input_bytes) {
                Ok(value) => value,
                Err(_) => return 1,
            };
            let operation = request
                .get("operation")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if operation == "encode_registration" {
                context
                    .controls
                    .registration_encodes
                    .fetch_add(1, Ordering::SeqCst);
                if context
                    .controls
                    .block_registration
                    .swap(false, Ordering::SeqCst)
                {
                    let _ = context.registration_entered.send(());
                    let release = match context.registration_release.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    let _ = release.recv();
                }
            } else if operation == "encode_heartbeat" {
                context
                    .controls
                    .heartbeat_encodes
                    .fetch_add(1, Ordering::SeqCst);
                if context
                    .controls
                    .block_heartbeat
                    .swap(false, Ordering::SeqCst)
                {
                    let _ = context.heartbeat_entered.send(());
                    let release = match context.heartbeat_release.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    let _ = release.recv();
                }
            }

            let response = if request.get("operation").and_then(Value::as_str) == Some("x_ss_stub")
            {
                json!({ "x_ss_stub": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" }).to_string()
            } else {
                json!({ "body_base64": "AQ==" }).to_string()
            };
            write_lifecycle_callback_output(output, output_capacity, output_len, &response)
        }

        unsafe extern "C" fn drop_concurrent_lifecycle_context(context: *mut c_void) {
            if !context.is_null() {
                // SAFETY: Core invokes Close once after admitted callback invocations have drained.
                let _ = unsafe { Box::from_raw(context as *mut ConcurrentLifecycleContext) };
            }
        }

        type ConcurrentLifecycleClient = (
            u64,
            Arc<ConcurrentLifecycleControls>,
            mpsc::Receiver<()>,
            mpsc::Sender<()>,
            mpsc::Receiver<()>,
            mpsc::Sender<()>,
        );

        fn join_lifecycle_worker<T>(
            worker: std::thread::JoinHandle<T>,
        ) -> Result<T, Box<dyn std::error::Error>> {
            worker.join().map_err(|_| {
                Box::new(std::io::Error::other("lifecycle test worker panicked"))
                    as Box<dyn std::error::Error>
            })
        }

        fn create_concurrent_lifecycle_client()
        -> Result<ConcurrentLifecycleClient, Box<dyn std::error::Error>> {
            let (registration_entered_tx, registration_entered_rx) = mpsc::channel();
            let (registration_release_tx, registration_release_rx) = mpsc::channel();
            let (heartbeat_entered_tx, heartbeat_entered_rx) = mpsc::channel();
            let (heartbeat_release_tx, heartbeat_release_rx) = mpsc::channel();
            let controls = Arc::new(ConcurrentLifecycleControls {
                block_registration: AtomicBool::new(false),
                block_heartbeat: AtomicBool::new(false),
                registration_encodes: AtomicUsize::new(0),
                heartbeat_encodes: AtomicUsize::new(0),
            });
            let context = Box::new(ConcurrentLifecycleContext {
                controls: Arc::clone(&controls),
                registration_entered: registration_entered_tx,
                registration_release: Mutex::new(registration_release_rx),
                heartbeat_entered: heartbeat_entered_tx,
                heartbeat_release: Mutex::new(heartbeat_release_rx),
            });
            let callbacks = BxgHostCallbacks {
                abi_version: HOST_CALLBACKS_ABI_VERSION,
                struct_size: std::mem::size_of::<BxgHostCallbacks>(),
                context: Box::into_raw(context) as *mut c_void,
                exchange: Some(concurrent_lifecycle_exchange),
                sign: Some(concurrent_lifecycle_sign),
                registration_encode: Some(concurrent_lifecycle_registration_encode),
                cancel_all: None,
                close: Some(drop_concurrent_lifecycle_context),
            };
            let created = invoke_create_with_host(valid_device_json(), "", callbacks)?;
            let handle = created["handle"]
                .as_u64()
                .ok_or("missing lifecycle test handle")?;
            Ok((
                handle,
                controls,
                registration_entered_rx,
                registration_release_tx,
                heartbeat_entered_rx,
                heartbeat_release_tx,
            ))
        }

        #[test]
        fn independent_cold_start_lifecycle_calls_are_serialized_not_rejected()
        -> Result<(), Box<dyn std::error::Error>> {
            let (
                handle,
                controls,
                registration_entered,
                registration_release,
                _heartbeat_entered,
                _heartbeat_release,
            ) = create_concurrent_lifecycle_client()?;
            controls.block_registration.store(true, Ordering::SeqCst);

            let first_handle = handle;
            let first = std::thread::spawn(move || {
                invoke_call(
                    first_handle,
                    "SearchCatalog",
                    r#"{"query":"concurrent-lifecycle","cursor":"","page_size":10}"#,
                )
            });
            registration_entered.recv_timeout(Duration::from_secs(2))?;

            let (second_started_tx, second_started_rx) = mpsc::channel();
            let (second_result_tx, second_result_rx) = mpsc::channel();
            let second_handle = handle;
            let second = std::thread::spawn(move || {
                let _ = second_started_tx.send(());
                let _ = second_result_tx.send(invoke_call(
                    second_handle,
                    "SearchCatalog",
                    r#"{"query":"concurrent-lifecycle","cursor":"","page_size":10}"#,
                ));
            });
            second_started_rx.recv_timeout(Duration::from_secs(2))?;
            assert!(
                second_result_rx
                    .recv_timeout(Duration::from_millis(100))
                    .is_err(),
                "the independent cold-start caller should wait for the in-flight transition"
            );

            registration_release.send(())?;
            assert!(join_lifecycle_worker(first)?.is_ok());
            assert!(
                second_result_rx
                    .recv_timeout(Duration::from_secs(2))?
                    .is_ok(),
                "the waiting cold-start caller must reuse the activated profile, not receive concurrency_limit"
            );
            join_lifecycle_worker(second)?;
            assert_eq!(
                controls.registration_encodes.load(Ordering::SeqCst),
                1,
                "concurrent cold-start callers must share one registration"
            );
            assert_eq!(
                controls.heartbeat_encodes.load(Ordering::SeqCst),
                0,
                "initial registration must not trigger a duplicate heartbeat"
            );
            assert!(invoke_close(handle, 2_000).is_ok());
            Ok(())
        }

        #[test]
        fn independent_due_revalidation_calls_share_the_completed_transition()
        -> Result<(), Box<dyn std::error::Error>> {
            let (
                handle,
                controls,
                _registration_entered,
                _registration_release,
                heartbeat_entered,
                heartbeat_release,
            ) = create_concurrent_lifecycle_client()?;

            // Establish a registered + activated synthetic profile, then make both
            // the wrapper TTL and device heartbeat independently due.
            assert!(invoke_call(handle, "EnsureActiveDevice", "{}").is_ok());
            let client = crate::lookup_client(handle)?;
            client.last_active_check_ms.store(0, Ordering::Release);
            {
                let mut profile = match client.profile.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                profile
                    .as_mut()
                    .ok_or("missing registered profile after EnsureActiveDevice")?
                    .last_device_heartbeat_at = 0;
            }
            let heartbeat_encodes_before = controls.heartbeat_encodes.load(Ordering::SeqCst);
            controls.block_heartbeat.store(true, Ordering::SeqCst);

            let first_handle = handle;
            let first = std::thread::spawn(move || {
                invoke_call(
                    first_handle,
                    "SearchCatalog",
                    r#"{"query":"concurrent-lifecycle","cursor":"","page_size":10}"#,
                )
            });
            heartbeat_entered.recv_timeout(Duration::from_secs(2))?;

            let (second_started_tx, second_started_rx) = mpsc::channel();
            let (second_result_tx, second_result_rx) = mpsc::channel();
            let second_handle = handle;
            let second = std::thread::spawn(move || {
                let _ = second_started_tx.send(());
                let _ = second_result_tx.send(invoke_call(
                    second_handle,
                    "SearchCatalog",
                    r#"{"query":"concurrent-lifecycle","cursor":"","page_size":10}"#,
                ));
            });
            second_started_rx.recv_timeout(Duration::from_secs(2))?;
            assert!(
                second_result_rx
                    .recv_timeout(Duration::from_millis(100))
                    .is_err(),
                "the independent revalidation caller should wait for the in-flight heartbeat"
            );

            heartbeat_release.send(())?;
            assert!(join_lifecycle_worker(first)?.is_ok());
            let second_result = second_result_rx.recv_timeout(Duration::from_secs(2))?;
            assert!(
                second_result.is_ok(),
                "the waiting revalidation caller must reuse the refreshed TTL state; result={second_result:?}"
            );
            join_lifecycle_worker(second)?;
            assert_eq!(
                controls.heartbeat_encodes.load(Ordering::SeqCst),
                heartbeat_encodes_before + 1,
                "concurrent stale-profile callers must add exactly one heartbeat"
            );
            assert!(invoke_close(handle, 2_000).is_ok());
            Ok(())
        }
    }
}
