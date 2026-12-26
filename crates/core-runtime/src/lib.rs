//! Bounded process-local runtime facade.
//!
//! The runtime is explicit and inert at construction: it starts no worker,
//! listener, timer or network request. Hosts opt into RPC serving and schedule
//! prefetch work themselves. All operation cancellation and request budgets
//! are scoped to one lease and cannot be reset by nested calls.

#![forbid(unsafe_code)]

pub mod native_http;
pub mod services;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use core_model::{CoreConfig, CoreError, DeviceProfile, ErrorCode, GoTime, ResolvedConfig};
use core_protocol::{
    CancellationToken, CatalogSeriesBatchPlan, CatalogSeriesDetail, DeviceProtocol, HttpClient,
    HttpRequest, HttpResponse, RedirectPolicy, RequestBudget, RoundTripper, SignatureBackend,
    SigningInput, TransportLimits, V103CatalogProtocol, V103Signer,
};

pub use core_media as media;
pub use core_playback as playback;
pub use core_protocol as protocol;

/*
 * Host-owned device lifecycle boundary for SeriesBatch.
 *
 * The host owns durable ProfileStore persistence and heartbeat scheduling. It must
 * persist the heartbeat-attempt timestamp before I/O and advance the success
 * timestamp only after the callback has validated the response. Only allowlisted
 * guest cookies may be committed, and activation is reused only for an unchanged
 * registered identity.
 *
 * Recovery receives a prebuilt fresh anonymous profile. The host must compare the
 * rejected identity and profile generation atomically, perform registration without
 * holding its state lock, then compare-and-commit the replacement. Concurrent
 * operations rejecting the same generation must share the winning replacement.
 *
 * The contract deliberately leaves persistence/scheduling with the host; the
 * runtime does not pretend its in-memory test adapters are durable storage.
 */
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceLifecycleAction {
    Register,
    Heartbeat,
    Activate,
}

pub trait SeriesBatchDeviceLifecycleHost: Send + Sync {
    fn prepare_profile(
        &self,
        candidate: &DeviceProfile,
        now_ms: i64,
        action: &mut dyn FnMut(
            DeviceLifecycleAction,
            &DeviceProfile,
        ) -> Result<DeviceProfile, CoreError>,
    ) -> Result<DeviceProfile, CoreError>;

    fn recover_rejected_profile(
        &self,
        rejected: &DeviceProfile,
        fresh_candidate: &DeviceProfile,
        register: &mut dyn FnMut(&DeviceProfile) -> Result<DeviceProfile, CoreError>,
    ) -> Result<DeviceProfile, CoreError>;

    /// Allows hosts to persist allowlisted guest cookies returned by ordinary batch chunks.
    /// The default keeps external lifecycle adapters source-compatible and stateless.
    fn merge_response_headers(
        &self,
        _request_profile: &DeviceProfile,
        _headers: &[(String, String)],
    ) -> Result<(), CoreError> {
        Ok(())
    }
}

const MAX_RUNTIME_CONCURRENCY: usize = 256;
const MAX_CACHE_ENTRIES: usize = 4096;
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_PREFETCH_ITEMS: usize = 256;
const MAX_PREFETCH_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_CACHE_KEY_BYTES: usize = 256;
const MAX_PREFETCH_KEY_BYTES: usize = 256;

/// Runtime resource bounds. Defaults are deliberately finite and create no
/// background activity. Cache entries contain caller-selected metadata/data;
/// callers must never place credentials or DRM key material in this cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeLimits {
    pub max_concurrent_operations: usize,
    pub max_cache_entries: usize,
    pub max_cache_bytes: usize,
    pub cache_ttl: Duration,
    pub max_prefetch_items: usize,
    pub max_prefetch_bytes: u64,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            max_concurrent_operations: 4,
            max_cache_entries: 256,
            max_cache_bytes: 8 * 1024 * 1024,
            cache_ttl: Duration::from_secs(10 * 60),
            max_prefetch_items: 32,
            max_prefetch_bytes: 64 * 1024 * 1024,
        }
    }
}

impl RuntimeLimits {
    pub fn validate(&self) -> Result<(), RuntimeError> {
        if self.max_concurrent_operations == 0
            || self.max_concurrent_operations > MAX_RUNTIME_CONCURRENCY
            || self.max_cache_entries == 0
            || self.max_cache_entries > MAX_CACHE_ENTRIES
            || self.max_cache_bytes == 0
            || self.max_cache_bytes > MAX_CACHE_BYTES
            || self.cache_ttl.is_zero()
            || self.cache_ttl > MAX_CACHE_TTL
            || self.max_prefetch_items == 0
            || self.max_prefetch_items > MAX_PREFETCH_ITEMS
            || self.max_prefetch_bytes == 0
            || self.max_prefetch_bytes > MAX_PREFETCH_BYTES
        {
            return Err(RuntimeError::InvalidLimits);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeError {
    Closed,
    Saturated,
    InvalidLimits,
    InvalidKey,
    ValueTooLarge,
    PrefetchQueueFull,
    PrefetchItemTooLarge,
    PrefetchNotFound,
}

impl Display for RuntimeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Closed => "runtime is closed",
            Self::Saturated => "runtime concurrency limit reached",
            Self::InvalidLimits => "runtime limits are invalid",
            Self::InvalidKey => "runtime key is invalid",
            Self::ValueTooLarge => "runtime cache value exceeds its bound",
            Self::PrefetchQueueFull => "prefetch queue is full",
            Self::PrefetchItemTooLarge => "prefetch estimate exceeds its bound",
            Self::PrefetchNotFound => "prefetch item is not in flight",
        };
        formatter.write_str(message)
    }
}

impl Error for RuntimeError {}

impl RuntimeError {
    fn into_core_error(self, operation: &'static str) -> CoreError {
        let code = match self {
            Self::Closed => ErrorCode::Canceled,
            Self::Saturated => ErrorCode::ConcurrencyLimit,
            Self::InvalidLimits
            | Self::InvalidKey
            | Self::ValueTooLarge
            | Self::PrefetchQueueFull
            | Self::PrefetchItemTooLarge
            | Self::PrefetchNotFound => ErrorCode::InvalidArgument,
        };
        CoreError::new(code, operation)
    }
}

/// Cancellation and the one operation-wide network budget shared by nested
/// runtime, protocol, playback and fallback calls.
#[derive(Clone)]
pub struct OperationContext {
    cancellation: core_protocol::CancellationToken,
    request_budget: Arc<RequestBudget>,
}

impl OperationContext {
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub fn cancellation_token(&self) -> &core_protocol::CancellationToken {
        &self.cancellation
    }

    pub fn request_budget(&self) -> &RequestBudget {
        &self.request_budget
    }
}

struct LifecycleState {
    closed: bool,
    next_id: u64,
    active: HashMap<u64, core_protocol::CancellationToken>,
}

struct CacheEntry {
    value: Vec<u8>,
    expires_at: Instant,
    last_access: u64,
}

struct BoundedCache {
    entries: HashMap<String, CacheEntry>,
    total_bytes: usize,
    next_access: u64,
    max_entries: usize,
    max_bytes: usize,
    ttl: Duration,
}

impl BoundedCache {
    fn new(limits: &RuntimeLimits) -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            next_access: 1,
            max_entries: limits.max_cache_entries,
            max_bytes: limits.max_cache_bytes,
            ttl: limits.cache_ttl,
        }
    }

    fn expire(&mut self, now: Instant) {
        let expired = self
            .entries
            .iter()
            .filter_map(|(key, entry)| (entry.expires_at <= now).then_some(key.clone()))
            .collect::<Vec<_>>();
        for key in expired {
            self.remove(&key);
        }
    }

    fn remove(&mut self, key: &str) -> bool {
        if let Some(entry) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.value.len());
            true
        } else {
            false
        }
    }

    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let now = Instant::now();
        self.expire(now);
        let access = self.next_access;
        self.next_access = self.next_access.saturating_add(1);
        self.entries.get_mut(key).map(|entry| {
            entry.last_access = access;
            entry.value.clone()
        })
    }

    fn insert(&mut self, key: String, value: Vec<u8>) -> Result<(), RuntimeError> {
        if key.is_empty() || key.len() > MAX_CACHE_KEY_BYTES {
            return Err(RuntimeError::InvalidKey);
        }
        if value.len() > self.max_bytes {
            return Err(RuntimeError::ValueTooLarge);
        }
        let now = Instant::now();
        self.expire(now);
        self.remove(&key);
        while self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(value.len()) > self.max_bytes
        {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_access)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    self.remove(&key);
                }
                None => return Err(RuntimeError::ValueTooLarge),
            }
        }
        let expires_at = now.checked_add(self.ttl).unwrap_or(now);
        let last_access = self.next_access;
        self.next_access = self.next_access.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(value.len());
        self.entries.insert(
            key,
            CacheEntry {
                value,
                expires_at,
                last_access,
            },
        );
        Ok(())
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    fn stats(&mut self) -> CacheStats {
        self.expire(Instant::now());
        CacheStats {
            entries: self.entries.len(),
            bytes: self.total_bytes,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrefetchRequest {
    pub key: String,
    pub estimated_bytes: u64,
    pub priority: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrefetchEnqueue {
    Queued,
    AlreadyOutstanding,
}

#[derive(Clone, Debug)]
struct QueuedPrefetch {
    request: PrefetchRequest,
    sequence: u64,
}

#[derive(Default)]
struct InFlightPrefetch {
    estimated_bytes: u64,
    cancellation: CancellationToken,
}

#[derive(Default)]
struct PrefetchState {
    queued: Vec<QueuedPrefetch>,
    in_flight: HashMap<String, InFlightPrefetch>,
    outstanding_keys: HashSet<String>,
    reserved_bytes: u64,
    next_sequence: u64,
}

struct PrefetchScheduler {
    state: Mutex<PrefetchState>,
    max_items: usize,
    max_bytes: u64,
}

impl PrefetchScheduler {
    fn new(limits: &RuntimeLimits) -> Self {
        Self {
            state: Mutex::new(PrefetchState {
                next_sequence: 1,
                ..PrefetchState::default()
            }),
            max_items: limits.max_prefetch_items,
            max_bytes: limits.max_prefetch_bytes,
        }
    }

    fn enqueue(&self, request: PrefetchRequest) -> Result<PrefetchEnqueue, RuntimeError> {
        if request.key.is_empty() || request.key.len() > MAX_PREFETCH_KEY_BYTES {
            return Err(RuntimeError::InvalidKey);
        }
        if request.estimated_bytes == 0 || request.estimated_bytes > self.max_bytes {
            return Err(RuntimeError::PrefetchItemTooLarge);
        }
        let mut state = lock_unpoison(&self.state);
        if state.outstanding_keys.contains(&request.key) {
            return Ok(PrefetchEnqueue::AlreadyOutstanding);
        }
        if state.queued.len().saturating_add(state.in_flight.len()) >= self.max_items {
            return Err(RuntimeError::PrefetchQueueFull);
        }
        if state.reserved_bytes.saturating_add(request.estimated_bytes) > self.max_bytes {
            return Err(RuntimeError::PrefetchQueueFull);
        }
        let sequence = state.next_sequence;
        state.next_sequence = state.next_sequence.saturating_add(1);
        state.reserved_bytes = state.reserved_bytes.saturating_add(request.estimated_bytes);
        state.outstanding_keys.insert(request.key.clone());
        state.queued.push(QueuedPrefetch { request, sequence });
        Ok(PrefetchEnqueue::Queued)
    }

    fn take_next(&self) -> Option<PrefetchWork> {
        let mut state = lock_unpoison(&self.state);
        let next = state
            .queued
            .iter()
            .enumerate()
            .max_by(|(_, left), (_, right)| {
                left.request
                    .priority
                    .cmp(&right.request.priority)
                    .then_with(|| right.sequence.cmp(&left.sequence))
            })
            .map(|(index, _)| index)?;
        let queued = state.queued.remove(next);
        let cancellation = CancellationToken::default();
        state.in_flight.insert(
            queued.request.key.clone(),
            InFlightPrefetch {
                estimated_bytes: queued.request.estimated_bytes,
                cancellation: cancellation.clone(),
            },
        );
        Some(PrefetchWork {
            request: queued.request,
            cancellation,
        })
    }

    fn complete(&self, key: &str) -> bool {
        let mut state = lock_unpoison(&self.state);
        let reserved = state.in_flight.remove(key);
        if let Some(in_flight) = reserved {
            state.reserved_bytes = state
                .reserved_bytes
                .saturating_sub(in_flight.estimated_bytes);
            state.outstanding_keys.remove(key);
            true
        } else {
            false
        }
    }

    fn cancel_all(&self) -> usize {
        let mut state = lock_unpoison(&self.state);
        let count = state.queued.len().saturating_add(state.in_flight.len());
        for in_flight in state.in_flight.values() {
            in_flight.cancellation.cancel();
        }
        state.queued.clear();
        state.in_flight.clear();
        state.outstanding_keys.clear();
        state.reserved_bytes = 0;
        count
    }

    fn stats(&self) -> PrefetchStats {
        let state = lock_unpoison(&self.state);
        PrefetchStats {
            queued: state.queued.len(),
            in_flight: state.in_flight.len(),
            reserved_bytes: state.reserved_bytes,
        }
    }
}

/// A claimed prefetch item and the cancellation signal owned by its runtime.
/// Hosts should check the token during the request and before publishing results.
pub struct PrefetchWork {
    request: PrefetchRequest,
    cancellation: CancellationToken,
}

impl PrefetchWork {
    pub fn request(&self) -> &PrefetchRequest {
        &self.request
    }

    pub fn cancellation_token(&self) -> &CancellationToken {
        &self.cancellation
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PrefetchStats {
    pub queued: usize,
    pub in_flight: usize,
    pub reserved_bytes: u64,
}

struct RuntimeInner {
    lifecycle: Mutex<LifecycleState>,
    idle: Condvar,
    cache: Mutex<BoundedCache>,
    prefetch: PrefetchScheduler,
    max_concurrent_operations: usize,
    request_budget_limit: usize,
}

#[derive(Clone)]
pub struct Runtime {
    inner: Arc<RuntimeInner>,
}

impl Runtime {
    pub fn new(limits: RuntimeLimits, request_budget_limit: usize) -> Result<Self, RuntimeError> {
        limits.validate()?;
        if request_budget_limit == 0 {
            return Err(RuntimeError::InvalidLimits);
        }
        Ok(Self {
            inner: Arc::new(RuntimeInner {
                lifecycle: Mutex::new(LifecycleState {
                    closed: false,
                    next_id: 1,
                    active: HashMap::new(),
                }),
                idle: Condvar::new(),
                cache: Mutex::new(BoundedCache::new(&limits)),
                prefetch: PrefetchScheduler::new(&limits),
                max_concurrent_operations: limits.max_concurrent_operations,
                request_budget_limit,
            }),
        })
    }

    pub fn begin_operation(&self) -> Result<OperationLease, RuntimeError> {
        let mut state = lock_unpoison(&self.inner.lifecycle);
        if state.closed {
            return Err(RuntimeError::Closed);
        }
        if state.active.len() >= self.inner.max_concurrent_operations {
            return Err(RuntimeError::Saturated);
        }
        let id = state.next_id;
        state.next_id = state
            .next_id
            .checked_add(1)
            .ok_or(RuntimeError::InvalidLimits)?;
        let token = core_protocol::CancellationToken::default();
        state.active.insert(id, token.clone());
        let context = OperationContext {
            cancellation: token,
            request_budget: Arc::new(RequestBudget::new(self.inner.request_budget_limit)),
        };
        Ok(OperationLease {
            inner: Arc::clone(&self.inner),
            id,
            context,
        })
    }

    /// Cancels every current operation without closing the runtime.
    pub fn cancel_all(&self) -> usize {
        let state = lock_unpoison(&self.inner.lifecycle);
        let count = state.active.len();
        for token in state.active.values() {
            token.cancel();
        }
        count
    }

    /// Closes the runtime, cancels active operations and waits at most grace
    /// for their leases to drop. A false return means work is still unwinding.
    pub fn close(&self, grace: Duration) -> bool {
        let deadline = Instant::now().checked_add(grace);
        let mut state = lock_unpoison(&self.inner.lifecycle);
        state.closed = true;
        for token in state.active.values() {
            token.cancel();
        }
        drop(state);

        // Cancellation and memory cleanup do not wait for active operations to
        // finish. The runtime is already closed, so no new work can be claimed.
        self.inner.prefetch.cancel_all();
        lock_unpoison(&self.inner.cache).clear();

        let mut state = lock_unpoison(&self.inner.lifecycle);
        while !state.active.is_empty() {
            let remaining = match deadline {
                Some(deadline) => deadline.saturating_duration_since(Instant::now()),
                None => Duration::ZERO,
            };
            if remaining.is_zero() {
                return false;
            }
            let waited = self.inner.idle.wait_timeout(state, remaining);
            state = match waited {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }

    pub fn is_closed(&self) -> bool {
        lock_unpoison(&self.inner.lifecycle).closed
    }

    pub fn active_operations(&self) -> usize {
        lock_unpoison(&self.inner.lifecycle).active.len()
    }

    pub fn cache_get(&self, key: &str) -> Option<Vec<u8>> {
        let lifecycle = lock_unpoison(&self.inner.lifecycle);
        if lifecycle.closed {
            return None;
        }
        lock_unpoison(&self.inner.cache).get(key)
    }

    pub fn cache_insert(&self, key: String, value: Vec<u8>) -> Result<(), RuntimeError> {
        let lifecycle = lock_unpoison(&self.inner.lifecycle);
        if lifecycle.closed {
            return Err(RuntimeError::Closed);
        }
        lock_unpoison(&self.inner.cache).insert(key, value)
    }

    pub fn cache_remove(&self, key: &str) -> bool {
        lock_unpoison(&self.inner.cache).remove(key)
    }

    pub fn cache_stats(&self) -> CacheStats {
        lock_unpoison(&self.inner.cache).stats()
    }

    pub fn enqueue_prefetch(
        &self,
        request: PrefetchRequest,
    ) -> Result<PrefetchEnqueue, RuntimeError> {
        let lifecycle = lock_unpoison(&self.inner.lifecycle);
        if lifecycle.closed {
            return Err(RuntimeError::Closed);
        }
        self.inner.prefetch.enqueue(request)
    }

    /// Claims the highest-priority queued item. The caller owns the work and
    /// must call complete_prefetch on success, failure or cancellation.
    pub fn take_next_prefetch(&self) -> Option<PrefetchWork> {
        let lifecycle = lock_unpoison(&self.inner.lifecycle);
        if lifecycle.closed {
            return None;
        }
        self.inner.prefetch.take_next()
    }

    pub fn complete_prefetch(&self, key: &str) -> bool {
        self.inner.prefetch.complete(key)
    }

    pub fn cancel_prefetch(&self) -> usize {
        self.inner.prefetch.cancel_all()
    }

    pub fn prefetch_stats(&self) -> PrefetchStats {
        self.inner.prefetch.stats()
    }

    pub fn stats(&self) -> RuntimeStats {
        let lifecycle = lock_unpoison(&self.inner.lifecycle);
        let cache = lock_unpoison(&self.inner.cache).stats();
        let prefetch = self.inner.prefetch.stats();
        RuntimeStats {
            closed: lifecycle.closed,
            active_operations: lifecycle.active.len(),
            max_concurrent_operations: self.inner.max_concurrent_operations,
            cache,
            prefetch,
        }
    }
}

/// An operation lease owns one slot until Drop. Its context may be cloned by
/// nested protocol calls, but the lease itself cannot be cloned or reset.
pub struct OperationLease {
    inner: Arc<RuntimeInner>,
    id: u64,
    context: OperationContext,
}

impl OperationLease {
    pub fn context(&self) -> OperationContext {
        self.context.clone()
    }
}

impl Drop for OperationLease {
    fn drop(&mut self) {
        self.context.cancellation.cancel();
        let mut state = lock_unpoison(&self.inner.lifecycle);
        state.active.remove(&self.id);
        if state.active.is_empty() {
            self.inner.idle.notify_all();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeStats {
    pub closed: bool,
    pub active_operations: usize,
    pub max_concurrent_operations: usize,
    pub cache: CacheStats,
    pub prefetch: PrefetchStats,
}

fn lock_unpoison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Adapter lifecycle contract. Implementations must make close idempotent,
/// stop admitting new socket work and actively close pooled/in-flight I/O so
/// cancellation can unwind operations promptly.
pub trait ManagedRoundTripper: RoundTripper {
    fn close(&self);
}

/// A multi-request operation scope. Consuming this value for SeriesBatch transfers
/// the lifecycle lease into a typed executor with its own single request budget.
pub struct CoreOperation<'runtime, T: ManagedRoundTripper> {
    http: &'runtime HttpClient<T>,
    lease: OperationLease,
    series_batch_request_budget_limit: usize,
}

impl<'runtime, T: ManagedRoundTripper> CoreOperation<'runtime, T> {
    /// Validates the plan and transfers this operation into the typed executor.
    /// The caller-supplied plan cannot raise the configured SeriesBatch budget.
    pub fn begin_catalog_series_batch(
        self,
        plan: &CatalogSeriesBatchPlan,
    ) -> Result<CatalogSeriesBatchOperation<'runtime, T>, CoreError> {
        let _ = plan.request_budget_tracker()?;
        if plan.request_budget > self.series_batch_request_budget_limit {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.request_budget",
            ));
        }
        Ok(CatalogSeriesBatchOperation {
            http: self.http,
            lease: self.lease,
            plan: plan.clone(),
            request_budget: RequestBudget::new(plan.request_budget),
            started: false,
            preflight_complete: false,
            next_chunk_index: 0,
            next_timestamp_ms: 0,
        })
    }

    pub fn context(&self) -> OperationContext {
        self.lease.context()
    }

    pub fn cancel(&self) {
        self.lease.context().cancel();
    }

    pub fn execute(
        &self,
        request: &HttpRequest,
        redirect_policy: RedirectPolicy,
    ) -> Result<HttpResponse, CoreError> {
        let context = self.lease.context();
        self.http.execute(
            request,
            context.cancellation_token(),
            context.request_budget(),
            redirect_policy,
        )
    }

    pub fn execute_signed<B: SignatureBackend>(
        &self,
        signer: &V103Signer<B>,
        input: &SigningInput,
    ) -> Result<HttpResponse, CoreError> {
        let context = self.lease.context();
        core_protocol::signing::execute_signed(
            self.http,
            signer,
            input,
            context.cancellation_token(),
            context.request_budget(),
        )
    }

    pub fn execute_signed_request<B: SignatureBackend>(
        &self,
        signer: &V103Signer<B>,
        request: &HttpRequest,
        profile: &DeviceProfile,
        family: core_protocol::SigningFamily,
    ) -> Result<HttpResponse, CoreError> {
        let context = self.lease.context();
        core_protocol::signing::execute_signed_request(
            self.http,
            signer,
            request,
            profile,
            family,
            context.cancellation_token(),
            context.request_budget(),
        )
    }
}

/// One completed SeriesBatch result. The profile is the exact identity snapshot
/// used for the returned items; its durable lifecycle is owned by the host contract.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogSeriesBatchResult {
    pub profile: DeviceProfile,
    pub items: Vec<CatalogSeriesDetail>,
}

enum SeriesBatchChunkOutcome {
    Parsed(BTreeMap<String, CatalogSeriesDetail>),
    DeviceRejected,
}

/// Typed, one-shot SeriesBatch execution. Every actual HTTP attempt—registration,
/// activation, chunk, API-host fallback and legacy fallback—consumes this one
/// non-resettable budget. Arbitrary caller-supplied phase/request execution is
/// intentionally not exposed.
pub struct CatalogSeriesBatchOperation<'runtime, T: ManagedRoundTripper> {
    http: &'runtime HttpClient<T>,
    lease: OperationLease,
    plan: CatalogSeriesBatchPlan,
    request_budget: RequestBudget,
    started: bool,
    preflight_complete: bool,
    next_chunk_index: usize,
    next_timestamp_ms: u64,
}

const V103_PRIMARY_API_ORIGIN: &str = "https://api5-normal-sinfonlinea.fqnovel.com";
const V103_BACKUP_API_ORIGIN: &str = "https://api3-normal-sinfonlinea.fqnovel.com";
const V103_SERIES_BATCH_PATH: &str = "/novel/player/multi_video_detail/player/v1";

impl<'runtime, T: ManagedRoundTripper> CatalogSeriesBatchOperation<'runtime, T> {
    pub fn request_budget_used(&self) -> usize {
        self.request_budget.used()
    }

    pub fn request_budget_remaining(&self) -> usize {
        self.plan
            .request_budget
            .saturating_sub(self.request_budget.used())
    }

    /// Executes the plan from preflight through the final chunk in first-seen
    /// order. Any failure terminates this operation; it cannot reset the budget.
    pub fn execute_series_batch<B: SignatureBackend>(
        &mut self,
        protocol: &V103CatalogProtocol,
        device_protocol: &dyn DeviceProtocol,
        lifecycle_host: &dyn SeriesBatchDeviceLifecycleHost,
        profile: &DeviceProfile,
        signer: &V103Signer<B>,
        timestamp_ms: u64,
    ) -> Result<CatalogSeriesBatchResult, CoreError> {
        if self.started {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.operation_repeated",
            ));
        }
        self.started = true;
        if self.plan.ids.is_empty() {
            return Ok(CatalogSeriesBatchResult {
                profile: profile.clone(),
                items: Vec::new(),
            });
        }
        if timestamp_ms == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.timestamp",
            ));
        }
        self.next_timestamp_ms = timestamp_ms;
        let host_now_ms = i64::try_from(timestamp_ms).map_err(|_| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.host_timestamp",
            )
        })?;

        let mut active_profile =
            self.ensure_active_device(lifecycle_host, device_protocol, profile, host_now_ms)?;
        let mut recovery_attempted = false;
        loop {
            self.next_chunk_index = 0;
            let mut rows = BTreeMap::new();
            let mut device_rejected = false;
            for chunk_index in 0..self.plan.chunks.len() {
                if chunk_index != self.next_chunk_index {
                    return Err(CoreError::new(
                        ErrorCode::Protocol,
                        "runtime.series_batch.chunk_order",
                    ));
                }
                let chunk = self.plan.chunks.get(chunk_index).cloned().ok_or_else(|| {
                    CoreError::new(ErrorCode::Protocol, "runtime.series_batch.chunk_missing")
                })?;
                match self.execute_chunk(
                    protocol,
                    lifecycle_host,
                    &active_profile,
                    signer,
                    chunk_index,
                    &chunk,
                )? {
                    SeriesBatchChunkOutcome::Parsed(chunk_rows) => {
                        for (id, detail) in chunk_rows {
                            if rows.insert(id, detail).is_some() {
                                return Err(CoreError::new(
                                    ErrorCode::Protocol,
                                    "runtime.series_batch.duplicate_result",
                                ));
                            }
                        }
                        self.next_chunk_index += 1;
                    }
                    SeriesBatchChunkOutcome::DeviceRejected => {
                        device_rejected = true;
                        break;
                    }
                }
            }
            if !device_rejected {
                return Ok(CatalogSeriesBatchResult {
                    profile: active_profile,
                    items: self.plan.ordered_results(&rows)?,
                });
            }
            if recovery_attempted {
                return Err(CoreError::new(
                    ErrorCode::DeviceRegistration,
                    "runtime.series_batch.device_rejected_after_recovery",
                ));
            }

            recovery_attempted = true;
            self.preflight_complete = false;
            let rejected_profile = active_profile.clone();
            let fresh_candidate = fresh_anonymous_device_profile(&rejected_profile, host_now_ms)?;
            let mut registration_callback_called = false;
            let mut register = |candidate: &DeviceProfile| {
                if registration_callback_called {
                    return Err(CoreError::new(
                        ErrorCode::DeviceRegistration,
                        "runtime.series_batch.recovery_registration_repeated",
                    ));
                }
                registration_callback_called = true;
                if candidate != &fresh_candidate {
                    return Err(CoreError::new(
                        ErrorCode::DeviceRegistration,
                        "runtime.series_batch.recovery_candidate_changed",
                    ));
                }
                self.perform_device_lifecycle_action(
                    device_protocol,
                    DeviceLifecycleAction::Register,
                    candidate,
                )
            };
            let replacement = lifecycle_host.recover_rejected_profile(
                &rejected_profile,
                &fresh_candidate,
                &mut register,
            )?;
            replacement.validate()?;
            if replacement.device_id.is_empty()
                || replacement.install_id.is_empty()
                || (replacement.device_id == rejected_profile.device_id
                    && replacement.install_id == rejected_profile.install_id)
            {
                return Err(CoreError::new(
                    ErrorCode::DeviceRegistration,
                    "runtime.series_batch.recovery_identity_unchanged",
                ));
            }
            active_profile = self.ensure_active_device(
                lifecycle_host,
                device_protocol,
                &replacement,
                host_now_ms,
            )?;
            // The same RequestBudget instance remains in force for replacement,
            // re-preflight, full-plan retry and all fallback requests.
        }
    }

    fn ensure_active_device(
        &mut self,
        lifecycle_host: &dyn SeriesBatchDeviceLifecycleHost,
        device_protocol: &dyn DeviceProtocol,
        profile: &DeviceProfile,
        now_ms: i64,
    ) -> Result<DeviceProfile, CoreError> {
        if self.preflight_complete {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.preflight_repeated",
            ));
        }
        profile.validate()?;
        let mut action = |kind, candidate: &DeviceProfile| {
            self.perform_device_lifecycle_action(device_protocol, kind, candidate)
        };
        let active = lifecycle_host.prepare_profile(profile, now_ms, &mut action)?;
        active.validate()?;
        if active.device_id.is_empty() || active.install_id.is_empty() {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "runtime.series_batch.host_profile_unregistered",
            ));
        }
        self.preflight_complete = true;
        Ok(active)
    }

    fn perform_device_lifecycle_action(
        &mut self,
        device_protocol: &dyn DeviceProtocol,
        action: DeviceLifecycleAction,
        profile: &DeviceProfile,
    ) -> Result<DeviceProfile, CoreError> {
        profile.validate()?;
        let timestamp = i64::try_from(self.take_timestamp_ms()?).map_err(|_| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.lifecycle_timestamp",
            )
        })?;
        match action {
            DeviceLifecycleAction::Register => {
                let mut unregistered = profile.clone();
                unregistered.device_id.clear();
                unregistered.install_id.clear();
                unregistered.klink_egdi.clear();
                let request =
                    device_protocol.build_registration_request(&unregistered, timestamp)?;
                let response = self.execute_unsigned_request(&request)?;
                if !(200..300).contains(&response.status) {
                    return Err(CoreError::new(
                        ErrorCode::HttpStatus,
                        "runtime.series_batch.registration_status",
                    ));
                }
                let registration = device_protocol.parse_registration_response(&response)?;
                let mut registered = unregistered;
                registered.device_id = registration.device_id;
                registered.install_id = registration.install_id;
                registered.klink_egdi = registration.klink_egdi;
                registered.registered_at = go_time_from_unix_ms(timestamp)?;
                merge_allowlisted_guest_cookies(&mut registered, &response.headers)?;
                registered.validate()?;
                Ok(registered)
            }
            DeviceLifecycleAction::Heartbeat => {
                let request = device_protocol.build_heartbeat_request(profile, timestamp)?;
                let response = self.execute_unsigned_request(&request)?;
                if !(200..300).contains(&response.status) {
                    return Err(CoreError::new(
                        ErrorCode::HttpStatus,
                        "runtime.series_batch.heartbeat_status",
                    ));
                }
                if core_protocol::is_v103_device_rejection(response.status, &response.body) {
                    return Err(CoreError::new(
                        ErrorCode::DeviceRegistration,
                        "runtime.series_batch.heartbeat_device_rejected",
                    ));
                }
                let refreshed = device_protocol.parse_registration_response(&response)?;
                if refreshed.device_id != profile.device_id
                    || refreshed.install_id != profile.install_id
                {
                    return Err(CoreError::new(
                        ErrorCode::DeviceRegistration,
                        "runtime.series_batch.heartbeat_identity_mismatch",
                    ));
                }
                let mut updated = profile.clone();
                if !refreshed.klink_egdi.is_empty() {
                    updated.klink_egdi = refreshed.klink_egdi;
                }
                merge_allowlisted_guest_cookies(&mut updated, &response.headers)?;
                updated.validate()?;
                Ok(updated)
            }
            DeviceLifecycleAction::Activate => {
                let request = device_protocol.build_activation_request(profile, timestamp)?;
                let response = self.execute_unsigned_request(&request)?;
                device_protocol.validate_activation_response(&response)?;
                let mut activated = profile.clone();
                merge_allowlisted_guest_cookies(&mut activated, &response.headers)?;
                activated.validate()?;
                Ok(activated)
            }
        }
    }

    fn take_timestamp_ms(&mut self) -> Result<u64, CoreError> {
        let timestamp = self.next_timestamp_ms;
        if timestamp == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.timestamp",
            ));
        }
        self.next_timestamp_ms = timestamp.checked_add(1).ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.timestamp_overflow",
            )
        })?;
        Ok(timestamp)
    }

    fn execute_chunk<B: SignatureBackend>(
        &mut self,
        protocol: &V103CatalogProtocol,
        lifecycle_host: &dyn SeriesBatchDeviceLifecycleHost,
        profile: &DeviceProfile,
        signer: &V103Signer<B>,
        chunk_index: usize,
        chunk: &[String],
    ) -> Result<SeriesBatchChunkOutcome, CoreError> {
        if !self.preflight_complete || chunk_index != self.next_chunk_index {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.chunk_state",
            ));
        }
        if self.plan.chunks.get(chunk_index).map(Vec::as_slice) != Some(chunk) {
            return Err(CoreError::new(
                ErrorCode::Protocol,
                "runtime.series_batch.chunk_plan_mismatch",
            ));
        }
        let primary_request =
            protocol.build_series_batch_request(profile, chunk, self.take_timestamp_ms()?)?;
        let backup_allowed = series_batch_api_backup_allowed(protocol);
        let primary_result = self.execute_signed_request(&primary_request, profile, signer);
        let response = match primary_result {
            Ok(response)
                if backup_allowed && series_batch_api_backup_response_eligible(&response) =>
            {
                self.execute_api_backup(protocol, profile, signer, chunk)?
            }
            Err(error) if backup_allowed && series_batch_transport_retryable(&error) => {
                self.execute_api_backup(protocol, profile, signer, chunk)?
            }
            Ok(response) => response,
            Err(error) => return Err(error),
        };
        let response = if series_batch_legacy_fallback_eligible(&response) {
            let legacy = build_legacy_series_batch_request(
                protocol,
                profile,
                &primary_request,
                self.take_timestamp_ms()?,
            )?;
            self.execute_signed_request(&legacy, profile, signer)?
        } else {
            response
        };
        if !(200..300).contains(&response.status) {
            return Err(CoreError::new(
                ErrorCode::HttpStatus,
                "runtime.series_batch.http_status",
            ));
        }
        if core_protocol::is_v103_device_rejection(response.status, &response.body) {
            return Ok(SeriesBatchChunkOutcome::DeviceRejected);
        }
        lifecycle_host.merge_response_headers(profile, &response.headers)?;
        let parsed = protocol.parse_series_batch_response(response.status, &response.body)?;
        if parsed.len() > chunk.len() {
            return Err(CoreError::new(
                ErrorCode::Protocol,
                "runtime.series_batch.response_rows",
            ));
        }
        let requested = chunk.iter().map(String::as_str).collect::<HashSet<_>>();
        for (id, detail) in &parsed {
            if !requested.contains(id.as_str()) || detail.item.id != *id {
                return Err(CoreError::new(
                    ErrorCode::Protocol,
                    "runtime.series_batch.unrequested_result",
                ));
            }
        }
        Ok(SeriesBatchChunkOutcome::Parsed(parsed))
    }

    fn execute_api_backup<B: SignatureBackend>(
        &mut self,
        protocol: &V103CatalogProtocol,
        profile: &DeviceProfile,
        signer: &V103Signer<B>,
        chunk: &[String],
    ) -> Result<HttpResponse, CoreError> {
        if !series_batch_api_backup_allowed(protocol) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "runtime.series_batch.backup_host_not_allowed",
            ));
        }
        let mut backup_protocol = protocol.clone();
        backup_protocol.api_origin = V103_BACKUP_API_ORIGIN.to_owned();
        let request = backup_protocol.build_series_batch_request(
            profile,
            chunk,
            self.take_timestamp_ms()?,
        )?;
        self.execute_signed_request(&request, profile, signer)
    }

    fn execute_unsigned_request(&self, request: &HttpRequest) -> Result<HttpResponse, CoreError> {
        if request.signed {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "runtime.series_batch.preflight_must_not_bypass_signer",
            ));
        }
        self.execute_http_request(request)
    }

    fn execute_signed_request<B: SignatureBackend>(
        &self,
        request: &HttpRequest,
        profile: &DeviceProfile,
        signer: &V103Signer<B>,
    ) -> Result<HttpResponse, CoreError> {
        if !request.signed {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "runtime.series_batch.unsigned_catalog_request",
            ));
        }
        let family = V103Signer::<B>::family_for_request(&request.method, &request.url)
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::SignatureInvalid,
                    "runtime.series_batch.signing_route",
                )
            })?;
        let context = self.lease.context();
        let cancellation = context.cancellation_token();
        let input = SigningInput {
            method: request.method.clone(),
            url: request.url.clone(),
            body: request.body.clone(),
            profile: profile.clone(),
            family,
        };
        let signature = signer.sign(&input, cancellation)?;
        let original_target = request
            .url
            .split_once('?')
            .map_or(request.url.as_str(), |(base, _)| base);
        let signed_target = signature
            .url
            .split_once('?')
            .map_or(signature.url.as_str(), |(base, _)| base);
        if !original_target.eq_ignore_ascii_case(signed_target) {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "runtime.series_batch.signing_target_changed",
            ));
        }
        let mut signed_request = request.clone();
        signed_request.url = signature.url;
        merge_series_batch_signature_headers(&mut signed_request, signature.headers)?;
        self.execute_http_request(&signed_request)
    }

    fn execute_http_request(&self, request: &HttpRequest) -> Result<HttpResponse, CoreError> {
        let context = self.lease.context();
        let response = self.http.execute(
            request,
            context.cancellation_token(),
            &self.request_budget,
            RedirectPolicy::Deny,
        )?;
        if response.final_url != request.url {
            return Err(CoreError::new(
                ErrorCode::RedirectRejected,
                "runtime.series_batch.final_url_changed",
            ));
        }
        Ok(response)
    }
}

fn trim_go_http_whitespace(value: &str) -> &str {
    value.trim_matches(|character| matches!(character, ' ' | '\t' | '\r' | '\n'))
}

fn parse_go_set_cookie_pair(header_value: &str) -> Option<(&str, &str)> {
    // Go net/http ParseSetCookie trims the complete first pair, but does not
    // trim whitespace immediately after '='. It also removes matching quote
    // delimiters before exposing Cookie.Value through Response.Cookies().
    let line = trim_go_http_whitespace(header_value);
    let pair = trim_go_http_whitespace(line.split(';').next()?);
    let (cookie_name, raw_value) = pair.split_once('=')?;
    let cookie_name = trim_go_http_whitespace(cookie_name);
    let cookie_value =
        if raw_value.len() > 1 && raw_value.starts_with('"') && raw_value.ends_with('"') {
            &raw_value[1..raw_value.len() - 1]
        } else {
            raw_value
        };
    Some((cookie_name, cookie_value))
}

fn valid_guest_cookie_value(cookie_value: &str) -> bool {
    !cookie_value.is_empty()
        && cookie_value.len() <= 4096
        // net/http's parsed Cookie.Value permits visible ASCII and spaces, but
        // rejects quote, semicolon, backslash, control and non-ASCII bytes.
        && cookie_value.bytes().all(|byte| {
            (0x20..=0x7e).contains(&byte) && !matches!(byte, b'"' | b';' | b'\\')
        })
}

pub fn merge_allowlisted_guest_cookies(
    profile: &mut DeviceProfile,
    headers: &[(String, String)],
) -> Result<(), CoreError> {
    for (header_name, header_value) in headers {
        if !header_name.eq_ignore_ascii_case("set-cookie") {
            continue;
        }
        let Some((cookie_name, cookie_value)) = parse_go_set_cookie_pair(header_value) else {
            continue;
        };
        let canonical_cookie_name = if cookie_name.eq_ignore_ascii_case("ttreq") {
            "ttreq"
        } else if cookie_name.eq_ignore_ascii_case("store-region") {
            "store-region"
        } else if cookie_name.eq_ignore_ascii_case("store-region-src") {
            "store-region-src"
        } else {
            continue;
        };
        // Match Go's parsed Cookie.Value before applying the guest allowlist,
        // byte cap and invalid-value preservation rules.
        if !valid_guest_cookie_value(cookie_value) {
            continue;
        }
        match canonical_cookie_name {
            "ttreq" => profile.ttreq = cookie_value.to_owned(),
            "store-region" => profile.store_region = cookie_value.to_owned(),
            "store-region-src" => profile.store_region_src = cookie_value.to_owned(),
            _ => {}
        }
    }
    profile.validate()
}

fn fresh_anonymous_device_profile(
    rejected: &DeviceProfile,
    created_at_ms: i64,
) -> Result<DeviceProfile, CoreError> {
    fresh_anonymous_device_profile_with_entropy(rejected, created_at_ms, |bytes| {
        getrandom::getrandom(bytes).map_err(|_| {
            CoreError::new(
                ErrorCode::DeviceRegistration,
                "runtime.series_batch.recovery_entropy",
            )
        })
    })
}

fn fresh_anonymous_device_profile_with_entropy<F>(
    rejected: &DeviceProfile,
    created_at_ms: i64,
    mut fill_entropy: F,
) -> Result<DeviceProfile, CoreError>
where
    F: FnMut(&mut [u8]) -> Result<(), CoreError>,
{
    rejected.validate()?;
    let mut random = [0_u8; 72];
    fill_entropy(&mut random)?;

    let mut candidate = rejected.clone();
    candidate.cdid = uuid_v4_from_bytes(&random[0..16])?;
    candidate.openudid = lower_hex(&random[16..24]);
    candidate.clientudid = uuid_v4_from_bytes(&random[24..40])?;
    candidate.oaid = uuid_v4_from_bytes(&random[40..56])?;
    candidate.request_id = uuid_v4_from_bytes(&random[56..72])?;
    candidate.device_id.clear();
    candidate.install_id.clear();
    candidate.klink_egdi.clear();
    candidate.ttreq.clear();
    candidate.store_region.clear();
    candidate.store_region_src.clear();
    candidate.last_device_heartbeat_at = 0;
    candidate.last_device_heartbeat_attempt_at = 0;
    candidate.created_at = go_time_from_unix_ms(created_at_ms)?;
    candidate.registered_at = GoTime::default();

    if candidate.cdid == rejected.cdid
        || candidate.openudid == rejected.openudid
        || candidate.clientudid == rejected.clientudid
        || candidate.oaid == rejected.oaid
        || candidate.request_id == rejected.request_id
    {
        return Err(CoreError::new(
            ErrorCode::DeviceRegistration,
            "runtime.series_batch.recovery_identity_not_fresh",
        ));
    }
    candidate.validate()?;
    Ok(candidate)
}

fn uuid_v4_from_bytes(raw: &[u8]) -> Result<String, CoreError> {
    let mut bytes: [u8; 16] = raw.try_into().map_err(|_| {
        CoreError::new(
            ErrorCode::DeviceRegistration,
            "runtime.series_batch.recovery_uuid_length",
        )
    })?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let encoded = lower_hex(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &encoded[0..8],
        &encoded[8..12],
        &encoded[12..16],
        &encoded[16..20],
        &encoded[20..32]
    ))
}

fn lower_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        output.push(char::from(DIGITS[usize::from(byte >> 4)]));
        output.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    output
}

fn go_time_from_unix_ms(timestamp_ms: i64) -> Result<GoTime, CoreError> {
    if timestamp_ms <= 0 {
        return Err(CoreError::new(
            ErrorCode::DeviceRegistration,
            "runtime.series_batch.profile_timestamp",
        ));
    }
    let seconds = timestamp_ms.div_euclid(1_000);
    let millis = timestamp_ms.rem_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);

    // Inverse of the Gregorian civil-date conversion used by GoTime validation.
    let shifted_days = days + 719_468;
    let era = shifted_days.div_euclid(146_097);
    let day_of_era = shifted_days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    if !(1..=9_999).contains(&year) {
        return Err(CoreError::new(
            ErrorCode::DeviceRegistration,
            "runtime.series_batch.profile_timestamp_range",
        ));
    }

    let hour = day_seconds / 3_600;
    let minute = (day_seconds % 3_600) / 60;
    let second = day_seconds % 60;
    let fractional = if millis == 0 {
        String::new()
    } else {
        format!(".{millis:03}")
    };
    let rfc3339 =
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{fractional}Z");
    GoTime::parse(rfc3339).map_err(|_| {
        CoreError::new(
            ErrorCode::DeviceRegistration,
            "runtime.series_batch.profile_timestamp",
        )
    })
}

fn merge_series_batch_signature_headers(
    request: &mut HttpRequest,
    signature_headers: Vec<(String, String)>,
) -> Result<(), CoreError> {
    for (name, value) in signature_headers {
        if !valid_series_batch_header_name(&name)
            || value.trim().is_empty()
            || value.contains('\r')
            || value.contains('\n')
        {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "runtime.series_batch.signature_header",
            ));
        }
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "authorization"
                | "proxy-authorization"
                | "cookie"
                | "set-cookie"
                | "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
        ) {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "runtime.series_batch.signature_header_forbidden",
            ));
        }
        if let Some((_, current)) = request
            .headers
            .iter_mut()
            .find(|(current_name, _)| current_name.eq_ignore_ascii_case(&name))
        {
            *current = value;
        } else {
            request.headers.push((name, value));
        }
    }
    request.signed = true;
    Ok(())
}

fn valid_series_batch_header_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&byte))
}

fn series_batch_api_backup_allowed(protocol: &V103CatalogProtocol) -> bool {
    protocol.api_origin.trim().trim_end_matches('/') == V103_PRIMARY_API_ORIGIN
}

fn series_batch_transport_retryable(error: &CoreError) -> bool {
    let code = error.code();
    code.as_str() == ErrorCode::Transport || code.as_str() == ErrorCode::Timeout
}

fn series_batch_fallback_response_retryable(body: &[u8]) -> bool {
    if body.iter().all(u8::is_ascii_whitespace) {
        return true;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    let code = match value.get("code") {
        Some(serde_json::Value::String(code)) => code.clone(),
        Some(serde_json::Value::Number(code)) => code.to_string(),
        _ => String::new(),
    };
    code == "101116"
}

fn series_batch_api_backup_response_eligible(response: &HttpResponse) -> bool {
    response.status >= 500
        || ((200..300).contains(&response.status)
            && series_batch_fallback_response_retryable(&response.body))
}

fn series_batch_legacy_fallback_eligible(response: &HttpResponse) -> bool {
    response.status == 404
        || response.status == 405
        || ((200..300).contains(&response.status)
            && series_batch_fallback_response_retryable(&response.body))
}

/// Builds only the pinned legacy POST form of multi_video_detail. It preserves
/// the validated JSON body and uses the configured origin plus an allowlisted route.
fn build_legacy_series_batch_request(
    protocol: &V103CatalogProtocol,
    profile: &DeviceProfile,
    primary_request: &HttpRequest,
    timestamp_ms: u64,
) -> Result<HttpRequest, CoreError> {
    profile.validate()?;
    let origin = protocol.api_origin.trim().trim_end_matches('/');
    if origin.is_empty() || timestamp_ms == 0 {
        return Err(CoreError::new(
            ErrorCode::Protocol,
            "runtime.series_batch.legacy_origin",
        ));
    }
    let (base, _) = primary_request.url.split_once('?').ok_or_else(|| {
        CoreError::new(
            ErrorCode::Protocol,
            "runtime.series_batch.legacy_primary_url",
        )
    })?;
    let path = base.strip_prefix(origin).ok_or_else(|| {
        CoreError::new(
            ErrorCode::Protocol,
            "runtime.series_batch.legacy_primary_origin",
        )
    })?;
    if path != V103_SERIES_BATCH_PATH {
        return Err(CoreError::new(
            ErrorCode::Protocol,
            "runtime.series_batch.legacy_route_not_allowed",
        ));
    }
    let (device_kind, pad_flag) = match protocol.device_type.as_str() {
        "" | "phone" => ("phone", "0"),
        "pad" => ("pad", "1"),
        _ => {
            return Err(CoreError::new(
                ErrorCode::Protocol,
                "runtime.series_batch.legacy_device_type",
            ));
        }
    };
    let mut pairs = vec![
        ("iid".to_owned(), profile.install_id.clone()),
        ("device_id".to_owned(), profile.device_id.clone()),
        ("ac".to_owned(), "wifi".to_owned()),
        ("channel".to_owned(), profile.device.channel.clone()),
        ("aid".to_owned(), "8662".to_owned()),
        ("app_name".to_owned(), "novelread".to_owned()),
        ("cdid".to_owned(), profile.cdid.clone()),
        ("version_code".to_owned(), "73932".to_owned()),
        ("version_name".to_owned(), "7.3.9.32".to_owned()),
        ("device_platform".to_owned(), "android".to_owned()),
        ("os".to_owned(), "android".to_owned()),
        ("ssmix".to_owned(), "a".to_owned()),
        ("device_type".to_owned(), profile.device.model.clone()),
        ("device_brand".to_owned(), profile.device.brand.clone()),
        ("language".to_owned(), "zh".to_owned()),
        ("os_api".to_owned(), profile.device.os_api.to_string()),
        ("os_version".to_owned(), profile.device.os_version.clone()),
        ("manifest_version_code".to_owned(), "73932".to_owned()),
        ("resolution".to_owned(), profile.device.resolution.clone()),
        ("dpi".to_owned(), profile.device.dpi.to_string()),
        ("update_version_code".to_owned(), "73932".to_owned()),
        ("host_abi".to_owned(), "arm64-v8a".to_owned()),
        ("dragon_device_type".to_owned(), device_kind.to_owned()),
        ("pv_player".to_owned(), "73932".to_owned()),
        ("compliance_status".to_owned(), "0".to_owned()),
        ("need_personal_recommend".to_owned(), "1".to_owned()),
        ("player_so_load".to_owned(), "1".to_owned()),
        ("is_android_pad_screen".to_owned(), pad_flag.to_owned()),
        ("openudid".to_owned(), profile.openudid.clone()),
    ];
    pairs.push(("ts".to_owned(), (timestamp_ms / 1000).to_string()));
    pairs.push(("_rticket".to_owned(), timestamp_ms.to_string()));
    let query = pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", encode_series_batch_query_component(value)))
        .collect::<Vec<_>>()
        .join("&");
    let body = primary_request.body.clone().ok_or_else(|| {
        CoreError::new(
            ErrorCode::Protocol,
            "runtime.series_batch.legacy_body_missing",
        )
    })?;
    let mut headers = primary_request.headers.clone();
    let new_request_id = format!("{timestamp_ms}-0");
    if let Some((_, value)) = headers
        .iter_mut()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-reading-request"))
    {
        *value = new_request_id;
    } else {
        headers.push(("X-Reading-Request".to_owned(), new_request_id));
    }
    Ok(HttpRequest {
        method: "POST".to_owned(),
        url: format!("{origin}{V103_SERIES_BATCH_PATH}?{query}"),
        headers,
        body: Some(body),
        signed: true,
    })
}

fn encode_series_batch_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte == b' ' {
            encoded.push('+');
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Core facade joining bounded transport, adapter shutdown and operation
/// lifetime. No network adapter, worker or RPC listener is created implicitly.
pub struct CoreRuntime<T: ManagedRoundTripper> {
    runtime: Runtime,
    http: HttpClient<T>,
    transport: Arc<T>,
    resolved_config: ResolvedConfig,
}

impl<T: ManagedRoundTripper> CoreRuntime<T> {
    pub fn new(
        transport: Arc<T>,
        config: CoreConfig,
        runtime_limits: RuntimeLimits,
    ) -> Result<Self, CoreError> {
        let resolved = config.resolve()?;
        let timeout = resolved.request_timeout_ms;
        let response_bytes = usize::try_from(resolved.max_response_body_bytes)
            .map_err(|_| CoreError::new(ErrorCode::InvalidArgument, "runtime.config.response"))?;
        let request_bytes = usize::try_from(resolved.max_request_body_bytes)
            .map_err(|_| CoreError::new(ErrorCode::InvalidArgument, "runtime.config.request"))?;
        let concurrent = usize::try_from(resolved.max_concurrent_requests)
            .map_err(|_| CoreError::new(ErrorCode::InvalidArgument, "runtime.config.concurrent"))?;
        let budget = usize::try_from(resolved.request_budget)
            .map_err(|_| CoreError::new(ErrorCode::InvalidArgument, "runtime.config.budget"))?;
        let limits = TransportLimits {
            request_timeout_ms: timeout,
            max_response_body_bytes: response_bytes,
            max_request_body_bytes: request_bytes,
            max_concurrent_requests: concurrent,
            ..TransportLimits::default()
        };
        let http = HttpClient::new(Arc::clone(&transport), limits)?;
        let runtime = Runtime::new(runtime_limits, budget)
            .map_err(|error| error.into_core_error("runtime.new"))?;
        Ok(Self {
            runtime,
            http,
            transport,
            resolved_config: resolved,
        })
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    pub fn resolved_config(&self) -> ResolvedConfig {
        self.resolved_config
    }

    pub fn shared_active_requests(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        self.http.shared_active_requests()
    }

    /// Updates the live HTTP timeout without reconstructing the runtime.
    pub fn set_request_timeout_ms(&self, timeout_ms: u64) -> Result<(), CoreError> {
        self.http.set_request_timeout_ms(timeout_ms)
    }

    pub fn begin_operation(&self) -> Result<CoreOperation<'_, T>, CoreError> {
        let lease = self
            .runtime
            .begin_operation()
            .map_err(|error| error.into_core_error("runtime.begin_operation"))?;
        let series_batch_request_budget_limit =
            usize::try_from(self.resolved_config.series_batch_request_budget).map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    "runtime.config.series_batch_budget",
                )
            })?;
        Ok(CoreOperation {
            http: &self.http,
            lease,
            series_batch_request_budget_limit,
        })
    }

    /// Convenience for a single-exchange operation. Multi-request callers
    /// should hold one CoreOperation so all exchanges share the same budget.
    pub fn execute(
        &self,
        request: &HttpRequest,
        redirect_policy: RedirectPolicy,
    ) -> Result<HttpResponse, CoreError> {
        self.begin_operation()?.execute(request, redirect_policy)
    }

    pub fn execute_signed<B: SignatureBackend>(
        &self,
        signer: &V103Signer<B>,
        input: &SigningInput,
    ) -> Result<HttpResponse, CoreError> {
        self.begin_operation()?.execute_signed(signer, input)
    }

    pub fn execute_signed_request<B: SignatureBackend>(
        &self,
        signer: &V103Signer<B>,
        request: &HttpRequest,
        profile: &DeviceProfile,
        family: core_protocol::SigningFamily,
    ) -> Result<HttpResponse, CoreError> {
        self.begin_operation()?
            .execute_signed_request(signer, request, profile, family)
    }

    pub fn close(&self, grace: Duration) -> bool {
        // First reject new operations and signal cancellation. Then actively
        // close the transport to unblock reads/writes before waiting for leases.
        let _ = self.runtime.close(Duration::ZERO);
        self.transport.close();
        self.runtime.close(grace)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PrefetchEnqueue, PrefetchRequest, Runtime, RuntimeError, RuntimeLimits,
        merge_allowlisted_guest_cookies, valid_guest_cookie_value,
    };
    use core_protocol::V103CatalogProtocol;
    use std::time::Duration;

    #[test]
    fn m8_guest_cookie_allowlist_is_case_insensitive_and_ignores_invalid_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/m8/guest_cookie_cases.json"))?;
        let required_cases = [
            "mixed_case_allowlisted_names",
            "empty_values_preserve_existing",
            "oversized_values_preserve_existing",
            "control_characters_preserve_existing",
            "semicolon_parsed_value_rejected_by_validator",
            "non_allowlisted_cookie_ignored",
            "quoted_set_cookie_value_is_unquoted",
            "quoted_inner_whitespace_is_preserved",
            "unquoted_leading_value_whitespace_is_preserved",
            "unquoted_trailing_pair_whitespace_is_trimmed",
            "set_cookie_attributes_are_not_part_of_value",
            "invalid_cookie_octets_preserve_existing",
        ];
        let cases = fixture["cases"]
            .as_array()
            .ok_or_else(|| std::io::Error::other("M8 guest-cookie cases are missing"))?;
        for required in required_cases {
            if !cases
                .iter()
                .any(|case| case["id"].as_str() == Some(required))
            {
                return Err(std::io::Error::other(format!(
                    "M8 guest-cookie fixture is missing case {required}"
                ))
                .into());
            }
        }
        if fixture["max_value_bytes"].as_u64() != Some(4096) {
            return Err(std::io::Error::other("M8 guest-cookie byte cap changed").into());
        }

        let mut profile = series_batch_test_profile(false)?;
        profile.ttreq = "old-ttreq".to_owned();
        profile.store_region = "old-region".to_owned();
        profile.store_region_src = "old-source".to_owned();
        let oversized = format!("STORE-REGION={}; Path=/", "x".repeat(4097));
        let control = "store-region-src=bad\u{0001}value; Path=/".to_owned();
        let headers = vec![
            (
                "sEt-CoOkIe".to_owned(),
                "TtReQ=fresh-ttreq; Path=/".to_owned(),
            ),
            (
                "SET-COOKIE".to_owned(),
                "StOrE-ReGiOn=fresh-region; Path=/".to_owned(),
            ),
            (
                "Set-Cookie".to_owned(),
                "STORE-REGION-SRC=fresh-source; Path=/".to_owned(),
            ),
            ("Set-Cookie".to_owned(), "TTREQ=; Path=/".to_owned()),
            ("Set-Cookie".to_owned(), "STORE-REGION=; Path=/".to_owned()),
            ("Set-Cookie".to_owned(), oversized),
            ("Set-Cookie".to_owned(), control),
            (
                "Set-Cookie".to_owned(),
                "session=synthetic-session; Path=/".to_owned(),
            ),
        ];

        merge_allowlisted_guest_cookies(&mut profile, &headers)?;
        assert_eq!(profile.ttreq, "fresh-ttreq");
        assert_eq!(profile.store_region, "fresh-region");
        assert_eq!(profile.store_region_src, "fresh-source");
        assert!(!valid_guest_cookie_value(""));
        assert!(!valid_guest_cookie_value(&"x".repeat(4097)));
        assert!(!valid_guest_cookie_value("bad\u{0001}value"));
        // Validator-level check for an already-parsed http.Cookie.Value; raw Set-Cookie
        // semicolons are parsed as attribute delimiters upstream.
        assert!(!valid_guest_cookie_value("bad;value"));
        assert!(valid_guest_cookie_value("synthetic-valid-value"));
        Ok(())
    }

    #[test]
    fn m8_guest_cookie_parser_matches_go_response_cookies_semantics()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/m8/guest_cookie_cases.json"))?;
        let cases = fixture["cases"]
            .as_array()
            .ok_or_else(|| std::io::Error::other("M8 guest-cookie cases are missing"))?;

        let vectors = [
            (
                "quoted_set_cookie_value_is_unquoted",
                "ttreq",
                r#"ttreq="quoted-value"; Path=/; Secure"#,
                Some("quoted-value"),
            ),
            (
                "quoted_inner_whitespace_is_preserved",
                "ttreq",
                r#"ttreq=" value with spaces "; Path=/"#,
                Some(" value with spaces "),
            ),
            (
                "unquoted_leading_value_whitespace_is_preserved",
                "store-region",
                "store-region= leading-region ; Path=/",
                Some(" leading-region"),
            ),
            (
                "unquoted_trailing_pair_whitespace_is_trimmed",
                "store-region-src",
                "store-region-src=trailing-region   ; Path=/",
                Some("trailing-region"),
            ),
            (
                "set_cookie_attributes_are_not_part_of_value",
                "ttreq",
                "ttreq=attribute-value; Path=/; HttpOnly",
                Some("attribute-value"),
            ),
            (
                "invalid_cookie_octets_preserve_existing",
                "ttreq",
                r"ttreq=bad\value; Path=/",
                None,
            ),
        ];

        for (case_id, field, header, expected_value) in vectors {
            let case = cases
                .iter()
                .find(|case| case["id"].as_str() == Some(case_id))
                .ok_or_else(|| std::io::Error::other(format!("missing fixture case {case_id}")))?;
            assert_eq!(case["field"].as_str(), Some(field));
            assert_eq!(case["input_header"].as_str(), Some(header));
            assert_eq!(case["expected_value"].as_str(), expected_value);

            let mut profile = series_batch_test_profile(false)?;
            profile.ttreq = "old-ttreq".to_owned();
            profile.store_region = "old-region".to_owned();
            profile.store_region_src = "old-source".to_owned();
            merge_allowlisted_guest_cookies(
                &mut profile,
                &[("Set-Cookie".to_owned(), header.to_owned())],
            )?;

            let actual = match field {
                "ttreq" => profile.ttreq.as_str(),
                "store-region" => profile.store_region.as_str(),
                "store-region-src" => profile.store_region_src.as_str(),
                _ => return Err(std::io::Error::other("unknown fixture cookie field").into()),
            };
            let prior = match field {
                "ttreq" => "old-ttreq",
                "store-region" => "old-region",
                "store-region-src" => "old-source",
                _ => "",
            };
            assert_eq!(actual, expected_value.unwrap_or(prior));
        }

        assert!(valid_guest_cookie_value("value with spaces"));
        assert!(!valid_guest_cookie_value(r"value\with-backslash"));
        assert!(!valid_guest_cookie_value("non-ascii-é"));
        Ok(())
    }

    #[test]
    fn operation_slots_are_bounded_and_close_cancels_before_waiting()
    -> Result<(), Box<dyn std::error::Error>> {
        let limits = RuntimeLimits {
            max_concurrent_operations: 1,
            ..RuntimeLimits::default()
        };
        let runtime = Runtime::new(limits, 8)?;
        runtime.cache_insert("shutdown-cache".to_owned(), b"data".to_vec())?;
        runtime.enqueue_prefetch(PrefetchRequest {
            key: "shutdown-prefetch".to_owned(),
            estimated_bytes: 4,
            priority: 1,
        })?;
        let lease = runtime.begin_operation()?;
        let context = lease.context();
        assert!(matches!(
            runtime.begin_operation(),
            Err(RuntimeError::Saturated)
        ));
        assert!(!context.is_cancelled());
        assert!(!runtime.close(Duration::ZERO));
        assert!(context.is_cancelled());
        assert_eq!(runtime.cache_stats().entries, 0);
        assert_eq!(runtime.prefetch_stats().queued, 0);
        drop(lease);
        assert!(context.is_cancelled());
        assert!(runtime.close(Duration::from_millis(20)));
        assert_eq!(runtime.cache_stats().entries, 0);
        assert_eq!(runtime.prefetch_stats().queued, 0);
        assert!(matches!(
            runtime.begin_operation(),
            Err(RuntimeError::Closed)
        ));
        Ok(())
    }

    #[test]
    fn cache_evicts_oldest_and_rejects_oversized_values() -> Result<(), Box<dyn std::error::Error>>
    {
        let limits = RuntimeLimits {
            max_cache_entries: 2,
            max_cache_bytes: 4,
            ..RuntimeLimits::default()
        };
        let runtime = Runtime::new(limits, 8)?;
        runtime.cache_insert("a".to_owned(), b"aa".to_vec())?;
        runtime.cache_insert("b".to_owned(), b"bb".to_vec())?;
        assert_eq!(runtime.cache_get("a"), Some(b"aa".to_vec()));
        runtime.cache_insert("c".to_owned(), b"cc".to_vec())?;
        assert_eq!(runtime.cache_get("b"), None);
        assert_eq!(runtime.cache_get("a"), Some(b"aa".to_vec()));
        assert!(matches!(
            runtime.cache_insert("large".to_owned(), b"12345".to_vec()),
            Err(RuntimeError::ValueTooLarge)
        ));
        assert_eq!(runtime.cache_stats().bytes, 4);
        Ok(())
    }

    #[test]
    fn prefetch_queue_is_bounded_deduplicated_and_priority_ordered()
    -> Result<(), Box<dyn std::error::Error>> {
        let limits = RuntimeLimits {
            max_prefetch_items: 2,
            max_prefetch_bytes: 10,
            ..RuntimeLimits::default()
        };
        let runtime = Runtime::new(limits, 8)?;
        assert_eq!(
            runtime.enqueue_prefetch(PrefetchRequest {
                key: "first".to_owned(),
                estimated_bytes: 5,
                priority: 1,
            })?,
            PrefetchEnqueue::Queued
        );
        assert_eq!(
            runtime.enqueue_prefetch(PrefetchRequest {
                key: "first".to_owned(),
                estimated_bytes: 5,
                priority: 1,
            })?,
            PrefetchEnqueue::AlreadyOutstanding
        );
        runtime.enqueue_prefetch(PrefetchRequest {
            key: "urgent".to_owned(),
            estimated_bytes: 5,
            priority: 9,
        })?;
        assert!(matches!(
            runtime.enqueue_prefetch(PrefetchRequest {
                key: "overflow".to_owned(),
                estimated_bytes: 1,
                priority: 0,
            }),
            Err(RuntimeError::PrefetchQueueFull)
        ));
        let next = runtime.take_next_prefetch();
        let work = next.ok_or_else(|| std::io::Error::other("prefetch item missing"))?;
        assert_eq!(work.request().key, "urgent");
        assert!(runtime.complete_prefetch("urgent"));
        assert!(!runtime.complete_prefetch("first"));
        assert_eq!(runtime.cancel_prefetch(), 1);
        assert_eq!(runtime.prefetch_stats().reserved_bytes, 0);
        Ok(())
    }

    #[test]
    fn cancel_prefetch_cancels_in_flight_host_work() -> Result<(), Box<dyn std::error::Error>> {
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        runtime.enqueue_prefetch(PrefetchRequest {
            key: "cancel-me".to_owned(),
            estimated_bytes: 1024,
            priority: 1,
        })?;
        let work = runtime
            .take_next_prefetch()
            .ok_or_else(|| std::io::Error::other("prefetch item missing"))?;
        let cancellation = work.cancellation_token().clone();
        assert!(!cancellation.is_cancelled());
        assert_eq!(runtime.cancel_prefetch(), 1);
        assert!(cancellation.is_cancelled());
        assert_eq!(runtime.prefetch_stats().reserved_bytes, 0);
        Ok(())
    }

    struct FakeTransport {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl core_protocol::RoundTripper for FakeTransport {
        fn round_trip(
            &self,
            request: &core_protocol::HttpRequest,
            cancel: &core_protocol::CancellationToken,
            _deadline: std::time::Instant,
            _limits: core_protocol::TransportLimits,
        ) -> Result<core_protocol::HttpResponse, core_model::CoreError> {
            if cancel.is_cancelled() || self.closed.load(std::sync::atomic::Ordering::Acquire) {
                return Err(core_model::CoreError::new(
                    core_model::ErrorCode::Canceled,
                    "fake.cancelled",
                ));
            }
            if request.signed
                && !request.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("x-synthetic-signature") && value == "fixture"
                })
            {
                return Err(core_model::CoreError::new(
                    core_model::ErrorCode::SignatureInvalid,
                    "fake.signature_missing",
                ));
            }
            self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            Ok(core_protocol::HttpResponse {
                status: 200,
                final_url: request.url.clone(),
                headers: Vec::new(),
                body: b"synthetic".to_vec(),
            })
        }
    }

    impl super::ManagedRoundTripper for FakeTransport {
        fn close(&self) {
            self.closed
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    struct FakeSignatureBackend {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl core_protocol::SignatureBackend for FakeSignatureBackend {
        fn sign(
            &self,
            input: &core_protocol::SigningInput,
            cancel: &core_protocol::CancellationToken,
        ) -> Result<core_protocol::Signature, core_model::CoreError> {
            if cancel.is_cancelled() {
                return Err(core_model::CoreError::new(
                    core_model::ErrorCode::Canceled,
                    "fake.signer.cancelled",
                ));
            }
            self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            Ok(core_protocol::Signature {
                url: input.url.clone(),
                headers: vec![("x-synthetic-signature".to_owned(), "fixture".to_owned())],
            })
        }
    }

    #[test]
    fn core_facade_uses_the_bounded_transport_without_constructor_io()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let transport = std::sync::Arc::new(FakeTransport {
            calls: std::sync::Arc::clone(&calls),
            closed: std::sync::Arc::clone(&closed),
        });
        let client = super::CoreRuntime::new(
            std::sync::Arc::clone(&transport),
            core_model::CoreConfig {
                request_budget: 1,
                ..core_model::CoreConfig::default()
            },
            RuntimeLimits::default(),
        )?;
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 0);
        assert_eq!(client.runtime().active_operations(), 0);
        let request = core_protocol::HttpRequest {
            method: "GET".to_owned(),
            url: "https://synthetic.invalid/resource".to_owned(),
            headers: Vec::new(),
            body: None,
            signed: false,
        };
        let signer_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
            calls: std::sync::Arc::clone(&signer_calls),
        });
        let signed_input = core_protocol::SigningInput {
            method: "GET".to_owned(),
            url: "https://api.example.invalid/reading/bookapi/search/suggest/v1/?q=x&ts=1700000000&_rticket=1700000000123".to_owned(),
            body: None,
            profile: core_model::DeviceProfile {
                device_id: "12345".to_owned(),
                ..core_model::DeviceProfile::default()
            },
            family: core_protocol::SigningFamily::MobileSignV3,
        };
        let operation = client.begin_operation()?;
        assert_eq!(client.runtime().active_operations(), 1);
        let response = operation.execute_signed(&signer, &signed_input)?;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"synthetic");
        assert_eq!(signer_calls.load(std::sync::atomic::Ordering::Acquire), 1);
        assert!(
            operation
                .execute(&request, core_protocol::RedirectPolicy::Deny)
                .is_err()
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 1);
        drop(operation);
        assert_eq!(client.runtime().active_operations(), 0);
        assert!(client.close(Duration::from_millis(10)));
        assert!(closed.load(std::sync::atomic::Ordering::Acquire));
        assert!(
            client
                .execute(&request, core_protocol::RedirectPolicy::Deny)
                .is_err()
        );
        Ok(())
    }

    struct RecordingRegistrationEncoder {
        captures: std::sync::Arc<std::sync::Mutex<Vec<core_model::DeviceProfile>>>,
        inner: core_protocol::V103RegistrationEnvelopeEncoder,
    }

    impl core_protocol::RegistrationEnvelopeEncoder for RecordingRegistrationEncoder {
        fn encode_registration(
            &self,
            profile: &core_model::DeviceProfile,
            generated_at_unix_ms: i64,
        ) -> Result<Vec<u8>, core_model::CoreError> {
            super::lock_unpoison(&self.captures).push(profile.clone());
            self.inner
                .encode_registration(profile, generated_at_unix_ms)
        }

        fn encode_heartbeat(
            &self,
            profile: &core_model::DeviceProfile,
            generated_at_unix_ms: i64,
        ) -> Result<Vec<u8>, core_model::CoreError> {
            self.inner.encode_heartbeat(profile, generated_at_unix_ms)
        }

        fn x_ss_stub(&self, body: &[u8]) -> Result<String, core_model::CoreError> {
            self.inner.x_ss_stub(body)
        }
    }

    struct SeriesBatchFakeTransport {
        closed: std::sync::atomic::AtomicBool,
        primary_batch_calls: std::sync::atomic::AtomicUsize,
        registration_calls: std::sync::atomic::AtomicUsize,
        device_rejection_mode: bool,
        device_rejection_codes: std::sync::Mutex<Vec<u32>>,
        heartbeat_body: std::sync::Mutex<Option<Vec<u8>>>,
        requests: std::sync::Mutex<Vec<core_protocol::HttpRequest>>,
    }

    impl SeriesBatchFakeTransport {
        fn new() -> Self {
            Self {
                closed: std::sync::atomic::AtomicBool::new(false),
                primary_batch_calls: std::sync::atomic::AtomicUsize::new(0),
                registration_calls: std::sync::atomic::AtomicUsize::new(0),
                device_rejection_mode: false,
                device_rejection_codes: std::sync::Mutex::new(Vec::new()),
                heartbeat_body: std::sync::Mutex::new(None),
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }
        fn with_device_rejections(codes: Vec<u32>) -> Self {
            Self {
                closed: std::sync::atomic::AtomicBool::new(false),
                primary_batch_calls: std::sync::atomic::AtomicUsize::new(0),
                registration_calls: std::sync::atomic::AtomicUsize::new(0),
                device_rejection_mode: true,
                device_rejection_codes: std::sync::Mutex::new(codes),
                heartbeat_body: std::sync::Mutex::new(None),
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }
        fn with_heartbeat_body(body: Vec<u8>) -> Self {
            Self {
                heartbeat_body: std::sync::Mutex::new(Some(body)),
                ..Self::new()
            }
        }

        fn requests(&self) -> Result<Vec<core_protocol::HttpRequest>, std::io::Error> {
            self.requests
                .lock()
                .map(|requests| requests.clone())
                .map_err(|_| std::io::Error::other("SeriesBatch request mutex poisoned"))
        }
    }

    fn series_batch_fixture_response(
        request: &core_protocol::HttpRequest,
    ) -> Result<Vec<u8>, core_model::CoreError> {
        let body = request.body.as_deref().ok_or_else(|| {
            core_model::CoreError::new(
                core_model::ErrorCode::Protocol,
                "test.series_batch.body_missing",
            )
        })?;
        let value = serde_json::from_slice::<serde_json::Value>(body).map_err(|_| {
            core_model::CoreError::new(
                core_model::ErrorCode::Protocol,
                "test.series_batch.body_invalid",
            )
        })?;
        let raw_ids = value
            .get("series_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                core_model::CoreError::new(
                    core_model::ErrorCode::Protocol,
                    "test.series_batch.ids_missing",
                )
            })?;
        let mut data = serde_json::Map::new();
        for id in raw_ids.split(',') {
            let row_id = id.to_owned();
            let title = format!("Synthetic {id}");
            data.insert(
                row_id.clone(),
                serde_json::json!({
                    "video_data": [{
                        "series_id_str": row_id,
                        "series_title": title,
                        "series_intro": "",
                        "series_cover": "",
                        "episode_cnt": 0
                    }],
                    "video_relate_book": null
                }),
            );
        }
        serde_json::to_vec(&serde_json::json!({"code":0,"data":data})).map_err(|_| {
            core_model::CoreError::new(
                core_model::ErrorCode::Protocol,
                "test.series_batch.response_encode",
            )
        })
    }

    impl core_protocol::RoundTripper for SeriesBatchFakeTransport {
        fn round_trip(
            &self,
            request: &core_protocol::HttpRequest,
            cancel: &core_protocol::CancellationToken,
            _deadline: std::time::Instant,
            _limits: core_protocol::TransportLimits,
        ) -> Result<core_protocol::HttpResponse, core_model::CoreError> {
            use std::sync::atomic::Ordering;
            if cancel.is_cancelled() || self.closed.load(Ordering::Acquire) {
                return Err(core_model::CoreError::new(
                    core_model::ErrorCode::Canceled,
                    "test.series_batch.cancelled",
                ));
            }
            if request.signed
                && request
                    .url
                    .contains("/novel/player/multi_video_detail/player/v1")
                && !request.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("x-synthetic-signature") && value == "fixture"
                })
            {
                return Err(core_model::CoreError::new(
                    core_model::ErrorCode::SignatureInvalid,
                    "test.series_batch.signature_missing",
                ));
            }
            self.requests
                .lock()
                .map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::Transport,
                        "test.series_batch.requests_lock",
                    )
                })?
                .push(request.clone());

            let response = if request.url.contains("/service/2/device_register/") {
                let heartbeat_body = super::lock_unpoison(&self.heartbeat_body).take();
                if let Some(body) = heartbeat_body {
                    core_protocol::HttpResponse {
                        status: 200,
                        final_url: request.url.clone(),
                        headers: vec![
                            (
                                "Set-Cookie".to_owned(),
                                "ttreq=heartbeat-ttreq; Path=/".to_owned(),
                            ),
                            (
                                "Set-Cookie".to_owned(),
                                "store-region=heartbeat-region; Path=/".to_owned(),
                            ),
                            (
                                "Set-Cookie".to_owned(),
                                "store-region-src=heartbeat-source; Path=/".to_owned(),
                            ),
                            (
                                "Set-Cookie".to_owned(),
                                "unrelated=must-not-persist; Path=/".to_owned(),
                            ),
                        ],
                        body,
                    }
                } else {
                    let attempt = self.registration_calls.fetch_add(1, Ordering::AcqRel);
                    let (device_id, install_id) = if attempt == 0 {
                        ("7100000000000101", "7200000000000202")
                    } else {
                        ("7100000000000102", "7200000000000203")
                    };
                    core_protocol::HttpResponse {
                        status: 200,
                        final_url: request.url.clone(),
                        headers: vec![
                            ("Set-Cookie".to_owned(), "ttreq=synthetic-ttreq; Path=/".to_owned()),
                            ("Set-Cookie".to_owned(), "store-region=synthetic-region; Path=/".to_owned()),
                            ("Set-Cookie".to_owned(), "store-region-src=synthetic-source; Path=/".to_owned()),
                            ("Set-Cookie".to_owned(), "unrelated=must-not-persist; Path=/".to_owned()),
                        ],
                        body: format!(r#"{{"code":0,"device_id_str":"{device_id}","install_id_str":"{install_id}","klink_egdi":"synthetic-egdi"}}"#).into_bytes(),
                    }
                }
            } else if request.url.contains("/service/2/app_alert_check/") {
                core_protocol::HttpResponse {
                    status: 200,
                    final_url: request.url.clone(),
                    headers: Vec::new(),
                    body: br#"{"success":true}"#.to_vec(),
                }
            } else if request
                .url
                .contains("/novel/player/multi_video_detail/player/v1")
            {
                let query = request
                    .url
                    .split_once('?')
                    .map(|(_, query)| query)
                    .unwrap_or_default();
                let is_legacy = query
                    .split('&')
                    .any(|pair| pair.split_once('=').is_some_and(|(name, _)| name == "ts"));
                let rejection_code = {
                    let mut codes = self.device_rejection_codes.lock().map_err(|_| {
                        core_model::CoreError::new(
                            core_model::ErrorCode::Transport,
                            "test.series_batch.rejection_lock",
                        )
                    })?;
                    if codes.is_empty() {
                        None
                    } else {
                        Some(codes.remove(0))
                    }
                };
                if let Some(code) = rejection_code {
                    self.primary_batch_calls.fetch_add(1, Ordering::AcqRel);
                    core_protocol::HttpResponse {
                        status: 200,
                        final_url: request.url.clone(),
                        headers: Vec::new(),
                        body: format!(r#"{{"code":0,"BaseResp":{{"StatusCode":{code}}}}}"#)
                            .into_bytes(),
                    }
                } else if self.device_rejection_mode
                    || request
                        .url
                        .starts_with("https://api3-normal-sinfonlinea.fqnovel.com/")
                    || is_legacy
                {
                    core_protocol::HttpResponse {
                        status: 200,
                        final_url: request.url.clone(),
                        headers: Vec::new(),
                        body: series_batch_fixture_response(request)?,
                    }
                } else {
                    let attempt = self.primary_batch_calls.fetch_add(1, Ordering::AcqRel);
                    core_protocol::HttpResponse {
                        status: if attempt == 0 { 503 } else { 404 },
                        final_url: request.url.clone(),
                        headers: Vec::new(),
                        body: Vec::new(),
                    }
                }
            } else {
                return Err(core_model::CoreError::new(
                    core_model::ErrorCode::Transport,
                    "test.series_batch.unexpected_url",
                ));
            };
            Ok(response)
        }
    }

    impl super::ManagedRoundTripper for SeriesBatchFakeTransport {
        fn close(&self) {
            self.closed
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    #[derive(Default)]
    struct SeriesBatchTestLifecycleState {
        profile: Option<core_model::DeviceProfile>,
        generation: u64,
        recovery_in_flight: Option<u64>,
        activated: std::collections::HashSet<(String, String)>,
        registration_calls: usize,
        heartbeat_calls: usize,
        activation_calls: usize,
        recovery_calls: usize,
        heartbeat_due: bool,
    }

    struct SeriesBatchTestLifecycle {
        state: std::sync::Mutex<SeriesBatchTestLifecycleState>,
        recovery_changed: std::sync::Condvar,
    }

    impl SeriesBatchTestLifecycle {
        fn new(profile: Option<core_model::DeviceProfile>) -> Self {
            Self {
                state: std::sync::Mutex::new(SeriesBatchTestLifecycleState {
                    profile,
                    ..SeriesBatchTestLifecycleState::default()
                }),
                recovery_changed: std::sync::Condvar::new(),
            }
        }
        fn set_heartbeat_due(&self) -> Result<(), std::io::Error> {
            self.state
                .lock()
                .map_err(|_| std::io::Error::other("lifecycle state poisoned"))?
                .heartbeat_due = true;
            Ok(())
        }
        fn stats(&self) -> Result<(usize, usize, usize, usize), std::io::Error> {
            let s = self
                .state
                .lock()
                .map_err(|_| std::io::Error::other("lifecycle state poisoned"))?;
            Ok((
                s.registration_calls,
                s.heartbeat_calls,
                s.activation_calls,
                s.recovery_calls,
            ))
        }
    }

    impl super::SeriesBatchDeviceLifecycleHost for SeriesBatchTestLifecycle {
        fn prepare_profile(
            &self,
            candidate: &core_model::DeviceProfile,
            now_ms: i64,
            action: &mut dyn FnMut(
                super::DeviceLifecycleAction,
                &core_model::DeviceProfile,
            )
                -> Result<core_model::DeviceProfile, core_model::CoreError>,
        ) -> Result<core_model::DeviceProfile, core_model::CoreError> {
            let (mut profile, mut generation) = {
                let mut state = self.state.lock().map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::ProfileStore,
                        "test.series_batch.lifecycle_lock",
                    )
                })?;
                if state.profile.is_none() {
                    state.profile = Some(candidate.clone());
                    state.generation = state.generation.saturating_add(1);
                }
                (
                    state.profile.clone().unwrap_or_else(|| candidate.clone()),
                    state.generation,
                )
            };

            if profile.device_id.is_empty() && profile.install_id.is_empty() {
                let registered = action(super::DeviceLifecycleAction::Register, &profile)?;
                let mut state = self.state.lock().map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::ProfileStore,
                        "test.series_batch.register_commit_lock",
                    )
                })?;
                let current = state.profile.clone().unwrap_or_else(|| candidate.clone());
                if state.generation == generation
                    && current.device_id.is_empty()
                    && current.install_id.is_empty()
                {
                    state.profile = Some(registered.clone());
                    state.registration_calls += 1;
                    state.generation = state.generation.saturating_add(1);
                    profile = registered;
                } else if !current.device_id.is_empty() && !current.install_id.is_empty() {
                    profile = current;
                } else {
                    return Err(core_model::CoreError::new(
                        core_model::ErrorCode::DeviceRegistration,
                        "test.series_batch.register_generation_changed",
                    ));
                }
            }

            let heartbeat_attempt = {
                let mut state = self.state.lock().map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::ProfileStore,
                        "test.series_batch.heartbeat_attempt_lock",
                    )
                })?;
                let current = state.profile.clone().unwrap_or_else(|| profile.clone());
                if state.heartbeat_due
                    && current.device_id == profile.device_id
                    && current.install_id == profile.install_id
                {
                    let mut attempted = current;
                    attempted.last_device_heartbeat_attempt_at = now_ms;
                    state.profile = Some(attempted.clone());
                    state.heartbeat_due = false;
                    state.generation = state.generation.saturating_add(1);
                    Some((attempted, state.generation))
                } else {
                    None
                }
            };

            if let Some((attempted, attempt_generation)) = heartbeat_attempt {
                // Attempt is persisted before I/O. Failed heartbeat is best-effort
                // and never advances the successful timestamp.
                if let Ok(mut refreshed) =
                    action(super::DeviceLifecycleAction::Heartbeat, &attempted)
                {
                    refreshed.last_device_heartbeat_at = now_ms;
                    let mut state = self.state.lock().map_err(|_| {
                        core_model::CoreError::new(
                            core_model::ErrorCode::ProfileStore,
                            "test.series_batch.heartbeat_commit_lock",
                        )
                    })?;
                    let current = state.profile.clone().unwrap_or_else(|| attempted.clone());
                    if state.generation == attempt_generation
                        && current.device_id == attempted.device_id
                        && current.install_id == attempted.install_id
                    {
                        state.profile = Some(refreshed.clone());
                        state.heartbeat_calls += 1;
                        state.generation = state.generation.saturating_add(1);
                    }
                }
            }

            let (current, current_generation, already_activated) = {
                let state = self.state.lock().map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::ProfileStore,
                        "test.series_batch.activation_snapshot_lock",
                    )
                })?;
                let current = state.profile.clone().unwrap_or_else(|| profile.clone());
                let key = (current.device_id.clone(), current.install_id.clone());
                (current, state.generation, state.activated.contains(&key))
            };
            profile = current;
            generation = current_generation;

            if !already_activated {
                let key = (profile.device_id.clone(), profile.install_id.clone());
                let activated = action(super::DeviceLifecycleAction::Activate, &profile)?;
                let mut state = self.state.lock().map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::ProfileStore,
                        "test.series_batch.activation_commit_lock",
                    )
                })?;
                let current = state.profile.clone().unwrap_or_else(|| profile.clone());
                if state.generation == generation
                    && current.device_id == profile.device_id
                    && current.install_id == profile.install_id
                {
                    state.profile = Some(activated.clone());
                    state.activated.insert(key);
                    state.activation_calls += 1;
                    state.generation = state.generation.saturating_add(1);
                    profile = activated;
                } else {
                    profile = current;
                }
            }

            profile.validate()?;
            Ok(profile)
        }

        fn recover_rejected_profile(
            &self,
            rejected: &core_model::DeviceProfile,
            fresh_candidate: &core_model::DeviceProfile,
            register: &mut dyn FnMut(
                &core_model::DeviceProfile,
            )
                -> Result<core_model::DeviceProfile, core_model::CoreError>,
        ) -> Result<core_model::DeviceProfile, core_model::CoreError> {
            fresh_candidate.validate()?;
            if !fresh_candidate.device_id.is_empty()
                || !fresh_candidate.install_id.is_empty()
                || fresh_candidate.cdid == rejected.cdid
                || fresh_candidate.openudid == rejected.openudid
                || fresh_candidate.clientudid == rejected.clientudid
                || fresh_candidate.oaid == rejected.oaid
                || fresh_candidate.request_id == rejected.request_id
                || !fresh_candidate.klink_egdi.is_empty()
                || !fresh_candidate.ttreq.is_empty()
                || !fresh_candidate.store_region.is_empty()
                || !fresh_candidate.store_region_src.is_empty()
                || fresh_candidate.last_device_heartbeat_at != 0
                || fresh_candidate.last_device_heartbeat_attempt_at != 0
                || !fresh_candidate.registered_at.is_zero()
            {
                return Err(core_model::CoreError::new(
                    core_model::ErrorCode::DeviceRegistration,
                    "test.series_batch.recovery_candidate_not_fresh",
                ));
            }

            let expected_generation = {
                let mut state = self.state.lock().map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::ProfileStore,
                        "test.series_batch.recovery_lock",
                    )
                })?;
                loop {
                    if let Some(current) = state.profile.as_ref() {
                        if current.device_id != rejected.device_id
                            || current.install_id != rejected.install_id
                        {
                            return Ok(current.clone());
                        }
                    }
                    if state.recovery_in_flight.is_none() {
                        let generation = state.generation;
                        state.recovery_in_flight = Some(generation);
                        break generation;
                    }
                    state = self.recovery_changed.wait(state).map_err(|_| {
                        core_model::CoreError::new(
                            core_model::ErrorCode::ProfileStore,
                            "test.series_batch.recovery_wait",
                        )
                    })?;
                }
            };

            // The registration callback performs I/O with no lifecycle mutex held.
            let registration = register(fresh_candidate);
            let mut state = self.state.lock().map_err(|_| {
                core_model::CoreError::new(
                    core_model::ErrorCode::ProfileStore,
                    "test.series_batch.recovery_commit_lock",
                )
            })?;
            if state.recovery_in_flight == Some(expected_generation) {
                state.recovery_in_flight = None;
            }

            let replacement = match registration {
                Ok(next) => {
                    if let Err(error) = next.validate() {
                        self.recovery_changed.notify_all();
                        return Err(error);
                    }
                    if next.device_id.is_empty()
                        || next.install_id.is_empty()
                        || (next.device_id == rejected.device_id
                            && next.install_id == rejected.install_id)
                    {
                        self.recovery_changed.notify_all();
                        return Err(core_model::CoreError::new(
                            core_model::ErrorCode::DeviceRegistration,
                            "test.series_batch.recovery_identity",
                        ));
                    }
                    let current = state.profile.clone().unwrap_or_else(|| rejected.clone());
                    if state.generation == expected_generation
                        && current.device_id == rejected.device_id
                        && current.install_id == rejected.install_id
                    {
                        let old_key = (rejected.device_id.clone(), rejected.install_id.clone());
                        state.activated.remove(&old_key);
                        state.profile = Some(next.clone());
                        state.generation = state.generation.saturating_add(1);
                        state.recovery_calls += 1;
                        state.registration_calls += 1;
                        next
                    } else if current.device_id != rejected.device_id
                        || current.install_id != rejected.install_id
                    {
                        current
                    } else {
                        self.recovery_changed.notify_all();
                        return Err(core_model::CoreError::new(
                            core_model::ErrorCode::ProfileStore,
                            "test.series_batch.recovery_generation_conflict",
                        ));
                    }
                }
                Err(error) => {
                    self.recovery_changed.notify_all();
                    return Err(error);
                }
            };
            self.recovery_changed.notify_all();
            Ok(replacement)
        }
    }

    fn series_batch_test_profile(
        unregistered: bool,
    ) -> Result<core_model::DeviceProfile, Box<dyn std::error::Error>> {
        let mut profile: core_model::DeviceProfile = serde_json::from_str(include_str!(
            "../../../fixtures/m3/registered_device_profile.json"
        ))?;
        if unregistered {
            profile.device_id.clear();
            profile.install_id.clear();
            profile.klink_egdi.clear();
        }
        Ok(profile)
    }

    fn series_batch_ids() -> Vec<String> {
        (1..=11)
            .map(|index| format!("71000000000002{index:02}"))
            .collect()
    }

    #[test]
    fn m6_recovery_profile_creates_fresh_go_compatible_identity_material()
    -> Result<(), Box<dyn std::error::Error>> {
        let rejected = series_batch_test_profile(false)?;
        let fresh = super::fresh_anonymous_device_profile_with_entropy(
            &rejected,
            1_796_379_072_345,
            |bytes| {
                for (index, byte) in bytes.iter_mut().enumerate() {
                    *byte = u8::try_from(index).map_err(|_| {
                        core_model::CoreError::new(
                            core_model::ErrorCode::DeviceRegistration,
                            "test.series_batch.entropy_byte_range",
                        )
                    })?;
                }
                Ok(())
            },
        )?;
        assert_eq!(fresh.device, rejected.device);
        assert_ne!(fresh.cdid, rejected.cdid);
        assert_ne!(fresh.openudid, rejected.openudid);
        assert_ne!(fresh.clientudid, rejected.clientudid);
        assert_ne!(fresh.oaid, rejected.oaid);
        assert_ne!(fresh.request_id, rejected.request_id);
        assert!(fresh.device_id.is_empty());
        assert!(fresh.install_id.is_empty());
        assert!(fresh.klink_egdi.is_empty());
        assert!(fresh.ttreq.is_empty());
        assert!(fresh.store_region.is_empty());
        assert!(fresh.store_region_src.is_empty());
        assert_eq!(fresh.last_device_heartbeat_at, 0);
        assert_eq!(fresh.last_device_heartbeat_attempt_at, 0);
        assert_eq!(fresh.created_at.as_str(), "2026-12-04T10:11:12.345Z");
        assert!(fresh.registered_at.is_zero());
        assert_eq!(fresh.cdid.len(), 36);
        assert_eq!(fresh.clientudid.len(), 36);
        assert_eq!(fresh.oaid.len(), 36);
        assert_eq!(fresh.request_id.len(), 36);
        assert_eq!(fresh.openudid.len(), 16);
        Ok(())
    }

    #[test]
    fn m6_lifecycle_host_releases_lock_for_callbacks_and_coalesces_same_generation_recovery()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        };
        use std::time::Duration;

        let profile = series_batch_test_profile(false)?;
        let lifecycle = Arc::new(SeriesBatchTestLifecycle::new(Some(profile.clone())));
        lifecycle.set_heartbeat_due()?;
        let mut action = |_kind: super::DeviceLifecycleAction,
                          candidate: &core_model::DeviceProfile| {
            lifecycle.stats().map_err(|_| {
                core_model::CoreError::new(
                    core_model::ErrorCode::ProfileStore,
                    "test.series_batch.lifecycle_callback_lock_held",
                )
            })?;
            Ok(candidate.clone())
        };
        let prepared = super::SeriesBatchDeviceLifecycleHost::prepare_profile(
            lifecycle.as_ref(),
            &profile,
            1_796_379_072_345,
            &mut action,
        )?;
        assert_eq!(prepared.last_device_heartbeat_attempt_at, 1_796_379_072_345);
        assert_eq!(prepared.last_device_heartbeat_at, 1_796_379_072_345);
        assert_eq!(lifecycle.stats()?.1, 1);

        let fresh = super::fresh_anonymous_device_profile_with_entropy(
            &profile,
            1_796_379_072_345,
            |bytes| {
                for (index, byte) in bytes.iter_mut().enumerate() {
                    *byte = u8::try_from(index + 1).map_err(|_| {
                        core_model::CoreError::new(
                            core_model::ErrorCode::DeviceRegistration,
                            "test.series_batch.entropy_byte_range",
                        )
                    })?;
                }
                Ok(())
            },
        )?;
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first_lifecycle = Arc::clone(&lifecycle);
        let first_rejected = profile.clone();
        let first_fresh = fresh.clone();
        let first = std::thread::spawn(move || {
            let mut register = |candidate: &core_model::DeviceProfile| {
                first_lifecycle.stats().map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::ProfileStore,
                        "test.series_batch.recovery_callback_lock_held",
                    )
                })?;
                started_tx.send(()).map_err(|_| {
                    core_model::CoreError::new(
                        core_model::ErrorCode::Canceled,
                        "test.series_batch.recovery_started_channel",
                    )
                })?;
                release_rx
                    .recv_timeout(Duration::from_secs(2))
                    .map_err(|_| {
                        core_model::CoreError::new(
                            core_model::ErrorCode::Canceled,
                            "test.series_batch.recovery_release_timeout",
                        )
                    })?;
                let mut registered = candidate.clone();
                registered.device_id = "7100000000000102".to_owned();
                registered.install_id = "7200000000000203".to_owned();
                Ok(registered)
            };
            super::SeriesBatchDeviceLifecycleHost::recover_rejected_profile(
                first_lifecycle.as_ref(),
                &first_rejected,
                &first_fresh,
                &mut register,
            )
        });
        started_rx.recv_timeout(Duration::from_secs(2))?;

        let second_lifecycle = Arc::clone(&lifecycle);
        let second_rejected = profile.clone();
        let second_fresh = fresh.clone();
        let second_calls = Arc::new(AtomicUsize::new(0));
        let second_calls_worker = Arc::clone(&second_calls);
        let second = std::thread::spawn(move || {
            let mut register = |_candidate: &core_model::DeviceProfile| {
                second_calls_worker.fetch_add(1, Ordering::AcqRel);
                Err(core_model::CoreError::new(
                    core_model::ErrorCode::DeviceRegistration,
                    "test.series_batch.duplicate_registration_forbidden",
                ))
            };
            super::SeriesBatchDeviceLifecycleHost::recover_rejected_profile(
                second_lifecycle.as_ref(),
                &second_rejected,
                &second_fresh,
                &mut register,
            )
        });
        release_tx.send(())?;
        let first_profile = first
            .join()
            .map_err(|_| std::io::Error::other("first recovery thread panicked"))??;
        let second_profile = second
            .join()
            .map_err(|_| std::io::Error::other("second recovery thread panicked"))??;
        assert_eq!(first_profile.device_id, "7100000000000102");
        assert_eq!(second_profile, first_profile);
        assert_eq!(second_calls.load(Ordering::Acquire), 0);
        assert_eq!(lifecycle.stats()?, (1, 1, 1, 1));
        Ok(())
    }

    #[test]
    fn m6_failed_recovery_does_not_commit_and_can_retry() -> Result<(), Box<dyn std::error::Error>>
    {
        let profile = series_batch_test_profile(false)?;
        let lifecycle = SeriesBatchTestLifecycle::new(Some(profile.clone()));
        let fresh = super::fresh_anonymous_device_profile_with_entropy(
            &profile,
            1_796_379_072_345,
            |bytes| {
                bytes.fill(0x5a);
                Ok(())
            },
        )?;
        let mut canceled = |_candidate: &core_model::DeviceProfile| {
            Err(core_model::CoreError::new(
                core_model::ErrorCode::Canceled,
                "test.series_batch.registration_canceled",
            ))
        };
        assert!(
            super::SeriesBatchDeviceLifecycleHost::recover_rejected_profile(
                &lifecycle,
                &profile,
                &fresh,
                &mut canceled,
            )
            .is_err()
        );
        assert_eq!(lifecycle.stats()?.3, 0);
        let mut retry = |candidate: &core_model::DeviceProfile| {
            let mut registered = candidate.clone();
            registered.device_id = "7100000000000103".to_owned();
            registered.install_id = "7200000000000204".to_owned();
            Ok(registered)
        };
        let replacement = super::SeriesBatchDeviceLifecycleHost::recover_rejected_profile(
            &lifecycle, &profile, &fresh, &mut retry,
        )?;
        assert_eq!(replacement.device_id, "7100000000000103");
        assert_eq!(lifecycle.stats()?.3, 1);
        Ok(())
    }

    #[test]
    fn m6_heartbeat_rejects_v103_rejections_malformed_and_mismatched_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        let cases: Vec<Vec<u8>> = vec![
            br#"{"code":0,"BaseResp":{"StatusCode":263175}}"#.to_vec(),
            br#"{"code":0,"BaseResp":{"StatusCode":263176}}"#.to_vec(),
            b"{malformed".to_vec(),
            br#"{"code":0,"device_id_str":"7100000000009999","install_id_str":"7200000000009999"}"#
                .to_vec(),
            br#"{"code":0,"device_id_str":"7100000000000011"}"#.to_vec(),
        ];
        for body in cases {
            let protocol = V103CatalogProtocol::default();
            let ids = vec!["7100000000000201".to_owned()];
            let plan = protocol.resolve_series_batch_plan(&ids, 4)?;
            let transport = Arc::new(SeriesBatchFakeTransport::with_heartbeat_body(body));
            let runtime = super::CoreRuntime::new(
                Arc::clone(&transport),
                core_model::CoreConfig {
                    request_budget: 1,
                    series_batch_request_budget: 4,
                    ..core_model::CoreConfig::default()
                },
                RuntimeLimits::default(),
            )?;
            let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            });
            let device_protocol = core_protocol::V103DeviceProtocol::new_default();
            let profile = series_batch_test_profile(false)?;
            let lifecycle = SeriesBatchTestLifecycle::new(Some(profile.clone()));
            lifecycle.set_heartbeat_due()?;
            let mut batch = runtime
                .begin_operation()?
                .begin_catalog_series_batch(&plan)?;
            let result = batch.execute_series_batch(
                &protocol,
                &device_protocol,
                &lifecycle,
                &profile,
                &signer,
                1_796_379_172_345,
            )?;
            assert_eq!(
                result.profile.last_device_heartbeat_attempt_at,
                1_796_379_172_345
            );
            assert_eq!(
                result.profile.last_device_heartbeat_at,
                profile.last_device_heartbeat_at
            );
            assert_eq!(result.profile.klink_egdi, profile.klink_egdi);
            assert_eq!(result.profile.ttreq, profile.ttreq);
            assert_eq!(result.profile.store_region, profile.store_region);
            assert_eq!(result.profile.store_region_src, profile.store_region_src);
            assert_eq!(lifecycle.stats()?.1, 0);
        }
        Ok(())
    }

    #[test]
    fn m6_series_batch_executes_real_preflight_chunks_and_both_fallbacks()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let protocol = V103CatalogProtocol::default();
        let ids = series_batch_ids();
        let plan = protocol.resolve_series_batch_plan(&ids, 6)?;
        assert_eq!(plan.chunks.len(), 2);
        let transport = Arc::new(SeriesBatchFakeTransport::new());
        let runtime = super::CoreRuntime::new(
            Arc::clone(&transport),
            core_model::CoreConfig {
                request_budget: 1,
                series_batch_request_budget: 6,
                ..core_model::CoreConfig::default()
            },
            RuntimeLimits::default(),
        )?;
        let signer_calls = Arc::new(AtomicUsize::new(0));
        let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
            calls: Arc::clone(&signer_calls),
        });
        let device_protocol = core_protocol::V103DeviceProtocol::new_default();
        let profile = series_batch_test_profile(true)?;
        let lifecycle = SeriesBatchTestLifecycle::new(None);
        let mut batch = runtime
            .begin_operation()?
            .begin_catalog_series_batch(&plan)?;
        let result = batch.execute_series_batch(
            &protocol,
            &device_protocol,
            &lifecycle,
            &profile,
            &signer,
            1_796_379_072_345,
        )?;

        assert_eq!(result.items.len(), ids.len());
        assert_eq!(
            result
                .items
                .iter()
                .map(|item| item.item.id.clone())
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(result.profile.device_id, "7100000000000101");
        assert_eq!(result.profile.install_id, "7200000000000202");
        assert_eq!(result.profile.ttreq, "synthetic-ttreq");
        assert_eq!(result.profile.store_region, "synthetic-region");
        assert_eq!(result.profile.store_region_src, "synthetic-source");
        assert_eq!(lifecycle.stats()?, (1, 0, 1, 0));
        assert_eq!(batch.request_budget_used(), 6);
        assert_eq!(batch.request_budget_remaining(), 0);
        assert_eq!(signer_calls.load(Ordering::Acquire), 4);

        let requests = transport.requests()?;
        assert_eq!(requests.len(), 6);
        assert!(requests[0].url.contains("/service/2/device_register/"));
        assert!(requests[1].url.contains("/service/2/app_alert_check/"));
        assert!(
            requests[2]
                .url
                .starts_with("https://api5-normal-sinfonlinea.fqnovel.com/")
        );
        assert!(
            requests[3]
                .url
                .starts_with("https://api3-normal-sinfonlinea.fqnovel.com/")
        );
        assert!(
            requests[4]
                .url
                .starts_with("https://api5-normal-sinfonlinea.fqnovel.com/")
        );
        assert!(requests[5].url.contains("ts="));
        assert!(
            requests[5]
                .url
                .contains("/novel/player/multi_video_detail/player/v1")
        );
        let primary_first = serde_json::from_slice::<serde_json::Value>(
            requests[2]
                .body
                .as_deref()
                .ok_or_else(|| std::io::Error::other("first chunk body missing"))?,
        )?;
        let backup_first = serde_json::from_slice::<serde_json::Value>(
            requests[3]
                .body
                .as_deref()
                .ok_or_else(|| std::io::Error::other("backup body missing"))?,
        )?;
        let primary_second = serde_json::from_slice::<serde_json::Value>(
            requests[4]
                .body
                .as_deref()
                .ok_or_else(|| std::io::Error::other("second chunk body missing"))?,
        )?;
        let legacy_second = serde_json::from_slice::<serde_json::Value>(
            requests[5]
                .body
                .as_deref()
                .ok_or_else(|| std::io::Error::other("legacy body missing"))?,
        )?;
        let first_chunk = ids[..10].join(",");
        let second_chunk = ids[10..].join(",");
        assert_eq!(
            primary_first["series_id"].as_str(),
            Some(first_chunk.as_str())
        );
        assert_eq!(
            backup_first["series_id"].as_str(),
            Some(first_chunk.as_str())
        );
        assert_eq!(
            primary_second["series_id"].as_str(),
            Some(second_chunk.as_str())
        );
        assert_eq!(
            legacy_second["series_id"].as_str(),
            Some(second_chunk.as_str())
        );
        assert!(requests[5].headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("x-synthetic-signature") && value == "fixture"
        }));
        assert_eq!(transport.primary_batch_calls.load(Ordering::Acquire), 2);
        Ok(())
    }

    #[test]
    fn m6_series_batch_recovers_both_v103_device_rejections_once()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        for rejection_code in [263175_u32, 263176_u32] {
            let protocol = V103CatalogProtocol::default();
            let ids = vec!["7100000000000201".to_owned()];
            let plan = protocol.resolve_series_batch_plan(&ids, 5)?;
            let transport = Arc::new(SeriesBatchFakeTransport::with_device_rejections(vec![
                rejection_code,
            ]));
            let runtime = super::CoreRuntime::new(
                Arc::clone(&transport),
                core_model::CoreConfig {
                    request_budget: 1,
                    series_batch_request_budget: 5,
                    ..core_model::CoreConfig::default()
                },
                RuntimeLimits::default(),
            )?;
            let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            });
            let captures = Arc::new(std::sync::Mutex::new(Vec::new()));
            let encoder = RecordingRegistrationEncoder {
                captures: Arc::clone(&captures),
                inner: core_protocol::V103RegistrationEnvelopeEncoder,
            };
            let device_protocol = core_protocol::V103DeviceProtocol::new(
                encoder,
                "https://log5-applog-lq.fqnovel.com",
                "https://log5-applog-lf.fqnovel.com",
            );
            let profile = series_batch_test_profile(false)?;
            let old_identity = (profile.device_id.clone(), profile.install_id.clone());
            let lifecycle = SeriesBatchTestLifecycle::new(Some(profile.clone()));
            let mut batch = runtime
                .begin_operation()?
                .begin_catalog_series_batch(&plan)?;
            let result = batch.execute_series_batch(
                &protocol,
                &device_protocol,
                &lifecycle,
                &profile,
                &signer,
                1_796_379_072_345,
            )?;
            assert_eq!(result.items.len(), 1);
            assert_ne!(
                (
                    result.profile.device_id.clone(),
                    result.profile.install_id.clone()
                ),
                old_identity
            );
            assert_eq!(result.profile.ttreq, "synthetic-ttreq");
            assert_eq!(result.profile.store_region, "synthetic-region");
            assert_eq!(result.profile.store_region_src, "synthetic-source");
            assert_eq!(batch.request_budget_used(), 5);
            assert_eq!(batch.request_budget_remaining(), 0);
            assert_eq!(transport.requests()?.len(), 5);
            let encoded_profiles = super::lock_unpoison(&captures).clone();
            assert_eq!(encoded_profiles.len(), 1);
            let submitted = &encoded_profiles[0];
            assert_ne!(submitted.cdid, profile.cdid);
            assert_ne!(submitted.openudid, profile.openudid);
            assert_ne!(submitted.clientudid, profile.clientudid);
            assert_ne!(submitted.oaid, profile.oaid);
            assert_ne!(submitted.request_id, profile.request_id);
            assert!(submitted.klink_egdi.is_empty());
            assert!(submitted.ttreq.is_empty());
            assert!(submitted.store_region.is_empty());
            assert!(submitted.store_region_src.is_empty());
            assert_eq!(submitted.last_device_heartbeat_at, 0);
            assert_eq!(submitted.last_device_heartbeat_attempt_at, 0);
            assert!(submitted.registered_at.is_zero());
            let registration = transport
                .requests()?
                .into_iter()
                .find(|request| request.url.contains("/service/2/device_register/"))
                .ok_or_else(|| std::io::Error::other("recovery registration request missing"))?;
            let body = registration
                .body
                .as_deref()
                .ok_or_else(|| std::io::Error::other("recovery registration body missing"))?;
            assert!(body.starts_with(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]));
            assert!(body.len() > 64);
            assert!(
                registration
                    .url
                    .contains(&format!("req_id={}", submitted.request_id))
            );
            assert_ne!(result.profile.cdid, profile.cdid);
            assert!(!result.profile.registered_at.is_zero());
            assert_eq!(lifecycle.stats()?, (1, 0, 2, 1));
        }
        Ok(())
    }

    #[test]
    fn m6_series_batch_second_device_rejection_is_terminal_without_budget_reset()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        let protocol = V103CatalogProtocol::default();
        let ids = vec!["7100000000000201".to_owned()];
        let plan = protocol.resolve_series_batch_plan(&ids, 5)?;
        let transport = Arc::new(SeriesBatchFakeTransport::with_device_rejections(vec![
            263175_u32, 263176_u32,
        ]));
        let runtime = super::CoreRuntime::new(
            Arc::clone(&transport),
            core_model::CoreConfig {
                request_budget: 1,
                series_batch_request_budget: 5,
                ..core_model::CoreConfig::default()
            },
            RuntimeLimits::default(),
        )?;
        let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });
        let device_protocol = core_protocol::V103DeviceProtocol::new_default();
        let profile = series_batch_test_profile(false)?;
        let lifecycle = SeriesBatchTestLifecycle::new(Some(profile.clone()));
        let mut batch = runtime
            .begin_operation()?
            .begin_catalog_series_batch(&plan)?;
        let error = batch
            .execute_series_batch(
                &protocol,
                &device_protocol,
                &lifecycle,
                &profile,
                &signer,
                1_796_379_072_345,
            )
            .err()
            .ok_or_else(|| std::io::Error::other("expected repeated rejection"))?;
        assert_eq!(
            error.code().as_str(),
            core_model::ErrorCode::DeviceRegistration
        );
        assert_eq!(batch.request_budget_used(), 5);
        assert_eq!(batch.request_budget_remaining(), 0);
        assert_eq!(transport.requests()?.len(), 5);
        assert_eq!(lifecycle.stats()?, (1, 0, 2, 1));
        Ok(())
    }

    #[test]
    fn m6_series_batch_recovery_cannot_replenish_exhausted_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        let protocol = V103CatalogProtocol::default();
        let ids = vec!["7100000000000201".to_owned()];
        let plan = protocol.resolve_series_batch_plan(&ids, 4)?;
        let transport = Arc::new(SeriesBatchFakeTransport::with_device_rejections(vec![
            263175_u32,
        ]));
        let runtime = super::CoreRuntime::new(
            Arc::clone(&transport),
            core_model::CoreConfig {
                request_budget: 1,
                series_batch_request_budget: 4,
                ..core_model::CoreConfig::default()
            },
            RuntimeLimits::default(),
        )?;
        let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });
        let device_protocol = core_protocol::V103DeviceProtocol::new_default();
        let profile = series_batch_test_profile(false)?;
        let lifecycle = SeriesBatchTestLifecycle::new(Some(profile.clone()));
        let mut batch = runtime
            .begin_operation()?
            .begin_catalog_series_batch(&plan)?;
        let error = batch
            .execute_series_batch(
                &protocol,
                &device_protocol,
                &lifecycle,
                &profile,
                &signer,
                1_796_379_072_345,
            )
            .err()
            .ok_or_else(|| std::io::Error::other("expected shared budget exhaustion"))?;
        assert_eq!(
            error.code().as_str(),
            core_model::ErrorCode::RequestBudgetExceeded
        );
        assert_eq!(batch.request_budget_used(), 4);
        assert_eq!(batch.request_budget_remaining(), 0);
        assert_eq!(transport.requests()?.len(), 4);
        assert_eq!(lifecycle.stats()?, (1, 0, 2, 1));
        Ok(())
    }

    #[test]
    fn m6_series_batch_reuses_activation_and_runs_host_scheduled_heartbeat()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        let protocol = V103CatalogProtocol::default();
        let ids = vec!["7100000000000201".to_owned()];
        let plan = protocol.resolve_series_batch_plan(&ids, 4)?;
        let transport = Arc::new(SeriesBatchFakeTransport::with_heartbeat_body(
            br#"{"code":0,"device_id_str":"7100000000000011","install_id_str":"7200000000000022","klink_egdi":"synthetic-heartbeat-egdi"}"#.to_vec(),
        ));
        let runtime = super::CoreRuntime::new(
            Arc::clone(&transport),
            core_model::CoreConfig {
                request_budget: 1,
                series_batch_request_budget: 4,
                ..core_model::CoreConfig::default()
            },
            RuntimeLimits::default(),
        )?;
        let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });
        let device_protocol = core_protocol::V103DeviceProtocol::new_default();
        let profile = series_batch_test_profile(false)?;
        let lifecycle = SeriesBatchTestLifecycle::new(Some(profile.clone()));
        let mut first = runtime
            .begin_operation()?
            .begin_catalog_series_batch(&plan)?;
        first.execute_series_batch(
            &protocol,
            &device_protocol,
            &lifecycle,
            &profile,
            &signer,
            1_796_379_072_345,
        )?;
        assert_eq!(lifecycle.stats()?, (0, 0, 1, 0));
        lifecycle.set_heartbeat_due()?;
        let mut second = runtime
            .begin_operation()?
            .begin_catalog_series_batch(&plan)?;
        let result = second.execute_series_batch(
            &protocol,
            &device_protocol,
            &lifecycle,
            &profile,
            &signer,
            1_796_379_172_345,
        )?;
        assert_eq!(
            result.profile.last_device_heartbeat_attempt_at,
            1_796_379_172_345
        );
        assert_eq!(result.profile.last_device_heartbeat_at, 1_796_379_172_345);
        assert_eq!(result.profile.klink_egdi, "synthetic-heartbeat-egdi");
        assert_eq!(result.profile.ttreq, "heartbeat-ttreq");
        assert_eq!(result.profile.store_region, "heartbeat-region");
        assert_eq!(result.profile.store_region_src, "heartbeat-source");
        assert_eq!(lifecycle.stats()?, (0, 1, 1, 0));
        Ok(())
    }

    #[test]
    fn m6_series_batch_budget_exhaustion_stops_before_legacy_transport()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        let protocol = V103CatalogProtocol::default();
        let ids = series_batch_ids();
        let plan = protocol.resolve_series_batch_plan(&ids, 5)?;
        let transport = Arc::new(SeriesBatchFakeTransport::new());
        let runtime = super::CoreRuntime::new(
            Arc::clone(&transport),
            core_model::CoreConfig {
                request_budget: 1,
                series_batch_request_budget: 5,
                ..core_model::CoreConfig::default()
            },
            RuntimeLimits::default(),
        )?;
        let signer = core_protocol::V103Signer::new(FakeSignatureBackend {
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });
        let device_protocol = core_protocol::V103DeviceProtocol::new_default();
        let profile = series_batch_test_profile(true)?;
        let lifecycle = SeriesBatchTestLifecycle::new(None);
        let mut batch = runtime
            .begin_operation()?
            .begin_catalog_series_batch(&plan)?;
        let error = batch
            .execute_series_batch(
                &protocol,
                &device_protocol,
                &lifecycle,
                &profile,
                &signer,
                1_796_379_072_345,
            )
            .err()
            .ok_or_else(|| std::io::Error::other("expected request-budget exhaustion"))?;
        assert_eq!(
            error.code().as_str(),
            core_model::ErrorCode::RequestBudgetExceeded
        );
        assert_eq!(batch.request_budget_used(), 5);
        assert_eq!(batch.request_budget_remaining(), 0);
        let requests = transport.requests()?;
        assert_eq!(requests.len(), 5);
        assert!(
            requests
                .last()
                .is_some_and(|request| !request.url.contains("ts=")),
            "the exhausted legacy fallback must not reach the RoundTripper"
        );
        Ok(())
    }
}
