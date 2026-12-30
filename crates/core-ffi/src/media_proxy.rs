//! Opt-in loopback media proxy backed by bounded host HTTP Range requests.
//!
//! The listener is loopback-only, follows no redirects, stores no media on disk,
//! and returns its bearer capability only to the native caller that starts it.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use core_media::mp4_cenc_stream::{CencMp4Index, CencMp4Reader, CencStreamTransform};
use core_runtime::protocol::{
    CancellationToken, HttpRequest, HttpResponse, RoundTripper, TransportLimits,
};
use core_runtime::{OperationContext, Runtime, RuntimeLimits};
use futures_util::{Stream, StreamExt};
use rpc_http::{
    AsyncMediaHandle, ByteRange, MediaByteStream, MediaHandle, MediaMetadata, MediaSource,
    MediaStreamFuture, RpcError, RpcServer, RpcServerOptions,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

trait MediaProxyTransportExt: RoundTripper + Send + Sync + 'static {
    #[cfg(test)]
    fn round_trip_media(
        &self,
        request: &HttpRequest,
        cancellation: &CancellationToken,
        deadline: Instant,
        limits: TransportLimits,
    ) -> Result<HttpResponse, core_model::CoreError>;

    fn into_native_transport(
        self: Arc<Self>,
    ) -> Option<Arc<core_runtime::native_http::NativeHttpTransport>>;
}

#[cfg(test)]
impl MediaProxyTransportExt for super::ClientTransport {
    fn round_trip_media(
        &self,
        request: &HttpRequest,
        cancellation: &CancellationToken,
        deadline: Instant,
        limits: TransportLimits,
    ) -> Result<HttpResponse, core_model::CoreError> {
        match self.native_transport() {
            Some(native) => native.round_trip_media(request, cancellation, deadline, limits),
            None => self.round_trip(request, cancellation, deadline, limits),
        }
    }

    fn into_native_transport(
        self: Arc<Self>,
    ) -> Option<Arc<core_runtime::native_http::NativeHttpTransport>> {
        self.native_transport().cloned()
    }
}

#[cfg(not(test))]
impl MediaProxyTransportExt for super::ClientTransport {
    fn into_native_transport(
        self: Arc<Self>,
    ) -> Option<Arc<core_runtime::native_http::NativeHttpTransport>> {
        Some(self)
    }
}

const MEDIA_ID: &str = "stream";
const MAX_URL_BYTES: usize = 8192;
const MAX_MEDIA_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const RANGE_CHUNK_BYTES: usize = 512 * 1024;
const MIN_METADATA_FETCH_BYTES: u64 = 32 * 1024;
const PROXY_IO_CHUNK_BYTES: usize = 256 * 1024;
const PROXY_WORKER_COUNT: usize = 16;
const PROXY_MAX_CONCURRENT_OPERATIONS: usize = 64;
pub(crate) const MIN_ACTIVE_PROXY_STREAMS: usize = 4;
pub(crate) const DEFAULT_MAX_ACTIVE_PROXY_STREAMS: usize = 16;
pub(crate) const MAX_ACTIVE_PROXY_STREAMS_LIMIT: usize = 64;
const MAX_HEAD_BODY_BYTES: usize = 4096;
const MAX_TIMEOUT_MS: u64 = 300_000;
const PROXY_MEDIA_WRITE_TIMEOUT: Duration = Duration::from_secs(180);
const LAZY_INDEX_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CACHED_CENC_KEYS: usize = 128;
pub(crate) const DEFAULT_METADATA_RANGE_CACHE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const DEFAULT_RANGE_CACHE_LIMIT_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_METADATA_RANGE_CACHE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const DEFAULT_TOTAL_RANGE_CACHE_BYTES: usize = 256 * 1024 * 1024;
pub(crate) const MAX_TOTAL_RANGE_CACHE_BYTES: usize = 1024 * 1024 * 1024;
#[cfg(test)]
const MAX_LEGACY_PREFIX_COPY_BYTES: usize = 4 * 1024 * 1024;
// Independent from request/header timeout: slow media origins have a separate 30-second chunk-idle budget.
const STREAM_CHUNK_IDLE_TIMEOUT_MS: u64 = 30_000;

struct GlobalRangeCacheBudget {
    total_bytes: AtomicUsize,
    limit_bytes: AtomicUsize,
    eviction_lock: Mutex<()>,
}
impl Default for GlobalRangeCacheBudget {
    fn default() -> Self {
        Self {
            total_bytes: AtomicUsize::new(0),
            limit_bytes: AtomicUsize::new(DEFAULT_TOTAL_RANGE_CACHE_BYTES),
            eviction_lock: Mutex::new(()),
        }
    }
}
fn saturating_sub_atomic(target: &AtomicUsize, amount: usize) {
    if amount == 0 {
        return;
    }
    let mut current = target.load(Ordering::Acquire);
    loop {
        let next = current.saturating_sub(amount);
        match target.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
}
struct RangeCache {
    entries: HashMap<(u64, u64), Bytes>,
    order: VecDeque<(u64, u64)>,
    bytes: usize,
    hits: u64,
    partial_hits: u64,
    misses: u64,
    covered_bytes: u64,
    limit_bytes: usize,
    global: Arc<GlobalRangeCacheBudget>,
}

impl Default for RangeCache {
    fn default() -> Self {
        Self::with_limit(DEFAULT_RANGE_CACHE_LIMIT_BYTES)
    }
}

impl RangeCache {
    fn with_limit(limit_bytes: usize) -> Self {
        Self::with_limit_and_global(limit_bytes, Arc::new(GlobalRangeCacheBudget::default()))
    }
    fn with_limit_and_global(limit_bytes: usize, global: Arc<GlobalRangeCacheBudget>) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            hits: 0,
            partial_hits: 0,
            misses: 0,
            covered_bytes: 0,
            limit_bytes: limit_bytes.min(MAX_METADATA_RANGE_CACHE_BYTES),
            global,
        }
    }

    fn set_limit_bytes(&mut self, limit_bytes: usize) {
        self.limit_bytes = limit_bytes.min(MAX_METADATA_RANGE_CACHE_BYTES);
        while self.bytes > self.limit_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                let len = old.len();
                self.bytes = self.bytes.saturating_sub(len);
                saturating_sub_atomic(&self.global.total_bytes, len);
            }
        }
    }
    fn body_caching_enabled(&self) -> bool {
        self.limit_bytes > DEFAULT_METADATA_RANGE_CACHE_BYTES
            && self.global.limit_bytes.load(Ordering::Acquire) > 0
    }
    fn evict_bytes(&mut self, target_release: usize) -> usize {
        let mut released = 0usize;
        while released < target_release {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                let len = old.len();
                self.bytes = self.bytes.saturating_sub(len);
                saturating_sub_atomic(&self.global.total_bytes, len);
                released = released.saturating_add(len);
            }
        }
        released
    }

    /// Copies all cached bytes that overlap the requested interval. Missing bytes
    /// are marked false so the caller can fetch only the uncovered gaps.
    fn get_overlapping(&mut self, start: u64, end: u64) -> (Vec<u8>, Vec<bool>) {
        let length =
            usize::try_from(end.saturating_sub(start).saturating_add(1)).unwrap_or_default();
        let mut output = vec![0u8; length];
        let mut covered = vec![false; length];
        let keys = self.order.iter().copied().collect::<Vec<_>>();
        let mut touched = Vec::new();

        for key in keys {
            if key.0 > end || key.1 < start {
                continue;
            }
            let Some(value) = self.entries.get(&key) else {
                continue;
            };
            let overlap_start = key.0.max(start);
            let overlap_end = key.1.min(end);
            let dst_start = usize::try_from(overlap_start - start).unwrap_or(length);
            let src_start = usize::try_from(overlap_start - key.0).unwrap_or(value.len());
            let copy_len = usize::try_from(overlap_end - overlap_start + 1).unwrap_or(0);
            if let (Some(dst_end), Some(src_end)) = (
                dst_start.checked_add(copy_len),
                src_start.checked_add(copy_len),
            ) {
                if dst_end <= length && src_end <= value.len() {
                    output[dst_start..dst_end].copy_from_slice(&value[src_start..src_end]);
                    covered[dst_start..dst_end].fill(true);
                    touched.push(key);
                }
            }
        }

        for key in touched {
            self.order.retain(|candidate| *candidate != key);
            self.order.push_back(key);
        }

        let covered_count = covered.iter().filter(|item| **item).count();
        self.covered_bytes = self.covered_bytes.saturating_add(covered_count as u64);
        if covered_count == length {
            self.hits = self.hits.saturating_add(1);
        } else if covered_count > 0 {
            self.partial_hits = self.partial_hits.saturating_add(1);
        } else {
            self.misses = self.misses.saturating_add(1);
        }
        (output, covered)
    }

    #[cfg(test)]
    fn get_contiguous_prefix(&mut self, start: u64, end: u64) -> Option<Vec<u8>> {
        if start > end {
            return None;
        }
        if self.limit_bytes == 0 {
            self.misses = self.misses.saturating_add(1);
            return None;
        }
        let copy_cap = self.limit_bytes.min(MAX_LEGACY_PREFIX_COPY_BYTES);
        let cache_end = end.min(start.saturating_add(copy_cap as u64 - 1));
        let cache_length = usize::try_from(cache_end - start + 1).unwrap_or_default();

        // Find covered intervals first. A middle-range cache miss returns without
        // allocating the old 2 MiB byte buffer plus its 2 MiB coverage bitmap.
        let mut covered_end: Option<u64> = None;
        loop {
            let cursor = match covered_end {
                Some(previous) if previous >= cache_end => break,
                Some(previous) => previous.saturating_add(1),
                None => start,
            };
            let mut furthest = covered_end;
            for &(entry_start, entry_end) in self.entries.keys() {
                if entry_start <= cursor && entry_end >= cursor {
                    let clipped_end = entry_end.min(cache_end);
                    if furthest.is_none_or(|current| clipped_end > current) {
                        furthest = Some(clipped_end);
                    }
                }
            }
            if furthest == covered_end {
                break;
            }
            covered_end = furthest;
        }

        let Some(prefix_end) = covered_end else {
            self.misses = self.misses.saturating_add(1);
            return None;
        };
        let prefix_len = usize::try_from(prefix_end - start + 1).unwrap_or_default();
        if prefix_len == 0 {
            self.misses = self.misses.saturating_add(1);
            return None;
        }

        self.covered_bytes = self.covered_bytes.saturating_add(prefix_len as u64);
        if prefix_len == cache_length {
            self.hits = self.hits.saturating_add(1);
        } else {
            self.partial_hits = self.partial_hits.saturating_add(1);
        }

        let mut output = vec![0_u8; prefix_len];
        let mut touched = Vec::new();
        for key in self.order.iter().copied() {
            let Some(value) = self.entries.get(&key) else {
                continue;
            };
            let overlap_start = key.0.max(start);
            let overlap_end = key.1.min(prefix_end);
            if overlap_start > overlap_end {
                continue;
            }
            let destination_start = usize::try_from(overlap_start - start).unwrap_or(prefix_len);
            let source_start = usize::try_from(overlap_start - key.0).unwrap_or(value.len());
            let copy_len = usize::try_from(overlap_end - overlap_start + 1).unwrap_or_default();
            if let (Some(destination_end), Some(source_end)) = (
                destination_start.checked_add(copy_len),
                source_start.checked_add(copy_len),
            ) {
                if destination_end <= output.len() && source_end <= value.len() {
                    output[destination_start..destination_end]
                        .copy_from_slice(&value[source_start..source_end]);
                    touched.push(key);
                }
            }
        }
        for key in touched {
            self.order.retain(|candidate| *candidate != key);
            self.order.push_back(key);
        }
        Some(output)
    }

    fn contiguous_prefix_len(&self, start: u64, max_len: usize) -> usize {
        if max_len == 0 {
            return 0;
        }
        let Ok(span) = u64::try_from(max_len - 1) else {
            return 0;
        };
        let cache_end = start.saturating_add(span);
        let mut covered_end: Option<u64> = None;
        loop {
            let cursor = match covered_end {
                Some(previous) if previous >= cache_end => break,
                Some(previous) => previous.saturating_add(1),
                None => start,
            };
            let mut furthest = covered_end;
            for &(entry_start, entry_end) in self.entries.keys() {
                if entry_start <= cursor && entry_end >= cursor {
                    let clipped_end = entry_end.min(cache_end);
                    if furthest.is_none_or(|current| clipped_end > current) {
                        furthest = Some(clipped_end);
                    }
                }
            }
            if furthest == covered_end {
                break;
            }
            covered_end = furthest;
        }
        covered_end
            .and_then(|end| usize::try_from(end - start + 1).ok())
            .unwrap_or_default()
    }

    fn copy_contiguous_prefix_into(&self, start: u64, output: &mut [u8]) -> usize {
        let prefix_len = self.contiguous_prefix_len(start, output.len());
        if prefix_len == 0 {
            return 0;
        }
        let end = start.saturating_add(prefix_len as u64 - 1);
        for key in self.order.iter().copied() {
            let Some(value) = self.entries.get(&key) else {
                continue;
            };
            let overlap_start = key.0.max(start);
            let overlap_end = key.1.min(end);
            if overlap_start > overlap_end {
                continue;
            }
            let destination_start = match usize::try_from(overlap_start - start) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let source_start = match usize::try_from(overlap_start - key.0) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let copy_len = match usize::try_from(overlap_end - overlap_start + 1) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if let (Some(destination_end), Some(source_end)) = (
                destination_start.checked_add(copy_len),
                source_start.checked_add(copy_len),
            ) {
                if destination_end <= prefix_len && source_end <= value.len() {
                    output[destination_start..destination_end]
                        .copy_from_slice(&value[source_start..source_end]);
                }
            }
        }
        prefix_len
    }

    /// Return cached contiguous media bytes as zero-copy slices no larger than a cache block.
    fn get_contiguous_prefix_chunks(&mut self, start: u64, end: u64) -> (VecDeque<Bytes>, u64) {
        if start > end || self.limit_bytes == 0 || self.entries.is_empty() {
            self.misses = self.misses.saturating_add(1);
            return (VecDeque::new(), 0);
        }
        let requested_len = end.saturating_sub(start).saturating_add(1);
        let mut cursor = start;
        let mut covered = 0u64;
        let mut chunks = VecDeque::new();
        let mut touched = Vec::new();
        while cursor <= end {
            let mut best: Option<(u64, u64)> = None;
            for &(entry_start, entry_end) in self.entries.keys() {
                if entry_start <= cursor && entry_end >= cursor {
                    let clipped_end = entry_end.min(end);
                    if best.is_none_or(|(_, prev_end)| clipped_end > prev_end.min(end)) {
                        best = Some((entry_start, entry_end));
                    }
                }
            }
            let Some(key) = best else {
                break;
            };
            let Some(entry) = self.entries.get(&key) else {
                break;
            };
            let clipped_end = key.1.min(end);
            let Ok(slice_start) = usize::try_from(cursor.saturating_sub(key.0)) else {
                break;
            };
            let Ok(slice_len) =
                usize::try_from(clipped_end.saturating_sub(cursor).saturating_add(1))
            else {
                break;
            };
            let Some(slice_end) = slice_start.checked_add(slice_len) else {
                break;
            };
            if slice_len == 0 || slice_end > entry.len() {
                break;
            }
            chunks.push_back(entry.slice(slice_start..slice_end));
            touched.push(key);
            covered = covered.saturating_add(slice_len as u64);
            if clipped_end == end {
                break;
            }
            cursor = clipped_end.saturating_add(1);
        }
        for key in touched {
            self.order.retain(|candidate| *candidate != key);
            self.order.push_back(key);
        }
        if covered == 0 {
            self.misses = self.misses.saturating_add(1);
        } else {
            self.covered_bytes = self.covered_bytes.saturating_add(covered);
            if covered == requested_len {
                self.hits = self.hits.saturating_add(1);
            } else {
                self.partial_hits = self.partial_hits.saturating_add(1);
            }
        }
        (chunks, covered)
    }

    fn has_prefix_bytes(&self, min_len: usize) -> bool {
        min_len == 0 || self.contiguous_prefix_len(0, min_len) >= min_len
    }

    fn starts_with_iso_bmff_magic(&self) -> bool {
        let mut prefix = [0_u8; 16];
        let prefix_len = self.copy_contiguous_prefix_into(0, &mut prefix);
        prefix_len >= 8 && looks_like_iso_bmff_prefix(&prefix[..prefix_len])
    }

    fn insert(&mut self, start: u64, end: u64, value: Vec<u8>) {
        let expected = end.saturating_sub(start).saturating_add(1);
        if start > end || expected != value.len() as u64 || value.is_empty() {
            return;
        }
        let bytes = Bytes::from(value);
        let mut offset = 0usize;
        while offset < bytes.len() {
            let chunk_len = (bytes.len() - offset).min(RANGE_CHUNK_BYTES);
            let Some(chunk_end_offset) = offset.checked_add(chunk_len) else {
                return;
            };
            let chunk_start = start.saturating_add(offset as u64);
            let chunk_end = chunk_start.saturating_add(chunk_len as u64 - 1);
            self.insert_bytes(
                chunk_start,
                chunk_end,
                bytes.slice(offset..chunk_end_offset),
            );
            offset = chunk_end_offset;
        }
    }
    fn insert_bytes(&mut self, start: u64, end: u64, value: Bytes) {
        let expected = end.saturating_sub(start).saturating_add(1);
        if start > end
            || expected != value.len() as u64
            || value.is_empty()
            || value.len() > self.limit_bytes
            || self.limit_bytes == 0
        {
            return;
        }
        let key = (start, end);
        if let Some(old) = self.entries.remove(&key) {
            let len = old.len();
            self.bytes = self.bytes.saturating_sub(len);
            saturating_sub_atomic(&self.global.total_bytes, len);
            self.order.retain(|candidate| *candidate != key);
        }
        while self.bytes.saturating_add(value.len()) > self.limit_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                let len = old.len();
                self.bytes = self.bytes.saturating_sub(len);
                saturating_sub_atomic(&self.global.total_bytes, len);
            }
        }
        let len = value.len();
        self.bytes = self.bytes.saturating_add(len);
        self.global.total_bytes.fetch_add(len, Ordering::AcqRel);
        self.entries.insert(key, value);
        self.order.push_back(key);
    }
}

impl Drop for RangeCache {
    fn drop(&mut self) {
        if self.bytes > 0 {
            saturating_sub_atomic(&self.global.total_bytes, self.bytes);
            self.bytes = 0;
        }
    }
}
/// Trim cross-stream cache entries by registry LRU order; release the registry lock
/// before acquiring any per-stream cache lock to avoid lock inversion.
fn trim_global_range_cache(
    registry_weak: &Weak<Mutex<StreamRegistry>>,
    global: &Arc<GlobalRangeCacheBudget>,
    preferred_keep: Option<&HostMediaSource>,
) {
    let _guard = lock_unpoison(&global.eviction_lock);
    let limit = global.limit_bytes.load(Ordering::Acquire);
    if global.total_bytes.load(Ordering::Acquire) <= limit {
        return;
    }
    let Some(registry) = registry_weak.upgrade() else {
        if let Some(keep) = preferred_keep {
            let used = global.total_bytes.load(Ordering::Acquire);
            if used > limit {
                lock_unpoison(&keep.range_cache).evict_bytes(used.saturating_sub(limit));
            }
        }
        return;
    };
    let sources = {
        let registry = lock_unpoison(&registry);
        registry
            .lru_order
            .iter()
            .filter_map(|id| {
                registry
                    .streams
                    .get(id)
                    .map(|entry| Arc::clone(&entry.source))
            })
            .collect::<Vec<_>>()
    };
    for source in &sources {
        let used = global.total_bytes.load(Ordering::Acquire);
        if used <= limit {
            return;
        }
        if preferred_keep.is_some_and(|keep| std::ptr::eq(Arc::as_ptr(source), keep)) {
            continue;
        }
        lock_unpoison(&source.range_cache).evict_bytes(used.saturating_sub(limit));
    }
    if let Some(keep) = preferred_keep {
        let used = global.total_bytes.load(Ordering::Acquire);
        if used > limit {
            lock_unpoison(&keep.range_cache).evict_bytes(used.saturating_sub(limit));
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ProxyDiagnosticState {
    stage: String,
    last_error: String,
    source_length: u64,
    content_type: String,
    cenc_key_registered: bool,
    cenc_index_ready: bool,
    sample_count: usize,
    subsample_count: usize,
    clear_bytes: u64,
    streamed_bytes: u64,
    encrypted_bytes: u64,
    max_sample_size: u64,
    max_subsamples_per_sample: usize,
    metadata_patch_count: usize,
    first_sample_offset: Option<u64>,
    first_sample_size: Option<u64>,
    last_range_start: Option<u64>,
    last_range_end: Option<u64>,
}

#[derive(Debug)]
pub(crate) enum MediaProxyError {
    InvalidUrl,
    AlreadyRunning,
    Startup,
    Closed,
}
impl MediaProxyError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::InvalidUrl => "invalid_argument",
            Self::AlreadyRunning => "already_running",
            Self::Startup => "media_proxy_start_failed",
            Self::Closed => "client_closed",
        }
    }
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::InvalidUrl => {
                "Media proxy requires a valid HTTPS URL without user-info or a fragment."
            }
            Self::AlreadyRunning => "A media proxy is already active for this client.",
            Self::Startup => "The media proxy could not be started.",
            Self::Closed => "The media proxy is closed and cannot be restarted.",
        }
    }
}

pub(crate) struct MediaProxyInfo {
    pub(crate) url: String,
    pub(crate) path_token_url: String,
    pub(crate) capability: String,
}

pub(crate) struct MediaProxyManager {
    // Lifecycle admission gate. Start/register/key registration keep it held until
    // their mutations are complete; close marks it permanently closed.
    closed: Mutex<bool>,
    session: Mutex<Option<ProxySession>>,
    registry: Arc<Mutex<StreamRegistry>>,
    cenc_keys: Mutex<VecDeque<CencKeyEntry>>,
    range_cache_limit_bytes: Mutex<Option<usize>>,
    range_cache_global: Arc<GlobalRangeCacheBudget>,
    max_active_streams: AtomicUsize,
}
impl Default for MediaProxyManager {
    fn default() -> Self {
        Self {
            closed: Mutex::new(false),
            session: Mutex::new(None),
            registry: Arc::new(Mutex::new(StreamRegistry::default())),
            cenc_keys: Mutex::new(VecDeque::new()),
            range_cache_limit_bytes: Mutex::new(None),
            range_cache_global: Arc::new(GlobalRangeCacheBudget::default()),
            max_active_streams: AtomicUsize::new(DEFAULT_MAX_ACTIVE_PROXY_STREAMS),
        }
    }
}

struct CencKeyEntry {
    url: String,
    key: Zeroizing<[u8; 16]>,
}
struct ProxySession {
    local_address: SocketAddr,
    capability: String,
    stop: tokio::sync::oneshot::Sender<()>,
    runtime: Runtime,
    worker: Option<JoinHandle<Result<(), RpcError>>>,
}

pub(crate) struct MediaProxyStreamInfo {
    pub(crate) stream_id: String,
    pub(crate) url: String,
    pub(crate) path_token_url: String,
    pub(crate) capability: String,
    pub(crate) reused: bool,
    pub(crate) active_streams: usize,
}

struct RegisteredStream {
    upstream_url: String,
    source: Arc<HostMediaSource>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct StreamRegistry {
    streams: HashMap<String, RegisteredStream>,
    by_url: HashMap<String, String>,
    lru_order: VecDeque<String>,
    last_stream_id: Option<String>,
    next_id: u64,
}

struct MultiStreamMediaSource {
    registry: Arc<Mutex<StreamRegistry>>,
}

impl MultiStreamMediaSource {
    fn lookup_and_touch(&self, media_id: &str) -> Option<Arc<HostMediaSource>> {
        let mut registry = lock_unpoison(&self.registry);
        let source = registry
            .streams
            .get(media_id)
            .map(|entry| Arc::clone(&entry.source))?;
        registry.lru_order.retain(|id| id != media_id);
        registry.lru_order.push_back(media_id.to_owned());
        Some(source)
    }
}

impl MediaSource for MultiStreamMediaSource {
    fn metadata(
        &self,
        media_id: &str,
        context: &OperationContext,
    ) -> Result<MediaMetadata, RpcError> {
        let source = self.lookup_and_touch(media_id).ok_or(RpcError::NotFound)?;
        source.metadata(media_id, context)
    }

    fn cached_metadata(&self, media_id: &str) -> Option<MediaMetadata> {
        let source = self.lookup_and_touch(media_id)?;
        source.cached_metadata(media_id)
    }

    fn open(&self, media_id: &str, context: &OperationContext) -> Result<MediaHandle, RpcError> {
        let source = self.lookup_and_touch(media_id).ok_or(RpcError::NotFound)?;
        source.open(media_id, context)
    }

    fn open_stream(
        self: Arc<Self>,
        media_id: &str,
        range: ByteRange,
        context: &OperationContext,
    ) -> MediaStreamFuture {
        let source = self.lookup_and_touch(media_id);
        match source {
            Some(source) => source.open_stream(media_id, range, context),
            None => Box::pin(async { Err(RpcError::NotFound) }),
        }
    }
}

impl MediaProxyManager {
    /// Registers CENC keys against validated URLs without replacing unrelated streams.
    /// The cache is bounded and never exposes key material outside this native component.
    pub(crate) fn register_cenc_key(
        &self,
        source_urls: Vec<String>,
        key: Zeroizing<[u8; 16]>,
    ) -> usize {
        let _closed = lock_unpoison(&self.closed);
        if *_closed {
            return 0;
        }
        let mut accepted = source_urls
            .into_iter()
            .filter(|url| valid_upstream_https_url(url))
            .collect::<Vec<_>>();
        accepted.sort();
        accepted.dedup();
        if accepted.is_empty() {
            return 0;
        }
        let mut cache = lock_unpoison(&self.cenc_keys);
        for url in &accepted {
            if let Some(pos) = cache.iter().position(|entry| entry.url == *url) {
                cache.remove(pos);
            }
            cache.push_back(CencKeyEntry {
                url: url.clone(),
                key: key.clone(),
            });
            while cache.len() > MAX_CACHED_CENC_KEYS {
                cache.pop_front();
            }
        }
        accepted.len()
    }

    /// Clears all retained CENC keys during client shutdown.
    pub(crate) fn clear_all_cenc_keys(&self) {
        lock_unpoison(&self.cenc_keys).clear();
    }

    /// Irreversibly closes the manager, drains the listener/streams, and clears keys.
    pub(crate) fn close(&self) {
        {
            let mut closed = lock_unpoison(&self.closed);
            *closed = true;
        }
        let _ = self.stop();
        self.clear_all_cenc_keys();
    }

    fn resolve_cenc_key(&self, upstream_url: &str) -> Option<Zeroizing<[u8; 16]>> {
        let mut cache = lock_unpoison(&self.cenc_keys);
        let pos = cache.iter().position(|entry| entry.url == upstream_url)?;
        let entry = cache.remove(pos)?;
        let key = entry.key.clone();
        cache.push_back(entry);
        Some(key)
    }

    pub(crate) fn has_cenc_key_for_url(&self, upstream_url: &str) -> bool {
        let closed = lock_unpoison(&self.closed);
        if *closed {
            return false;
        }
        lock_unpoison(&self.cenc_keys)
            .iter()
            .any(|entry| entry.url == upstream_url)
    }

    pub(crate) fn max_active_streams(&self) -> usize {
        self.max_active_streams.load(Ordering::Acquire)
    }
    pub(crate) fn set_max_active_streams(&self, max_streams: usize) -> Result<usize, &'static str> {
        if !(MIN_ACTIVE_PROXY_STREAMS..=MAX_ACTIVE_PROXY_STREAMS_LIMIT).contains(&max_streams) {
            return Err("max_streams must be between 4 and 64.");
        }
        let closed = lock_unpoison(&self.closed);
        if *closed {
            return Err("Core client is closed.");
        }
        self.max_active_streams
            .store(max_streams, Ordering::Release);
        let mut registry = lock_unpoison(&self.registry);
        while registry.streams.len() > max_streams {
            let Some(oldest_id) = registry.lru_order.pop_front() else {
                break;
            };
            if let Some(evicted) = registry.streams.remove(&oldest_id) {
                if registry
                    .by_url
                    .get(&evicted.upstream_url)
                    .is_some_and(|mapped| mapped == &oldest_id)
                {
                    registry.by_url.remove(&evicted.upstream_url);
                }
                if registry.last_stream_id.as_deref() == Some(oldest_id.as_str()) {
                    registry.last_stream_id = registry.lru_order.back().cloned();
                }
                evicted.cancel.cancel();
            }
        }
        Ok(registry.streams.len())
    }
    pub(crate) fn range_cache_per_stream_limit_bytes(&self) -> usize {
        self.current_range_cache_limit_bytes()
    }
    pub(crate) fn range_cache_total_bytes(&self) -> usize {
        self.range_cache_global.total_bytes.load(Ordering::Acquire)
    }
    pub(crate) fn range_cache_total_limit_bytes(&self) -> usize {
        self.range_cache_global.limit_bytes.load(Ordering::Acquire)
    }

    fn current_range_cache_limit_bytes(&self) -> usize {
        lock_unpoison(&self.range_cache_limit_bytes)
            .unwrap_or(DEFAULT_RANGE_CACHE_LIMIT_BYTES)
            .min(MAX_METADATA_RANGE_CACHE_BYTES)
    }

    pub(crate) fn set_range_cache_limit_bytes(
        &self,
        limit_bytes: usize,
    ) -> Result<usize, &'static str> {
        self.set_range_cache_limits(limit_bytes, None)
            .map(|(count, _)| count)
    }
    pub(crate) fn set_range_cache_limits(
        &self,
        limit_bytes: usize,
        total_limit_bytes: Option<usize>,
    ) -> Result<(usize, usize), &'static str> {
        if limit_bytes > MAX_METADATA_RANGE_CACHE_BYTES {
            return Err("max_bytes exceeds the Core native media Range-cache limit.");
        }
        if total_limit_bytes.is_some_and(|limit| limit > MAX_TOTAL_RANGE_CACHE_BYTES) {
            return Err("max_total_bytes exceeds the Core native global media Range-cache limit.");
        }
        let closed = lock_unpoison(&self.closed);
        if *closed {
            return Err("Core client is closed.");
        }
        *lock_unpoison(&self.range_cache_limit_bytes) = Some(limit_bytes);
        let total = total_limit_bytes
            .unwrap_or_else(|| self.range_cache_global.limit_bytes.load(Ordering::Acquire));
        self.range_cache_global
            .limit_bytes
            .store(total, Ordering::Release);
        let sources = {
            let registry = lock_unpoison(&self.registry);
            registry
                .streams
                .values()
                .map(|entry| Arc::clone(&entry.source))
                .collect::<Vec<_>>()
        };
        drop(closed);
        for source in &sources {
            lock_unpoison(&source.range_cache).set_limit_bytes(limit_bytes);
        }
        trim_global_range_cache(
            &Arc::downgrade(&self.registry),
            &self.range_cache_global,
            None,
        );
        Ok((sources.len(), total))
    }

    pub(crate) fn active_stream_count(&self) -> usize {
        lock_unpoison(&self.registry).streams.len()
    }

    fn ensure_server_locked(
        &self,
        state: &mut Option<ProxySession>,
    ) -> Result<(SocketAddr, String), MediaProxyError> {
        if let Some(session) = state.as_ref() {
            if session
                .worker
                .as_ref()
                .is_none_or(|worker| !worker.is_finished())
            {
                return Ok((session.local_address, session.capability.clone()));
            }
        }
        if let Some(stale) = state.take() {
            let _ = stale.stop.send(());
            stale.runtime.cancel_all();
            if let Some(worker) = stale.worker {
                let _ = worker.join();
            }
        }
        let address: SocketAddr = "127.0.0.1:0"
            .parse()
            .map_err(|_| MediaProxyError::Startup)?;
        let options = RpcServerOptions {
            io_chunk_bytes: PROXY_IO_CHUNK_BYTES,
            worker_count: PROXY_WORKER_COUNT,
            write_timeout: PROXY_MEDIA_WRITE_TIMEOUT,
            ..RpcServerOptions::default()
        };
        let server =
            Arc::new(RpcServer::bind(address, options).map_err(|_| MediaProxyError::Startup)?);
        let local_address = server.local_addr().map_err(|_| MediaProxyError::Startup)?;
        let capability = server.capability_for_native_host();
        let runtime_limits = RuntimeLimits {
            max_concurrent_operations: PROXY_MAX_CONCURRENT_OPERATIONS,
            ..RuntimeLimits::default()
        };
        let runtime = Runtime::new(runtime_limits, 8).map_err(|_| MediaProxyError::Startup)?;
        let (stop, stop_receiver) = tokio::sync::oneshot::channel();
        let worker_server = Arc::clone(&server);
        let worker_runtime = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MultiStreamMediaSource {
            registry: Arc::clone(&self.registry),
        });
        let worker = thread::Builder::new()
            .name("bxg-media-proxy".to_owned())
            .spawn(move || worker_server.serve_until_hyper(worker_runtime, source, stop_receiver))
            .map_err(|_| MediaProxyError::Startup)?;
        *state = Some(ProxySession {
            local_address,
            capability: capability.clone(),
            stop,
            runtime,
            worker: Some(worker),
        });
        Ok((local_address, capability))
    }

    fn build_host_source(
        &self,
        upstream_url: &str,
        transport: Arc<super::ClientTransport>,
        timeout_ms: Arc<AtomicU64>,
        cenc_key: Option<Zeroizing<[u8; 16]>>,
        stream_cancel: CancellationToken,
    ) -> Arc<HostMediaSource> {
        let diagnostics = Arc::new(Mutex::new(ProxyDiagnosticState {
            stage: "proxy_start".to_owned(),
            cenc_key_registered: cenc_key.is_some(),
            ..ProxyDiagnosticState::default()
        }));
        Arc::new(HostMediaSource {
            transport,
            upstream_url: upstream_url.to_owned(),
            timeout_ms,
            cenc_key,
            stream_cancel,
            init_lock: Mutex::new(()),
            cached: Mutex::new(None),
            diagnostics,
            streamed_bytes: Arc::new(AtomicU64::new(0)),
            range_cache: Arc::new(Mutex::new(RangeCache::with_limit_and_global(
                self.current_range_cache_limit_bytes(),
                Arc::clone(&self.range_cache_global),
            ))),
            range_cache_global: Arc::clone(&self.range_cache_global),
            registry_weak: Arc::downgrade(&self.registry),
        })
    }

    pub(crate) fn register_stream(
        &self,
        upstream_url: &str,
        transport: Arc<super::ClientTransport>,
        timeout_ms: Arc<AtomicU64>,
    ) -> Result<MediaProxyStreamInfo, MediaProxyError> {
        let _closed = lock_unpoison(&self.closed);
        if *_closed {
            return Err(MediaProxyError::Closed);
        }
        if !valid_upstream_https_url(upstream_url) {
            return Err(MediaProxyError::InvalidUrl);
        }
        // Keep session before registry locked through insertion so Stop cannot race
        // between server creation and stream registration.
        let mut session_state = lock_unpoison(&self.session);
        let (local_address, capability) = self.ensure_server_locked(&mut session_state)?;
        let cenc_key = self.resolve_cenc_key(upstream_url);
        let mut registry = lock_unpoison(&self.registry);
        if let Some(existing_id) = registry.by_url.get(upstream_url).cloned() {
            let needs_key_upgrade = registry
                .streams
                .get(&existing_id)
                .is_some_and(|entry| entry.source.cenc_key.as_deref() != cenc_key.as_deref());
            if !needs_key_upgrade && registry.streams.contains_key(&existing_id) {
                registry.lru_order.retain(|id| id != &existing_id);
                registry.lru_order.push_back(existing_id.clone());
                registry.last_stream_id = Some(existing_id.clone());
                return Ok(MediaProxyStreamInfo {
                    url: format!("http://{local_address}/v1/media/{existing_id}"),
                    path_token_url: format!(
                        "http://{local_address}/v1/media/{capability}/{existing_id}"
                    ),
                    stream_id: existing_id,
                    capability,
                    reused: true,
                    active_streams: registry.streams.len(),
                });
            }
            if let Some(old) = registry.streams.remove(&existing_id) {
                old.cancel.cancel();
            }
            registry.by_url.remove(upstream_url);
            registry.lru_order.retain(|id| id != &existing_id);
        }
        while registry.streams.len() >= self.max_active_streams.load(Ordering::Acquire) {
            let Some(oldest_id) = registry.lru_order.pop_front() else {
                break;
            };
            if let Some(evicted) = registry.streams.remove(&oldest_id) {
                if registry
                    .by_url
                    .get(&evicted.upstream_url)
                    .is_some_and(|mapped| mapped == &oldest_id)
                {
                    registry.by_url.remove(&evicted.upstream_url);
                }
                evicted.cancel.cancel();
            }
        }
        registry.next_id = registry
            .next_id
            .checked_add(1)
            .ok_or(MediaProxyError::Startup)?;
        let stream_id = format!("s{}", registry.next_id);
        let stream_cancel = CancellationToken::default();
        let source = self.build_host_source(
            upstream_url,
            transport,
            timeout_ms,
            cenc_key,
            stream_cancel.clone(),
        );
        registry.streams.insert(
            stream_id.clone(),
            RegisteredStream {
                upstream_url: upstream_url.to_owned(),
                source,
                cancel: stream_cancel,
            },
        );
        registry
            .by_url
            .insert(upstream_url.to_owned(), stream_id.clone());
        registry.lru_order.push_back(stream_id.clone());
        registry.last_stream_id = Some(stream_id.clone());
        Ok(MediaProxyStreamInfo {
            url: format!("http://{local_address}/v1/media/{stream_id}"),
            path_token_url: format!("http://{local_address}/v1/media/{capability}/{stream_id}"),
            stream_id,
            capability,
            reused: false,
            active_streams: registry.streams.len(),
        })
    }

    pub(crate) fn unregister_stream(&self, stream_id: &str) -> (bool, usize) {
        let mut registry = lock_unpoison(&self.registry);
        let Some(removed) = registry.streams.remove(stream_id) else {
            return (false, registry.streams.len());
        };
        registry.lru_order.retain(|id| id != stream_id);
        if registry
            .by_url
            .get(&removed.upstream_url)
            .is_some_and(|mapped| mapped == stream_id)
        {
            registry.by_url.remove(&removed.upstream_url);
        }
        if registry.last_stream_id.as_deref() == Some(stream_id) {
            registry.last_stream_id = registry.lru_order.back().cloned();
        }
        removed.cancel.cancel();
        (true, registry.streams.len())
    }

    pub(crate) fn start(
        &self,
        upstream_url: &str,
        transport: Arc<super::ClientTransport>,
        timeout_ms: Arc<AtomicU64>,
    ) -> Result<MediaProxyInfo, MediaProxyError> {
        let _closed = lock_unpoison(&self.closed);
        if *_closed {
            return Err(MediaProxyError::Closed);
        }
        if !valid_upstream_https_url(upstream_url) {
            return Err(MediaProxyError::InvalidUrl);
        }
        // Preserve the session -> registry lock order until the stream is visible.
        let mut session_state = lock_unpoison(&self.session);
        let (local_address, capability) = self.ensure_server_locked(&mut session_state)?;
        let cenc_key = self.resolve_cenc_key(upstream_url);
        let mut registry = lock_unpoison(&self.registry);
        if registry.streams.contains_key(MEDIA_ID) {
            return Err(MediaProxyError::AlreadyRunning);
        }
        if let Some(existing_id) = registry.by_url.get(upstream_url).cloned() {
            let needs_key_upgrade = registry
                .streams
                .get(&existing_id)
                .is_some_and(|entry| entry.source.cenc_key.as_deref() != cenc_key.as_deref());
            if !needs_key_upgrade && registry.streams.contains_key(&existing_id) {
                registry.lru_order.retain(|id| id != &existing_id);
                registry.lru_order.push_back(existing_id.clone());
                registry.last_stream_id = Some(existing_id.clone());
                return Ok(MediaProxyInfo {
                    url: format!("http://{local_address}/v1/media/{existing_id}"),
                    path_token_url: format!(
                        "http://{local_address}/v1/media/{capability}/{existing_id}"
                    ),
                    capability,
                });
            }
            if let Some(old) = registry.streams.remove(&existing_id) {
                old.cancel.cancel();
            }
            registry.by_url.remove(upstream_url);
            registry.lru_order.retain(|id| id != &existing_id);
        }
        while registry.streams.len() >= self.max_active_streams.load(Ordering::Acquire) {
            let Some(oldest_id) = registry.lru_order.pop_front() else {
                break;
            };
            if let Some(evicted) = registry.streams.remove(&oldest_id) {
                if registry
                    .by_url
                    .get(&evicted.upstream_url)
                    .is_some_and(|mapped| mapped == &oldest_id)
                {
                    registry.by_url.remove(&evicted.upstream_url);
                }
                evicted.cancel.cancel();
            }
        }
        let stream_cancel = CancellationToken::default();
        let source = self.build_host_source(
            upstream_url,
            transport,
            timeout_ms,
            cenc_key,
            stream_cancel.clone(),
        );
        registry.streams.insert(
            MEDIA_ID.to_owned(),
            RegisteredStream {
                upstream_url: upstream_url.to_owned(),
                source,
                cancel: stream_cancel,
            },
        );
        registry
            .by_url
            .insert(upstream_url.to_owned(), MEDIA_ID.to_owned());
        registry.lru_order.retain(|id| id != MEDIA_ID);
        registry.lru_order.push_back(MEDIA_ID.to_owned());
        registry.last_stream_id = Some(MEDIA_ID.to_owned());
        drop(registry);
        drop(session_state);
        Ok(MediaProxyInfo {
            url: format!("http://{local_address}/v1/media/{MEDIA_ID}"),
            path_token_url: format!("http://{local_address}/v1/media/{capability}/{MEDIA_ID}"),
            capability,
        })
    }

    pub(crate) fn stop(&self) -> bool {
        // Use the same lock order as start/register: session, then registry.
        let mut session_state = lock_unpoison(&self.session);
        let had_streams = {
            let mut registry = lock_unpoison(&self.registry);
            let had = !registry.streams.is_empty();
            for (_, entry) in registry.streams.drain() {
                entry.cancel.cancel();
            }
            registry.by_url.clear();
            registry.lru_order.clear();
            registry.last_stream_id = None;
            had
        };
        let session = session_state.take();
        let Some(session) = session else {
            return had_streams;
        };
        let _ = session.stop.send(());
        session.runtime.cancel_all();
        if let Some(worker) = session.worker {
            let _ = worker.join();
        }
        true
    }

    pub(crate) fn diagnostics_json(&self) -> Value {
        let source = {
            let registry = lock_unpoison(&self.registry);
            registry
                .last_stream_id
                .as_ref()
                .and_then(|id| registry.streams.get(id))
                .or_else(|| registry.streams.get(MEDIA_ID))
                .map(|entry| Arc::clone(&entry.source))
        };
        match source {
            Some(source) => {
                let diagnostic = lock_unpoison(&source.diagnostics).clone();
                let cache = lock_unpoison(&source.range_cache);
                format_diagnostics(
                    &diagnostic,
                    &cache,
                    source.streamed_bytes.load(Ordering::Relaxed),
                )
            }
            None => format_diagnostics(&ProxyDiagnosticState::default(), &RangeCache::default(), 0),
        }
    }

    pub(crate) fn streams_json(&self) -> Value {
        let entries = {
            let registry = lock_unpoison(&self.registry);
            registry
                .streams
                .iter()
                .map(|(id, entry)| (id.clone(), Arc::clone(&entry.source)))
                .collect::<Vec<_>>()
        };
        let mut rows = Vec::with_capacity(entries.len());
        for (stream_id, source) in entries {
            let diagnostic = lock_unpoison(&source.diagnostics).clone();
            let cache = lock_unpoison(&source.range_cache);
            rows.push(json!({
                "stream_id": stream_id, "stage": diagnostic.stage,
                "source_length_bytes": diagnostic.source_length,
                "cenc_key_registered": diagnostic.cenc_key_registered,
                "cenc_index_ready": diagnostic.cenc_index_ready,
                "range_cache_bytes": cache.bytes, "range_cache_hits": cache.hits, "range_cache_misses": cache.misses, "range_cache_limit_bytes": cache.limit_bytes
            }));
        }
        Value::Array(rows)
    }

    pub(crate) fn is_active(&self) -> bool {
        let mut state = lock_unpoison(&self.session);
        let finished = state
            .as_ref()
            .and_then(|session| session.worker.as_ref())
            .is_some_and(JoinHandle::is_finished);
        if finished {
            if let Some(session) = state.take() {
                let _ = session.stop.send(());
                session.runtime.cancel_all();
                if let Some(worker) = session.worker {
                    let _ = worker.join();
                }
            }
            false
        } else {
            state.is_some()
        }
    }
}

fn format_diagnostics(
    diagnostic: &ProxyDiagnosticState,
    cache: &RangeCache,
    async_streamed_bytes: u64,
) -> Value {
    json!({
        "stage": diagnostic.stage, "last_error": diagnostic.last_error,
        "source_length_bytes": diagnostic.source_length, "content_type": diagnostic.content_type,
        "cenc_key_registered": diagnostic.cenc_key_registered, "cenc_index_ready": diagnostic.cenc_index_ready,
        "sample_count": diagnostic.sample_count, "subsample_count": diagnostic.subsample_count,
        "clear_bytes": diagnostic.clear_bytes,
        "streamed_bytes": diagnostic.streamed_bytes.saturating_add(async_streamed_bytes),
        "encrypted_bytes": diagnostic.encrypted_bytes,
        "max_sample_size": diagnostic.max_sample_size, "max_subsamples_per_sample": diagnostic.max_subsamples_per_sample,
        "metadata_patch_count": diagnostic.metadata_patch_count, "first_sample_offset": diagnostic.first_sample_offset,
        "first_sample_size": diagnostic.first_sample_size, "last_range_start": diagnostic.last_range_start,
        "last_range_end": diagnostic.last_range_end,
        "range_cache": { "hits": cache.hits, "partial_hits": cache.partial_hits, "misses": cache.misses,
            "covered_bytes": cache.covered_bytes, "cached_bytes": cache.bytes, "entry_count": cache.entries.len(),
            "limit_bytes": cache.limit_bytes }
    })
}

fn record_media_stream_error(
    diagnostics: &Arc<Mutex<ProxyDiagnosticState>>,
    stage: &'static str,
    code: &'static str,
) {
    let mut diagnostic = lock_unpoison(diagnostics);
    diagnostic.stage = stage.to_owned();
    diagnostic.last_error = code.to_owned();
}

fn record_media_stream_error_if_empty(
    diagnostics: &Arc<Mutex<ProxyDiagnosticState>>,
    stage: &'static str,
    code: &'static str,
) {
    let mut diagnostic = lock_unpoison(diagnostics);
    if diagnostic.last_error.is_empty() {
        diagnostic.stage = stage.to_owned();
        diagnostic.last_error = code.to_owned();
    }
}

fn upstream_open_error_code(error: &RpcError) -> &'static str {
    match error {
        RpcError::Cancelled => "stream_cancelled",
        RpcError::InvalidRequest => "upstream_response_rejected",
        RpcError::Io(error) if error.kind() == io::ErrorKind::TimedOut => "upstream_header_timeout",
        RpcError::Io(_) => "upstream_connection_failed",
        _ => "upstream_open_failed",
    }
}

fn record_media_stream_io_error(diagnostics: &Arc<Mutex<ProxyDiagnosticState>>, error: &io::Error) {
    {
        let diagnostic = lock_unpoison(diagnostics);
        if matches!(
            diagnostic.last_error.as_str(),
            "lazy_window_index_failed"
                | "cenc_transform_chunk_failed"
                | "cenc_transform_init_failed"
        ) {
            return;
        }
    }
    let code = match error.kind() {
        io::ErrorKind::Interrupted => return,
        io::ErrorKind::TimedOut => "upstream_chunk_idle_timeout",
        io::ErrorKind::UnexpectedEof => "upstream_range_early_eof",
        io::ErrorKind::InvalidData => "upstream_range_invalid_data",
        _ => "upstream_chunk_read_failed",
    };
    record_media_stream_error(diagnostics, "stream_read_failed", code);
}

fn lock_unpoison<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    match lock.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[derive(Clone)]
struct CachedMediaMetadata {
    resolved_url: String,
    length: u64,
    content_type: String,
    cenc_index: Option<Arc<CencMp4Index>>,
    index_probed: bool,
}

struct HostMediaSource {
    transport: Arc<super::ClientTransport>,
    upstream_url: String,
    timeout_ms: Arc<AtomicU64>,
    cenc_key: Option<Zeroizing<[u8; 16]>>,
    stream_cancel: CancellationToken,
    init_lock: Mutex<()>,
    cached: Mutex<Option<CachedMediaMetadata>>,
    diagnostics: Arc<Mutex<ProxyDiagnosticState>>,
    streamed_bytes: Arc<AtomicU64>,
    range_cache: Arc<Mutex<RangeCache>>,
    range_cache_global: Arc<GlobalRangeCacheBudget>,
    registry_weak: Weak<Mutex<StreamRegistry>>,
}

fn looks_like_iso_bmff_prefix(bytes: &[u8]) -> bool {
    if bytes.len() < 8 {
        return false;
    }
    let size32 = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if !(size32 >= 8 || (size32 == 1 && bytes.len() >= 16)) {
        return false;
    }
    matches!(
        &bytes[4..8],
        b"ftyp" | b"styp" | b"moov" | b"pssh" | b"moof"
    )
}

fn is_mp4_media(metadata: &CachedMediaMetadata) -> bool {
    let content_type = metadata.content_type.split(';').next().unwrap_or("").trim();
    content_type.eq_ignore_ascii_case("video/mp4")
        || content_type.eq_ignore_ascii_case("application/mp4")
        || {
            let url_path = metadata.resolved_url.split('?').next().unwrap_or("");
            url_path
                .as_bytes()
                .get(url_path.len().saturating_sub(4)..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".mp4"))
        }
}

impl HostMediaSource {
    fn is_mp4_media(&self, metadata: &CachedMediaMetadata) -> bool {
        is_mp4_media(metadata) || {
            let cache = lock_unpoison(&self.range_cache);
            cache.starts_with_iso_bmff_magic()
        }
    }

    fn probe_metadata_with_prefetch(
        &self,
        context: &OperationContext,
    ) -> Result<CachedMediaMetadata, RpcError> {
        if let Some(existing) = lock_unpoison(&self.cached).clone() {
            return Ok(existing);
        }
        {
            let _init = lock_unpoison(&self.init_lock);
            if let Some(existing) = lock_unpoison(&self.cached).clone() {
                return Ok(existing);
            }
            let cancellation = context.cancellation_token();
            let prefetch_end = (RANGE_CHUNK_BYTES as u64).saturating_sub(1);
            match exchange_following_https_redirects(
                &self.transport,
                &self.upstream_url,
                "GET",
                Some((0, prefetch_end)),
                cancellation,
                &self.stream_cancel,
                &self.timeout_ms,
                RANGE_CHUNK_BYTES,
            ) {
                Ok((response, resolved_url)) => {
                    let resolved = if response.status == 206 {
                        single_header(&response.headers, "content-range")
                            .ok()
                            .flatten()
                            .and_then(|header| parse_content_range(Some(header)).ok())
                            .and_then(|(start, end, total)| {
                                let expected_len = end.saturating_sub(start).saturating_add(1);
                                let content_type = media_content_type(&response.headers).ok()?;
                                (start == 0
                                    && total > 0
                                    && total <= MAX_MEDIA_BYTES
                                    && expected_len == response.body.len() as u64)
                                    .then_some((
                                        resolved_url,
                                        total,
                                        content_type,
                                        end,
                                        response.body,
                                    ))
                            })
                    } else if response.status == 200 && !response.body.is_empty() {
                        let body_len = response.body.len() as u64;
                        let declared = single_header(&response.headers, "content-length")
                            .ok()
                            .flatten()
                            .and_then(|value| value.trim().parse::<u64>().ok());
                        media_content_type(&response.headers)
                            .ok()
                            .filter(|_| {
                                declared.is_none_or(|len| len == body_len)
                                    && body_len <= MAX_MEDIA_BYTES
                            })
                            .map(|content_type| {
                                (
                                    resolved_url,
                                    body_len,
                                    content_type,
                                    body_len.saturating_sub(1),
                                    response.body,
                                )
                            })
                    } else {
                        None
                    };
                    if let Some((resolved_url, length, content_type, end, body)) = resolved {
                        lock_unpoison(&self.range_cache).insert(0, end, body);
                        trim_global_range_cache(
                            &self.registry_weak,
                            &self.range_cache_global,
                            Some(self),
                        );
                        let result = CachedMediaMetadata {
                            resolved_url,
                            length,
                            content_type,
                            cenc_index: None,
                            index_probed: false,
                        };
                        {
                            let mut diagnostic = lock_unpoison(&self.diagnostics);
                            diagnostic.stage = "metadata_ready".to_owned();
                            diagnostic.source_length = result.length;
                            diagnostic.content_type = result.content_type.clone();
                            diagnostic.last_error.clear();
                        }
                        *lock_unpoison(&self.cached) = Some(result.clone());
                        return Ok(result);
                    }
                }
                Err(RpcError::Cancelled) => return Err(RpcError::Cancelled),
                Err(_) => {}
            }
        }
        self.probe_metadata(context)
    }

    fn probe_metadata(&self, context: &OperationContext) -> Result<CachedMediaMetadata, RpcError> {
        if let Some(existing) = lock_unpoison(&self.cached).clone() {
            return Ok(existing);
        }
        let _init = lock_unpoison(&self.init_lock);
        if let Some(existing) = lock_unpoison(&self.cached).clone() {
            return Ok(existing);
        }
        let cancellation = context.cancellation_token();
        let head = exchange_following_https_redirects(
            &self.transport,
            &self.upstream_url,
            "HEAD",
            None,
            cancellation,
            &self.stream_cancel,
            &self.timeout_ms,
            MAX_HEAD_BODY_BYTES,
        );
        let probed = match head {
            Ok((response, resolved_url)) if response.status == 200 && response.body.is_empty() => {
                match single_header(&response.headers, "content-length")?
                    .and_then(|value| value.trim().parse::<u64>().ok())
                {
                    Some(length) if length > 0 && length <= MAX_MEDIA_BYTES => {
                        Some((resolved_url, length, media_content_type(&response.headers)?))
                    }
                    _ => None,
                }
            }
            Err(RpcError::Cancelled) => return Err(RpcError::Cancelled),
            _ => None,
        };
        let (resolved_url, length, content_type) = match probed {
            Some(value) => value,
            None => {
                // Signed CDNs may reject HEAD or omit Content-Length.
                let (response, resolved_url) = exchange_following_https_redirects(
                    &self.transport,
                    &self.upstream_url,
                    "GET",
                    Some((0, 0)),
                    cancellation,
                    &self.stream_cancel,
                    &self.timeout_ms,
                    1,
                )?;
                let content_type = media_content_type(&response.headers)?;
                let length = if response.status == 206 {
                    let (start, end, total) =
                        parse_content_range(single_header(&response.headers, "content-range")?)?;
                    if start != 0 || end != 0 || response.body.len() != 1 {
                        return Err(RpcError::InvalidRequest);
                    }
                    total
                } else if response.status == 200 && response.body.len() == 1 {
                    let declared = single_header(&response.headers, "content-length")?
                        .and_then(|value| value.trim().parse::<u64>().ok());
                    if declared != Some(1) {
                        return Err(RpcError::InvalidRequest);
                    }
                    1
                } else {
                    return Err(RpcError::InvalidRequest);
                };
                (resolved_url, length, content_type)
            }
        };
        if length == 0 || length > MAX_MEDIA_BYTES {
            return Err(RpcError::InvalidRequest);
        }
        let result = CachedMediaMetadata {
            resolved_url,
            length,
            content_type,
            cenc_index: None,
            index_probed: false,
        };
        {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "metadata_ready".to_owned();
            diagnostic.source_length = result.length;
            diagnostic.content_type = result.content_type.clone();
            diagnostic.last_error.clear();
        }
        *lock_unpoison(&self.cached) = Some(result.clone());
        Ok(result)
    }

    fn index_snapshot_for_range(
        &self,
        metadata: &CachedMediaMetadata,
        context: &OperationContext,
        range: ByteRange,
    ) -> Result<Option<Arc<CencMp4Index>>, RpcError> {
        let Some(index) = metadata.cenc_index.as_ref() else {
            return Ok(None);
        };
        let end_exclusive = range
            .end_inclusive
            .checked_add(1)
            .ok_or(RpcError::InvalidRequest)?;
        if !index.is_lazy() {
            return Ok(Some(Arc::clone(index)));
        }
        let mut reader = HostRangeReader {
            transport: Arc::clone(&self.transport),
            upstream_url: metadata.resolved_url.clone(),
            timeout_ms: Arc::clone(&self.timeout_ms),
            cancellation: context.cancellation_token().clone(),
            stream_cancel: self.stream_cancel.clone(),
            length: metadata.length,
            position: range.start,
            range_cache: Arc::clone(&self.range_cache),
            range_cache_global: Arc::clone(&self.range_cache_global),
            registry_weak: self.registry_weak.clone(),
            diagnostics: Arc::clone(&self.diagnostics),
            cache_writes: true,
        };
        let snapshot = index
            .index_for_range(&mut reader, range.start..end_exclusive)
            .map_err(|error| {
                let cancelled = context.is_cancelled()
                    || self.stream_cancel.is_cancelled()
                    || matches!(
                        &error,
                        core_media::MediaError::Io(source)
                            if source.kind() == io::ErrorKind::Interrupted
                    );
                if cancelled {
                    return RpcError::Cancelled;
                }
                let mut diagnostic = lock_unpoison(&self.diagnostics);
                diagnostic.stage = "cenc_range_index_failed".to_owned();
                diagnostic.last_error = error.to_string();
                RpcError::InvalidRequest
            })?;
        Ok(Some(Arc::new(snapshot)))
    }

    fn probe_and_index(&self, context: &OperationContext) -> Result<CachedMediaMetadata, RpcError> {
        let mut metadata = self.probe_metadata_with_prefetch(context)?;
        if metadata.cenc_index.is_some() || metadata.index_probed {
            return Ok(metadata);
        }
        let has_cenc_key = self.cenc_key.is_some();
        let _init = lock_unpoison(&self.init_lock);
        metadata = lock_unpoison(&self.cached)
            .clone()
            .ok_or(RpcError::InvalidRequest)?;
        if metadata.cenc_index.is_some() || metadata.index_probed {
            return Ok(metadata);
        }
        if !has_cenc_key && metadata.length >= 8 && !self.is_mp4_media(&metadata) {
            // HEAD and a one-byte GET fallback cannot distinguish a protected MP4
            // from an opaque octet-stream URL. Fetch enough of the real prefix to
            // classify both normal and extended-size ISO BMFF headers before bypassing CENC.
            let sniff_length = metadata.length.min(16) as usize;
            let has_prefix = lock_unpoison(&self.range_cache).has_prefix_bytes(sniff_length);
            if !has_prefix {
                let sniff_end = metadata.length.min(16).saturating_sub(1);
                let sniff_reader = HostRangeReader {
                    transport: Arc::clone(&self.transport),
                    upstream_url: metadata.resolved_url.clone(),
                    timeout_ms: Arc::clone(&self.timeout_ms),
                    cancellation: context.cancellation_token().clone(),
                    stream_cancel: self.stream_cancel.clone(),
                    length: metadata.length,
                    position: 0,
                    range_cache: Arc::clone(&self.range_cache),
                    range_cache_global: Arc::clone(&self.range_cache_global),
                    registry_weak: self.registry_weak.clone(),
                    diagnostics: Arc::clone(&self.diagnostics),
                    cache_writes: true,
                };
                if let Err(error) = sniff_reader.fetch(0, sniff_end) {
                    if error.kind() == io::ErrorKind::Interrupted
                        || context.is_cancelled()
                        || self.stream_cancel.is_cancelled()
                    {
                        return Err(RpcError::Cancelled);
                    }
                    let mut diagnostic = lock_unpoison(&self.diagnostics);
                    diagnostic.stage = "mp4_magic_sniff_failed".to_owned();
                    diagnostic.last_error = "unable_to_sniff_media_header_without_key".to_owned();
                    return Err(RpcError::InvalidRequest);
                }
            }
        }
        if !has_cenc_key && !self.is_mp4_media(&metadata) {
            metadata.index_probed = true;
            *lock_unpoison(&self.cached) = Some(metadata.clone());
            return Ok(metadata);
        }

        {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = if has_cenc_key {
                "cenc_index_start"
            } else {
                "clear_mp4_index_start"
            }
            .to_owned();
            diagnostic.cenc_key_registered = has_cenc_key;
            diagnostic.source_length = metadata.length;
            diagnostic.content_type = metadata.content_type.clone();
            diagnostic.last_error.clear();
        }
        let probe_reader = HostRangeReader {
            transport: Arc::clone(&self.transport),
            upstream_url: metadata.resolved_url.clone(),
            timeout_ms: Arc::clone(&self.timeout_ms),
            cancellation: context.cancellation_token().clone(),
            stream_cancel: self.stream_cancel.clone(),
            length: metadata.length,
            position: 0,
            range_cache: Arc::clone(&self.range_cache),
            range_cache_global: Arc::clone(&self.range_cache_global),
            registry_weak: self.registry_weak.clone(),
            diagnostics: Arc::clone(&self.diagnostics),
            cache_writes: true,
        };
        let built = if has_cenc_key {
            CencMp4Index::build_lazy(probe_reader)
        } else {
            CencMp4Index::build_for_media(probe_reader)
        };
        let index = match built {
            Ok(index) => Arc::new(index),
            Err(error)
                if context.is_cancelled()
                    || self.stream_cancel.is_cancelled()
                    || matches!(
                        &error,
                        core_media::MediaError::Io(source)
                            if source.kind() == io::ErrorKind::Interrupted
                    ) =>
            {
                return Err(RpcError::Cancelled);
            }
            Err(error) if !has_cenc_key => {
                let mut diagnostic = lock_unpoison(&self.diagnostics);
                diagnostic.stage = "mp4_index_failed_without_key".to_owned();
                diagnostic.last_error = format!("mp4_index_failed_without_key: {error}");
                return Err(RpcError::InvalidRequest);
            }
            Err(error) => {
                let mut diagnostic = lock_unpoison(&self.diagnostics);
                diagnostic.stage = "cenc_index_failed".to_owned();
                diagnostic.last_error = error.to_string();
                return Err(RpcError::InvalidRequest);
            }
        };
        if index.len() != metadata.length {
            if has_cenc_key {
                let mut diagnostic = lock_unpoison(&self.diagnostics);
                diagnostic.stage = "cenc_index_length_mismatch".to_owned();
                diagnostic.last_error = format!(
                    "index_length={} metadata_length={}",
                    index.len(),
                    metadata.length
                );
                return Err(RpcError::InvalidRequest);
            }
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "mp4_index_length_mismatch".to_owned();
            diagnostic.last_error = format!(
                "index_length={} metadata_length={}",
                index.len(),
                metadata.length
            );
            return Err(RpcError::InvalidRequest);
        }
        if !has_cenc_key && (index.has_encrypted_samples() || index.has_protected_tracks()) {
            let summary = index.diagnostic_summary();
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "protected_media_missing_key".to_owned();
            diagnostic.last_error = "protected_mp4_detected_without_registered_cenc_key".to_owned();
            diagnostic.sample_count = summary.sample_count;
            diagnostic.subsample_count = summary.subsample_count;
            diagnostic.clear_bytes = summary.clear_bytes;
            diagnostic.encrypted_bytes = summary.encrypted_bytes;
            diagnostic.max_sample_size = summary.max_sample_size;
            diagnostic.max_subsamples_per_sample = summary.max_subsamples_per_sample;
            diagnostic.metadata_patch_count = summary.metadata_patch_count;
            diagnostic.first_sample_offset = summary.first_sample_offset;
            diagnostic.first_sample_size = summary.first_sample_size;
            return Err(RpcError::InvalidRequest);
        }
        let summary = index.diagnostic_summary();
        {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "cenc_index_ready".to_owned();
            diagnostic.cenc_index_ready = true;
            diagnostic.sample_count = summary.sample_count;
            diagnostic.subsample_count = summary.subsample_count;
            diagnostic.clear_bytes = summary.clear_bytes;
            diagnostic.encrypted_bytes = summary.encrypted_bytes;
            diagnostic.max_sample_size = summary.max_sample_size;
            diagnostic.max_subsamples_per_sample = summary.max_subsamples_per_sample;
            diagnostic.metadata_patch_count = summary.metadata_patch_count;
            diagnostic.first_sample_offset = summary.first_sample_offset;
            diagnostic.first_sample_size = summary.first_sample_size;
        }
        metadata.cenc_index = Some(index);
        metadata.index_probed = true;
        *lock_unpoison(&self.cached) = Some(metadata.clone());
        Ok(metadata)
    }
}

fn normalize_metadata_content_type(content_type: String, normalize_to_mp4: bool) -> String {
    if normalize_to_mp4 && content_type == "application/octet-stream" {
        "video/mp4".to_owned()
    } else {
        content_type
    }
}

impl MediaSource for HostMediaSource {
    fn metadata(
        &self,
        _media_id: &str,
        context: &OperationContext,
    ) -> Result<MediaMetadata, RpcError> {
        let metadata = self.probe_metadata_with_prefetch(context)?;
        let normalize_to_mp4 = self.cenc_key.is_some() || self.is_mp4_media(&metadata);
        Ok(MediaMetadata {
            length: metadata.length,
            content_type: normalize_metadata_content_type(metadata.content_type, normalize_to_mp4),
        })
    }

    fn cached_metadata(&self, _media_id: &str) -> Option<MediaMetadata> {
        let metadata = lock_unpoison(&self.cached).clone()?;
        let normalize_to_mp4 = self.cenc_key.is_some() || self.is_mp4_media(&metadata);
        Some(MediaMetadata {
            length: metadata.length,
            content_type: normalize_metadata_content_type(metadata.content_type, normalize_to_mp4),
        })
    }

    fn open(&self, _media_id: &str, context: &OperationContext) -> Result<MediaHandle, RpcError> {
        let metadata = self.probe_and_index(context)?;
        {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "stream_open".to_owned();
            diagnostic.source_length = metadata.length;
            diagnostic.content_type = metadata.content_type.clone();
        }
        let mut range_reader = HostRangeReader {
            transport: Arc::clone(&self.transport),
            upstream_url: metadata.resolved_url.clone(),
            timeout_ms: Arc::clone(&self.timeout_ms),
            cancellation: context.cancellation_token().clone(),
            stream_cancel: self.stream_cancel.clone(),
            length: metadata.length,
            position: 0,
            range_cache: Arc::clone(&self.range_cache),
            range_cache_global: Arc::clone(&self.range_cache_global),
            registry_weak: self.registry_weak.clone(),
            diagnostics: Arc::clone(&self.diagnostics),
            cache_writes: false,
        };
        let is_mp4 = self.is_mp4_media(&metadata);
        let (reader, content_type) = match (self.cenc_key.as_ref(), metadata.cenc_index) {
            (Some(key), Some(index)) => {
                let index = if index.is_lazy() {
                    index
                        .index_for_range(&mut range_reader, 0..metadata.length)
                        .map(Arc::new)
                        .map_err(|error| {
                            if context.is_cancelled()
                                || self.stream_cancel.is_cancelled()
                                || matches!(
                                    &error,
                                    core_media::MediaError::Io(source)
                                        if source.kind() == io::ErrorKind::Interrupted
                                )
                            {
                                return RpcError::Cancelled;
                            }
                            let mut diagnostic = lock_unpoison(&self.diagnostics);
                            diagnostic.stage = "cenc_range_index_failed".to_owned();
                            diagnostic.last_error = error.to_string();
                            RpcError::InvalidRequest
                        })?
                } else {
                    index
                };
                let content_type = if metadata.content_type == "application/octet-stream" {
                    "video/mp4".to_owned()
                } else {
                    metadata.content_type.clone()
                };
                (
                    ProxyMediaReader::Cenc(Box::new(CencMp4Reader::from_index(
                        range_reader,
                        index,
                        key,
                    ))),
                    content_type,
                )
            }
            (None, Some(index)) => {
                let index = if index.is_lazy() {
                    index
                        .index_for_range(&mut range_reader, 0..metadata.length)
                        .map(Arc::new)
                        .map_err(|error| {
                            if context.is_cancelled()
                                || self.stream_cancel.is_cancelled()
                                || matches!(
                                    &error,
                                    core_media::MediaError::Io(source)
                                        if source.kind() == io::ErrorKind::Interrupted
                                )
                            {
                                return RpcError::Cancelled;
                            }
                            let mut diagnostic = lock_unpoison(&self.diagnostics);
                            diagnostic.stage = "mp4_range_index_failed".to_owned();
                            diagnostic.last_error = error.to_string();
                            RpcError::InvalidRequest
                        })?
                } else {
                    index
                };
                let content_type = if metadata.content_type == "application/octet-stream" {
                    "video/mp4".to_owned()
                } else {
                    metadata.content_type.clone()
                };
                let reader = CencMp4Reader::from_clear_index(range_reader, index)
                    .map_err(|_| RpcError::InvalidRequest)?;
                (ProxyMediaReader::Cenc(Box::new(reader)), content_type)
            }
            (None, None) if is_mp4 => {
                let mut diagnostic = lock_unpoison(&self.diagnostics);
                diagnostic.stage = "mp4_index_missing".to_owned();
                diagnostic.last_error =
                    "refusing_raw_mp4_stream_without_a_validated_index".to_owned();
                return Err(RpcError::InvalidRequest);
            }
            (None, None) => (
                ProxyMediaReader::Range(range_reader),
                metadata.content_type.clone(),
            ),
            _ => return Err(RpcError::InvalidRequest),
        };
        Ok(MediaHandle {
            reader: Box::new(reader),
            length: metadata.length,
            content_type,
        })
    }

    fn open_stream(
        self: Arc<Self>,
        _media_id: &str,
        range: ByteRange,
        context: &OperationContext,
    ) -> MediaStreamFuture {
        let Some(native) = Arc::clone(&self.transport).into_native_transport() else {
            return Box::pin(async { Ok(None) });
        };
        {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "stream_open_async".to_owned();
            diagnostic.last_error.clear();
            diagnostic.last_range_start = Some(range.start);
            diagnostic.last_range_end = Some(range.end_inclusive);
        }
        let source = Arc::clone(&self);
        let context = context.clone();
        Box::pin(async move {
            let cached_ready = lock_unpoison(&source.cached)
                .clone()
                .filter(|existing| existing.cenc_index.is_some() || existing.index_probed);
            let metadata = match cached_ready {
                Some(metadata) => metadata,
                None => {
                    let source_for_probe = Arc::clone(&source);
                    let context_for_probe = context.clone();
                    match tokio::task::spawn_blocking(move || {
                        source_for_probe.probe_and_index(&context_for_probe)
                    })
                    .await
                    {
                        Ok(Ok(metadata)) => metadata,
                        Ok(Err(error)) => {
                            if !matches!(error, RpcError::Cancelled) {
                                record_media_stream_error_if_empty(
                                    &source.diagnostics,
                                    "stream_probe_failed",
                                    upstream_open_error_code(&error),
                                );
                            }
                            return Err(error);
                        }
                        Err(_) => {
                            record_media_stream_error_if_empty(
                                &source.diagnostics,
                                "stream_probe_failed",
                                "media_index_worker_failed",
                            );
                            return Err(RpcError::Io(io::Error::other(
                                "media index worker failed",
                            )));
                        }
                    }
                }
            };

            if context.is_cancelled() || source.stream_cancel.is_cancelled() || native.is_closed() {
                return Err(RpcError::Cancelled);
            }
            let is_lazy_index = metadata
                .cenc_index
                .as_ref()
                .is_some_and(|index| index.is_lazy());
            let (initial_index_range, initial_window_end, range_end_exclusive) =
                bounded_media_index_window(range, is_lazy_index)?;
            let range_index = match metadata.cenc_index.as_ref() {
                None => None,
                Some(index) if !index.is_lazy() => Some(Arc::clone(index)),
                Some(_) => {
                    let source_for_index = Arc::clone(&source);
                    let metadata_for_index = metadata.clone();
                    let context_for_index = context.clone();
                    match tokio::task::spawn_blocking(move || {
                        source_for_index.index_snapshot_for_range(
                            &metadata_for_index,
                            &context_for_index,
                            initial_index_range,
                        )
                    })
                    .await
                    {
                        Ok(Ok(index)) => index,
                        Ok(Err(error)) => {
                            if !matches!(&error, RpcError::Cancelled) {
                                record_media_stream_error(
                                    &source.diagnostics,
                                    "stream_range_index_failed",
                                    upstream_open_error_code(&error),
                                );
                            }
                            return Err(error);
                        }
                        Err(_) => {
                            record_media_stream_error(
                                &source.diagnostics,
                                "stream_range_index_failed",
                                "media_index_worker_failed",
                            );
                            return Err(RpcError::Io(io::Error::other(
                                "media range index worker failed",
                            )));
                        }
                    }
                }
            };
            if let Some(index) = metadata.cenc_index.as_ref() {
                if index.has_protected_tracks() && source.cenc_key.is_none() {
                    record_media_stream_error(
                        &source.diagnostics,
                        "stream_rejected",
                        "cenc_key_missing",
                    );
                    return Err(RpcError::InvalidRequest);
                }
            } else if source.is_mp4_media(&metadata) {
                record_media_stream_error(
                    &source.diagnostics,
                    "stream_rejected",
                    "cenc_index_unavailable",
                );
                return Err(RpcError::InvalidRequest);
            }

            let content_type = if metadata.cenc_index.is_some()
                && metadata.content_type == "application/octet-stream"
            {
                "video/mp4".to_owned()
            } else {
                metadata.content_type.clone()
            };
            let transform = match range_index {
                Some(index) => {
                    match CencStreamTransform::new(index, source.cenc_key.as_deref(), range.start) {
                        Ok(transform) => Some(transform),
                        Err(_) => {
                            record_media_stream_error(
                                &source.diagnostics,
                                "stream_rejected",
                                "cenc_transform_init_failed",
                            );
                            return Err(RpcError::InvalidRequest);
                        }
                    }
                }
                None => None,
            };
            {
                let mut diagnostic = lock_unpoison(&source.diagnostics);
                diagnostic.stage = "stream_open_async".to_owned();
                diagnostic.source_length = metadata.length;
                diagnostic.content_type = content_type.clone();
                diagnostic.last_range_start = Some(range.start);
                diagnostic.last_range_end = Some(range.end_inclusive);
            }

            let (prefix_chunks, prefix_len, body_cache_enabled) = {
                let mut cache = lock_unpoison(&source.range_cache);
                let (chunks, len) =
                    cache.get_contiguous_prefix_chunks(range.start, range.end_inclusive);
                (chunks, len, cache.body_caching_enabled())
            };
            let tail_start = range
                .start
                .checked_add(prefix_len)
                .ok_or(RpcError::InvalidRequest)?;
            let mut upstream = None;
            if tail_start <= range.end_inclusive {
                let timeout_ms = source
                    .timeout_ms
                    .load(Ordering::Acquire)
                    .clamp(1, MAX_TIMEOUT_MS);
                let response = match open_upstream_range_stream(
                    Arc::clone(&native),
                    UpstreamRangeRequest {
                        initial_url: metadata.resolved_url.clone(),
                        range,
                        tail_start,
                        media_length: metadata.length,
                        header_timeout: Duration::from_millis(timeout_ms),
                        cancellation: context.cancellation_token().clone(),
                        stream_cancel: source.stream_cancel.clone(),
                    },
                )
                .await
                {
                    Ok(response) => response,
                    Err(error) => {
                        if !matches!(error, RpcError::Cancelled) {
                            record_media_stream_error(
                                &source.diagnostics,
                                "stream_open_failed",
                                upstream_open_error_code(&error),
                            );
                        }
                        return Err(error);
                    }
                };
                upstream = Some(Box::pin(ClientBoundMediaStream {
                    inner: Box::pin(response.response.bytes_stream()),
                    _client: response._client,
                }) as UpstreamByteStream);
            }

            let lazy_window = is_lazy_index.then(|| LazyStreamWindow {
                source: Arc::clone(&source),
                metadata: metadata.clone(),
                context: context.clone(),
                window_end: initial_window_end,
                range_end_exclusive,
            });
            let state = NativeMediaStreamState {
                upstream,
                prefix_chunks,
                remaining: range.length(),
                transform,
                lazy_window,
                cancellation: context.cancellation_token().clone(),
                stream_cancel: source.stream_cancel.clone(),
                close_token: native.close_token(),
                diagnostics: Arc::clone(&source.diagnostics),
                streamed_bytes: Arc::clone(&source.streamed_bytes),
                cache_source: Arc::clone(&source),
                body_cache_enabled,
                upstream_offset: tail_start,
                cache_staging_start: tail_start,
                cache_staging: Vec::new(),
                chunk_idle_timeout: Duration::from_millis(STREAM_CHUNK_IDLE_TIMEOUT_MS),
                done: false,
            };
            let stream: MediaByteStream = Box::pin(futures_util::stream::unfold(
                state,
                |mut state| async move {
                    if state.done {
                        return None;
                    }
                    loop {
                        if state.remaining == 0 {
                            if state.upstream.is_none() {
                                state.done = true;
                                return None;
                            }
                            match next_upstream_chunk(&mut state).await {
                                None => {
                                    state.done = true;
                                    return None;
                                }
                                Some(Err(error)) => {
                                    record_media_stream_io_error(&state.diagnostics, &error);
                                    state.done = true;
                                    drop(state.upstream.take());
                                    return Some((Err(error), state));
                                }
                                Some(Ok(bytes)) if bytes.is_empty() => continue,
                                Some(Ok(_)) => {
                                    record_media_stream_error(
                                        &state.diagnostics,
                                        "stream_read_failed",
                                        "upstream_range_exceeded",
                                    );
                                    state.done = true;
                                    drop(state.upstream.take());
                                    return Some((
                                        Err(io::Error::new(
                                            io::ErrorKind::InvalidData,
                                            "upstream media stream exceeded requested range",
                                        )),
                                        state,
                                    ));
                                }
                            }
                        }
                        let from_cache = !state.prefix_chunks.is_empty();
                        let next = if let Some(prefix) = state.prefix_chunks.pop_front() {
                            Some(Ok(prefix))
                        } else {
                            next_upstream_chunk(&mut state).await
                        };
                        let Some(next) = next else {
                            record_media_stream_error(
                                &state.diagnostics,
                                "stream_read_failed",
                                "upstream_range_early_eof",
                            );
                            state.done = true;
                            drop(state.upstream.take());
                            return Some((
                                Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "upstream media stream ended before requested range completed",
                                )),
                                state,
                            ));
                        };
                        let mut bytes = match next {
                            Ok(bytes) => bytes,
                            Err(error) => {
                                record_media_stream_io_error(&state.diagnostics, &error);
                                state.done = true;
                                drop(state.upstream.take());
                                return Some((Err(error), state));
                            }
                        };
                        if bytes.is_empty() {
                            continue;
                        }
                        if bytes.len() as u64 > state.remaining {
                            record_media_stream_error(
                                &state.diagnostics,
                                "stream_read_failed",
                                "upstream_range_exceeded",
                            );
                            state.done = true;
                            drop(state.upstream.take());
                            return Some((
                                Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "upstream media stream exceeded requested range",
                                )),
                                state,
                            ));
                        }
                        state.remaining -= bytes.len() as u64;
                        if !from_cache {
                            state
                                .streamed_bytes
                                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                            if state.body_cache_enabled {
                                let flush_tail = state.remaining == 0;
                                stage_upstream_bytes_for_cache(
                                    &mut state,
                                    bytes.as_ref(),
                                    flush_tail,
                                );
                            }
                            state.upstream_offset =
                                state.upstream_offset.saturating_add(bytes.len() as u64);
                        }
                        bytes = match transform_stream_chunk(&mut state, bytes).await {
                            Ok(transformed) => transformed,
                            Err(error) => {
                                state.done = true;
                                drop(state.upstream.take());
                                return Some((Err(error), state));
                            }
                        };
                        return Some((Ok(bytes), state));
                    }
                },
            ));
            Ok(Some(AsyncMediaHandle {
                stream,
                content_type,
            }))
        })
    }
}

type UpstreamByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>;

struct ClientBoundMediaStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    _client: reqwest::Client,
}

impl Stream for ClientBoundMediaStream {
    type Item = Result<Bytes, reqwest::Error>;

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let this = self.get_mut();
        this.inner.as_mut().poll_next(cx)
    }
}

struct UpstreamRangeResponse {
    response: reqwest::Response,
    _client: reqwest::Client,
}

fn bounded_media_index_window(
    range: ByteRange,
    lazy: bool,
) -> Result<(ByteRange, u64, u64), RpcError> {
    if range.end_inclusive < range.start {
        return Err(RpcError::InvalidRequest);
    }
    let range_end_exclusive = range
        .end_inclusive
        .checked_add(1)
        .ok_or(RpcError::InvalidRequest)?;
    let window_end = if lazy {
        range_end_exclusive.min(range.start.saturating_add(LAZY_INDEX_WINDOW_BYTES))
    } else {
        range_end_exclusive
    };
    if window_end <= range.start {
        return Err(RpcError::InvalidRequest);
    }
    Ok((
        ByteRange {
            start: range.start,
            end_inclusive: window_end - 1,
        },
        window_end,
        range_end_exclusive,
    ))
}

fn next_lazy_media_index_window(
    start: u64,
    range_end_exclusive: u64,
) -> Result<(ByteRange, u64), RpcError> {
    if start >= range_end_exclusive {
        return Err(RpcError::InvalidRequest);
    }
    let window_end = range_end_exclusive.min(start.saturating_add(LAZY_INDEX_WINDOW_BYTES));
    if window_end <= start {
        return Err(RpcError::InvalidRequest);
    }
    Ok((
        ByteRange {
            start,
            end_inclusive: window_end - 1,
        },
        window_end,
    ))
}

struct LazyStreamWindow {
    source: Arc<HostMediaSource>,
    metadata: CachedMediaMetadata,
    context: OperationContext,
    window_end: u64,
    range_end_exclusive: u64,
}

struct NativeMediaStreamState {
    upstream: Option<UpstreamByteStream>,
    prefix_chunks: VecDeque<Bytes>,
    remaining: u64,
    transform: Option<CencStreamTransform>,
    lazy_window: Option<LazyStreamWindow>,
    cancellation: CancellationToken,
    stream_cancel: CancellationToken,
    close_token: CancellationToken,
    diagnostics: Arc<Mutex<ProxyDiagnosticState>>,
    streamed_bytes: Arc<AtomicU64>,
    cache_source: Arc<HostMediaSource>,
    body_cache_enabled: bool,
    upstream_offset: u64,
    cache_staging_start: u64,
    cache_staging: Vec<u8>,
    chunk_idle_timeout: Duration,
    done: bool,
}

fn stage_upstream_bytes_for_cache(
    state: &mut NativeMediaStreamState,
    chunk: &[u8],
    flush_tail: bool,
) {
    if state.cache_staging.is_empty() {
        state.cache_staging_start = state.upstream_offset;
    }
    state.cache_staging.extend_from_slice(chunk);
    let mut inserted = false;
    while state.cache_staging.len() >= RANGE_CHUNK_BYTES {
        let rest = state.cache_staging.split_off(RANGE_CHUNK_BYTES);
        let block = std::mem::replace(&mut state.cache_staging, rest);
        let start = state.cache_staging_start;
        let end = start.saturating_add(RANGE_CHUNK_BYTES as u64 - 1);
        lock_unpoison(&state.cache_source.range_cache).insert(start, end, block);
        state.cache_staging_start = end.saturating_add(1);
        inserted = true;
    }
    if flush_tail && !state.cache_staging.is_empty() {
        let tail = std::mem::take(&mut state.cache_staging);
        let start = state.cache_staging_start;
        let end = start.saturating_add(tail.len() as u64 - 1);
        lock_unpoison(&state.cache_source.range_cache).insert(start, end, tail);
        inserted = true;
    }
    if inserted {
        trim_global_range_cache(
            &state.cache_source.registry_weak,
            &state.cache_source.range_cache_global,
            Some(state.cache_source.as_ref()),
        );
    }
}

async fn transform_stream_chunk(
    state: &mut NativeMediaStreamState,
    mut bytes: Bytes,
) -> io::Result<Bytes> {
    if bytes.is_empty() {
        return Ok(bytes);
    }
    if state.lazy_window.is_some() && state.transform.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "lazy CENC window has no transform",
        ));
    }
    let Some(transform) = state.transform.as_mut() else {
        return Ok(bytes);
    };
    let chunk_len = bytes.len();
    let fast_path = state.lazy_window.as_ref().is_none_or(|lazy| {
        transform.position().saturating_add(chunk_len as u64) <= lazy.window_end
    });
    if fast_path {
        if transform.next_chunk_needs_transform(chunk_len) {
            let mut writable = match bytes.try_into_mut() {
                Ok(value) => value,
                Err(shared) => BytesMut::from(shared.as_ref()),
            };
            if let Err(error) = transform.transform_chunk(&mut writable) {
                record_media_stream_error(
                    &state.diagnostics,
                    "stream_transform_failed",
                    "cenc_transform_chunk_failed",
                );
                return Err(error);
            }
            bytes = writable.freeze();
        } else if let Err(error) = transform.advance_clear(chunk_len) {
            record_media_stream_error(
                &state.diagnostics,
                "stream_transform_failed",
                "cenc_transform_chunk_failed",
            );
            return Err(error);
        }
        return Ok(bytes);
    }

    let mut writable = match bytes.try_into_mut() {
        Ok(value) => value,
        Err(shared) => BytesMut::from(shared.as_ref()),
    };
    let mut offset = 0usize;
    while offset < writable.len() {
        let current_pos = state
            .transform
            .as_ref()
            .map_or(0, CencStreamTransform::position);
        let needs_reindex = state
            .lazy_window
            .as_ref()
            .is_some_and(|lazy| current_pos >= lazy.window_end);
        if needs_reindex {
            if state.cancellation.is_cancelled()
                || state.stream_cancel.is_cancelled()
                || state.close_token.is_cancelled()
            {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "lazy media indexing cancelled",
                ));
            }
            let (source, metadata, context, next_range, next_end) = {
                let lazy = state
                    .lazy_window
                    .as_ref()
                    .ok_or_else(|| io::Error::other("lazy window missing"))?;
                let (next_range, next_end) = next_lazy_media_index_window(
                    current_pos,
                    lazy.range_end_exclusive,
                )
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "lazy window made no progress")
                })?;
                (
                    Arc::clone(&lazy.source),
                    lazy.metadata.clone(),
                    lazy.context.clone(),
                    next_range,
                    next_end,
                )
            };
            let next_index = tokio::task::spawn_blocking(move || {
                source.index_snapshot_for_range(&metadata, &context, next_range)
            })
            .await
            .map_err(|_| io::Error::other("lazy media index worker failed"))?
            .map_err(|error| match error {
                RpcError::Cancelled => {
                    io::Error::new(io::ErrorKind::Interrupted, "lazy media indexing cancelled")
                }
                _ => {
                    record_media_stream_error(
                        &state.diagnostics,
                        "stream_range_index_failed",
                        "lazy_window_index_failed",
                    );
                    io::Error::other("lazy media window indexing failed")
                }
            })?
            .ok_or_else(|| io::Error::other("lazy media index disappeared"))?;
            let key = state
                .lazy_window
                .as_ref()
                .and_then(|lazy| lazy.source.cenc_key.as_deref());
            let next_transform = match CencStreamTransform::new(next_index, key, current_pos) {
                Ok(transform) => transform,
                Err(error) => {
                    record_media_stream_error(
                        &state.diagnostics,
                        "stream_transform_failed",
                        "cenc_transform_init_failed",
                    );
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        error.to_string(),
                    ));
                }
            };
            state.transform = Some(next_transform);
            if let Some(lazy) = state.lazy_window.as_mut() {
                lazy.window_end = next_end;
            }
        }
        let window_end = state.lazy_window.as_ref().map_or(
            current_pos.saturating_add((writable.len() - offset) as u64),
            |lazy| lazy.window_end,
        );
        let step = (writable.len() - offset)
            .min(usize::try_from(window_end.saturating_sub(current_pos)).unwrap_or(usize::MAX));
        if step == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "lazy window produced zero-length step",
            ));
        }
        let transform = state.transform.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "lazy window transform missing")
        })?;
        if let Err(error) = transform.transform_chunk(&mut writable[offset..offset + step]) {
            record_media_stream_error(
                &state.diagnostics,
                "stream_transform_failed",
                "cenc_transform_chunk_failed",
            );
            return Err(error);
        }
        offset += step;
    }
    Ok(writable.freeze())
}

async fn next_upstream_chunk(state: &mut NativeMediaStreamState) -> Option<io::Result<Bytes>> {
    let cancellation = state.cancellation.clone();
    let stream_cancel = state.stream_cancel.clone();
    let close_token = state.close_token.clone();
    // Give cancellation deterministic priority over already-buffered Reqwest chunks.
    // select! may otherwise choose a ready body chunk when both branches are ready.
    if cancellation.is_cancelled() {
        return Some(Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "media request cancelled",
        )));
    }
    if stream_cancel.is_cancelled() {
        return Some(Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "media stream unregistered",
        )));
    }
    if close_token.is_cancelled() {
        return Some(Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "native transport closed",
        )));
    }
    let timeout = state.chunk_idle_timeout;
    let upstream = state.upstream.as_mut()?;
    let mut upstream_stream = upstream.as_mut();
    let next_chunk = upstream_stream.next();
    tokio::select! {
        _ = cancellation.cancelled() => Some(Err(io::Error::new(io::ErrorKind::Interrupted, "media request cancelled"))),
        _ = stream_cancel.cancelled() => Some(Err(io::Error::new(io::ErrorKind::Interrupted, "media stream unregistered"))),
        _ = close_token.cancelled() => Some(Err(io::Error::new(io::ErrorKind::Interrupted, "native transport closed"))),
        result = tokio::time::timeout(timeout, next_chunk) => match result {
            Err(_) => Some(Err(io::Error::new(io::ErrorKind::TimedOut, "upstream media chunk idle timeout"))),
            Ok(None) => None,
            Ok(Some(Ok(bytes))) => Some(Ok(bytes)),
            Ok(Some(Err(_))) => Some(Err(io::Error::other("upstream media stream failed"))),
        }
    }
}

struct UpstreamRangeRequest {
    initial_url: String,
    range: ByteRange,
    tail_start: u64,
    media_length: u64,
    header_timeout: Duration,
    cancellation: CancellationToken,
    stream_cancel: CancellationToken,
}

async fn open_upstream_range_stream(
    native: Arc<core_runtime::native_http::NativeHttpTransport>,
    request: UpstreamRangeRequest,
) -> Result<UpstreamRangeResponse, RpcError> {
    let UpstreamRangeRequest {
        initial_url,
        range,
        tail_start,
        media_length,
        header_timeout,
        cancellation,
        stream_cancel,
    } = request;
    // Reuse the byte-exact HTTP/1.1 media client. Completed ranges may reuse
    // idle connections; dropping an abandoned body closes its own connection.
    let client = native.media_client().map_err(|_| RpcError::Cancelled)?;
    let close_token = native.close_token();
    let expected_length = range
        .end_inclusive
        .saturating_sub(tail_start)
        .saturating_add(1);
    let mut current_url = initial_url;
    for hop in 0..=5 {
        if cancellation.is_cancelled() || stream_cancel.is_cancelled() || close_token.is_cancelled()
        {
            return Err(RpcError::Cancelled);
        }
        let builder = client
            .get(&current_url)
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .header(
                reqwest::header::RANGE,
                format!("bytes={tail_start}-{}", range.end_inclusive),
            );
        let response = tokio::select! {
            _ = cancellation.cancelled() => return Err(RpcError::Cancelled),
            _ = stream_cancel.cancelled() => return Err(RpcError::Cancelled),
            _ = close_token.cancelled() => return Err(RpcError::Cancelled),
            result = tokio::time::timeout(header_timeout, builder.send()) => match result {
                Err(_) => return Err(RpcError::Io(io::Error::new(io::ErrorKind::TimedOut, "upstream media response headers timed out"))),
                Ok(Err(_)) => return Err(RpcError::Io(io::Error::other("upstream media connection failed"))),
                Ok(Ok(response)) => response,
            },
        };
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            if hop == 5 {
                return Err(RpcError::InvalidRequest);
            }
            let location = single_reqwest_header(response.headers(), "location")?
                .ok_or(RpcError::InvalidRequest)?
                .to_str()
                .map_err(|_| RpcError::InvalidRequest)?;
            current_url =
                resolve_https_redirect(&current_url, location).ok_or(RpcError::InvalidRequest)?;
            continue;
        }
        let content_encoding = single_reqwest_header(response.headers(), "content-encoding")?
            .map(|value| {
                value
                    .to_str()
                    .map(str::trim)
                    .map_err(|_| RpcError::InvalidRequest)
            })
            .transpose()?;
        if content_encoding.is_some_and(|value| !value.eq_ignore_ascii_case("identity")) {
            return Err(RpcError::InvalidRequest);
        }
        match response.status().as_u16() {
            206 => {
                let raw = single_reqwest_header(response.headers(), "content-range")?
                    .map(|value| value.to_str().map_err(|_| RpcError::InvalidRequest))
                    .transpose()?;
                let actual = parse_content_range(raw)?;
                if actual != (tail_start, range.end_inclusive, media_length) {
                    return Err(RpcError::InvalidRequest);
                }
            }
            200 if tail_start == 0
                && range.start == 0
                && range.end_inclusive.saturating_add(1) == media_length => {}
            _ => return Err(RpcError::InvalidRequest),
        }
        if let Some(value) = single_reqwest_header(response.headers(), "content-length")? {
            let declared = value
                .to_str()
                .ok()
                .and_then(|value| value.trim().parse::<u64>().ok())
                .ok_or(RpcError::InvalidRequest)?;
            if declared != expected_length {
                return Err(RpcError::InvalidRequest);
            }
        }
        return Ok(UpstreamRangeResponse {
            response,
            _client: client,
        });
    }
    Err(RpcError::InvalidRequest)
}

enum ProxyMediaReader<R> {
    Range(R),
    Cenc(Box<CencMp4Reader<R>>),
}

impl<R: Read + Seek> Read for ProxyMediaReader<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Range(reader) => reader.read(output),
            Self::Cenc(reader) => reader.read(output),
        }
    }
}

impl<R: Read + Seek> Seek for ProxyMediaReader<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Range(reader) => reader.seek(from),
            Self::Cenc(reader) => reader.seek(from),
        }
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[allow(clippy::too_many_arguments)]
fn exchange_following_https_redirects(
    transport: &super::ClientTransport,
    initial_url: &str,
    method: &str,
    range: Option<(u64, u64)>,
    cancellation: &CancellationToken,
    stream_cancel: &CancellationToken,
    timeout_ms_atomic: &AtomicU64,
    max_body: usize,
) -> Result<(HttpResponse, String), RpcError> {
    let mut current_url = initial_url.to_owned();
    for hop in 0..=5 {
        if cancellation.is_cancelled() || stream_cancel.is_cancelled() {
            return Err(RpcError::Cancelled);
        }
        let mut headers = vec![("Accept-Encoding".to_owned(), "identity".to_owned())];
        if let Some((start, end)) = range {
            headers.push(("Range".to_owned(), format!("bytes={start}-{end}")));
        }
        let request = HttpRequest {
            method: method.to_owned(),
            url: current_url.clone(),
            headers,
            body: None,
            signed: false,
        };
        let timeout_ms = timeout_ms_atomic
            .load(Ordering::Acquire)
            .clamp(1, MAX_TIMEOUT_MS);
        let limits = TransportLimits {
            request_timeout_ms: timeout_ms,
            max_response_body_bytes: max_body.max(MAX_HEAD_BODY_BYTES),
            max_request_body_bytes: 1024,
            max_concurrent_requests: 1,
            max_redirects: 0,
        };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let response = if let Ok(runtime) = core_runtime::native_http::shared_runtime() {
            let combined = CancellationToken::default();
            let stop_watcher = CancellationToken::default();
            let _stop_guard = CancelOnDrop(stop_watcher.clone());
            let combined_for_watcher = combined.clone();
            let request_cancel = cancellation.clone();
            let stream_cancel_watch = stream_cancel.clone();
            let stop_watch = stop_watcher.clone();
            runtime.spawn(async move {
                tokio::select! {
                    _ = request_cancel.cancelled() => combined_for_watcher.cancel(),
                    _ = stream_cancel_watch.cancelled() => combined_for_watcher.cancel(),
                    _ = stop_watch.cancelled() => {}
                }
            });
            transport.round_trip_media(&request, &combined, deadline, limits)
        } else {
            transport.round_trip_media(&request, cancellation, deadline, limits)
        }
        .map_err(|error| {
            if cancellation.is_cancelled()
                || stream_cancel.is_cancelled()
                || error.code().as_str() == core_model::ErrorCode::Canceled
            {
                RpcError::Cancelled
            } else if error.code().as_str() == core_model::ErrorCode::Timeout {
                RpcError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "upstream media exchange timed out",
                ))
            } else {
                RpcError::Io(io::Error::other("upstream media exchange failed"))
            }
        })?;
        if cancellation.is_cancelled() || stream_cancel.is_cancelled() {
            return Err(RpcError::Cancelled);
        }
        if response.final_url != request.url {
            return Err(RpcError::InvalidRequest);
        }
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if hop == 5 {
                return Err(RpcError::InvalidRequest);
            }
            let location =
                single_header(&response.headers, "location")?.ok_or(RpcError::InvalidRequest)?;
            current_url =
                resolve_https_redirect(&current_url, location).ok_or(RpcError::InvalidRequest)?;
            continue;
        }
        if single_header(&response.headers, "content-encoding")?
            .is_some_and(|value| !value.trim().eq_ignore_ascii_case("identity"))
        {
            return Err(RpcError::InvalidRequest);
        }
        if response.body.len() > max_body {
            return Err(RpcError::InvalidRequest);
        }
        return Ok((response, current_url));
    }
    Err(RpcError::InvalidRequest)
}

fn strip_https_prefix(url: &str) -> Option<&str> {
    let scheme = url.get(..8)?;
    scheme
        .eq_ignore_ascii_case("https://")
        .then_some(())
        .and_then(|_| url.get(8..))
}

fn resolve_https_redirect(current_url: &str, location: &str) -> Option<String> {
    if location.is_empty()
        || location.len() > MAX_URL_BYTES
        || location
            .bytes()
            .any(|byte| byte <= 0x20 || byte == 0x7f || byte == b'\\' || byte == b'#')
    {
        return None;
    }

    let resolved = if let Some(rest) = strip_https_prefix(location) {
        format!("https://{rest}")
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        // A colon in the first relative-path segment denotes a URI scheme, not a
        // relative filename. Never reinterpret http:, ftp:, javascript:, etc.
        let first_segment = location.split(['/', '?']).next().unwrap_or("");
        if first_segment.contains(':') {
            return None;
        }
        let rest = strip_https_prefix(current_url)?;
        let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let suffix = &rest[authority_end..];
        if location.starts_with('/') {
            format!("https://{authority}{location}")
        } else if location.starts_with('?') {
            let path = suffix.split('?').next().unwrap_or("");
            format!("https://{authority}{path}{location}")
        } else {
            let path = suffix.split('?').next().unwrap_or("");
            let directory = path
                .rsplit_once('/')
                .map(|(base, _)| format!("{base}/"))
                .unwrap_or_else(|| "/".to_owned());
            format!("https://{authority}{directory}{location}")
        }
    };
    let normalized = normalize_https_url_path(&resolved)?;
    valid_upstream_https_url(&normalized).then_some(normalized)
}

fn normalize_https_url_path(url: &str) -> Option<String> {
    let rest = strip_https_prefix(url)?;
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let suffix = &rest[authority_end..];
    if suffix.is_empty() || suffix.starts_with('?') {
        return Some(url.to_owned());
    }
    let (path, query) = suffix
        .split_once('?')
        .map_or((suffix, ""), |(path, query)| (path, query));
    if !path.starts_with('/') {
        return None;
    }

    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            value => segments.push(value),
        }
    }
    let mut normalized_path = format!("/{}", segments.join("/"));
    if trailing_slash && !normalized_path.ends_with('/') {
        normalized_path.push('/');
    }
    if !query.is_empty() {
        Some(format!("https://{authority}{normalized_path}?{query}"))
    } else {
        Some(format!("https://{authority}{normalized_path}"))
    }
}

struct HostRangeReader {
    transport: Arc<super::ClientTransport>,
    upstream_url: String,
    timeout_ms: Arc<AtomicU64>,
    cancellation: CancellationToken,
    length: u64,
    position: u64,
    range_cache: Arc<Mutex<RangeCache>>,
    range_cache_global: Arc<GlobalRangeCacheBudget>,
    registry_weak: Weak<Mutex<StreamRegistry>>,
    diagnostics: Arc<Mutex<ProxyDiagnosticState>>,
    stream_cancel: CancellationToken,
    cache_writes: bool,
}

impl HostRangeReader {
    fn fetch(&self, start: u64, end: u64) -> io::Result<Vec<u8>> {
        if start > end || end >= self.length || end - start + 1 > RANGE_CHUNK_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "media range is invalid",
            ));
        }
        if self.cancellation.is_cancelled() || self.stream_cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "media request cancelled",
            ));
        }

        let (mut output, covered) = lock_unpoison(&self.range_cache).get_overlapping(start, end);
        if covered.iter().all(|value| *value) {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "range_cache_hit".to_owned();
            diagnostic.last_range_start = Some(start);
            diagnostic.last_range_end = Some(end);
            return Ok(output);
        }

        let mut offset = 0usize;
        while offset < covered.len() {
            if covered[offset] {
                offset += 1;
                continue;
            }
            let gap_start_offset = offset;
            while offset < covered.len() && !covered[offset] {
                offset += 1;
            }
            let gap_end_offset = offset - 1;
            let gap_start = start + gap_start_offset as u64;
            let gap_end = start + gap_end_offset as u64;
            let gap_len = gap_end_offset - gap_start_offset + 1;
            // Coalesce tiny trailing box-header reads into a bounded fetch. Nearby
            // fMP4 metadata can then reuse the range cache rather than issue more tiny GETs.
            let fetch_end = if self.cache_writes
                && gap_end_offset + 1 == covered.len()
                && (gap_len as u64) < MIN_METADATA_FETCH_BYTES
            {
                gap_start
                    .saturating_add(MIN_METADATA_FETCH_BYTES - 1)
                    .min(self.length.saturating_sub(1))
                    .min(gap_start.saturating_add(RANGE_CHUNK_BYTES as u64 - 1))
            } else {
                gap_end
            };
            let fetched = self.fetch_uncached(gap_start, fetch_end)?;
            let destination = &mut output[gap_start_offset..=gap_end_offset];
            let slice = fetched.get(..gap_len).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "upstream media range was truncated",
                )
            })?;
            destination.copy_from_slice(slice);
            if self.cache_writes {
                lock_unpoison(&self.range_cache).insert(gap_start, fetch_end, fetched);
                trim_global_range_cache(&self.registry_weak, &self.range_cache_global, None);
            }
        }
        Ok(output)
    }

    fn fetch_uncached(&self, start: u64, end: u64) -> io::Result<Vec<u8>> {
        if self.cancellation.is_cancelled() || self.stream_cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "media request cancelled",
            ));
        }
        if start > end || end >= self.length || end - start + 1 > RANGE_CHUNK_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "media range is invalid",
            ));
        }
        let expected = usize::try_from(end - start + 1)
            .map_err(|_| io::Error::other("media range length is invalid"))?;
        {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "fetch_range".to_owned();
            diagnostic.last_range_start = Some(start);
            diagnostic.last_range_end = Some(end);
        }
        let (response, _resolved_url) = exchange_following_https_redirects(
            &self.transport,
            &self.upstream_url,
            "GET",
            Some((start, end)),
            &self.cancellation,
            &self.stream_cancel,
            &self.timeout_ms,
            expected,
        )
        .map_err(|error| {
            if matches!(&error, RpcError::Cancelled)
                || self.cancellation.is_cancelled()
                || self.stream_cancel.is_cancelled()
            {
                return io::Error::new(io::ErrorKind::Interrupted, "media request cancelled");
            }
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "upstream_range_failed".to_owned();
            diagnostic.last_error = format!("upstream_range_failed: {error}");
            io::Error::other("upstream media range failed")
        })?;
        if self.cancellation.is_cancelled() || self.stream_cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "media request cancelled",
            ));
        }
        if response.body.len() != expected {
            lock_unpoison(&self.diagnostics).last_error =
                "upstream media range length mismatch".to_owned();
            return Err(io::Error::other("upstream media range length mismatch"));
        }
        match response.status {
            206 => {
                let actual = parse_content_range(
                    single_header(&response.headers, "content-range")
                        .map_err(|_| io::Error::other("invalid upstream Content-Range"))?,
                )
                .map_err(|_| io::Error::other("invalid upstream Content-Range"))?;
                if actual != (start, end, self.length) {
                    lock_unpoison(&self.diagnostics).last_error =
                        "upstream Content-Range mismatch".to_owned();
                    return Err(io::Error::other("upstream Content-Range mismatch"));
                }
            }
            200 if start == 0
                && end + 1 == self.length
                && response.body.len() as u64 == self.length => {}
            _ => {
                lock_unpoison(&self.diagnostics).last_error =
                    "upstream did not honor byte range".to_owned();
                return Err(io::Error::other("upstream did not honor byte range"));
            }
        }
        if let Some(declared) = single_header(&response.headers, "content-length")
            .map_err(|_| io::Error::other("invalid upstream Content-Length"))?
        {
            if declared.trim().parse::<usize>().ok() != Some(expected) {
                lock_unpoison(&self.diagnostics).last_error =
                    "upstream Content-Length mismatch".to_owned();
                return Err(io::Error::other("upstream Content-Length mismatch"));
            }
        }
        {
            let mut diagnostic = lock_unpoison(&self.diagnostics);
            diagnostic.stage = "range_received".to_owned();
            diagnostic.streamed_bytes = diagnostic
                .streamed_bytes
                .saturating_add(response.body.len() as u64);
        }
        Ok(response.body)
    }
}

impl Read for HostRangeReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() || self.position >= self.length {
            return Ok(0);
        }
        let available = usize::try_from(self.length - self.position).unwrap_or(usize::MAX);
        let count = output.len().min(RANGE_CHUNK_BYTES).min(available);
        let end = self
            .position
            .checked_add(count as u64)
            .and_then(|next| next.checked_sub(1))
            .ok_or_else(|| io::Error::other("media range overflow"))?;
        let bytes = self.fetch(self.position, end)?;
        output[..bytes.len()].copy_from_slice(&bytes);
        self.position = self
            .position
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("media position overflow"))?;
        Ok(bytes.len())
    }
}

impl Seek for HostRangeReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(value) => i128::from(value),
            SeekFrom::Current(delta) => i128::from(self.position) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.length) + i128::from(delta),
        };
        if target < 0 || target > i128::from(self.length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "media seek out of bounds",
            ));
        }
        self.position = u64::try_from(target)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "media seek out of bounds"))?;
        Ok(self.position)
    }
}

fn single_reqwest_header<'a>(
    headers: &'a reqwest::header::HeaderMap,
    name: &str,
) -> Result<Option<&'a reqwest::header::HeaderValue>, RpcError> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(RpcError::InvalidRequest);
    }
    Ok(first)
}

fn single_header<'a>(
    headers: &'a [(String, String)],
    name: &str,
) -> Result<Option<&'a str>, RpcError> {
    let mut found = None;
    for (header_name, value) in headers {
        if header_name.eq_ignore_ascii_case(name) {
            if found.is_some() {
                return Err(RpcError::InvalidRequest);
            }
            found = Some(value.as_str());
        }
    }
    Ok(found)
}

fn media_content_type(headers: &[(String, String)]) -> Result<String, RpcError> {
    Ok(single_header(headers, "content-type")?
        .filter(|value| {
            !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        })
        .unwrap_or("application/octet-stream")
        .to_owned())
}

fn parse_content_range(value: Option<&str>) -> Result<(u64, u64, u64), RpcError> {
    let value = value.ok_or(RpcError::InvalidRequest)?.trim();
    let bounds = value
        .strip_prefix("bytes ")
        .ok_or(RpcError::InvalidRequest)?;
    let (range, total) = bounds.split_once('/').ok_or(RpcError::InvalidRequest)?;
    let (start, end) = range.split_once('-').ok_or(RpcError::InvalidRequest)?;
    let start = start.parse::<u64>().map_err(|_| RpcError::InvalidRequest)?;
    let end = end.parse::<u64>().map_err(|_| RpcError::InvalidRequest)?;
    let total = total.parse::<u64>().map_err(|_| RpcError::InvalidRequest)?;
    if start > end || end >= total {
        return Err(RpcError::InvalidRequest);
    }
    Ok((start, end, total))
}

fn is_ssrf_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(address) => {
            let [first, second, third, _] = address.octets();
            address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_broadcast()
                || address.is_multicast()
                || address.is_unspecified()
                || first == 0
                || first >= 224
                || (first == 100 && (64..=127).contains(&second))
                || (first == 192 && second == 0 && (third == 0 || third == 2))
                || (first == 198 && (second == 18 || second == 19))
                || (first == 198 && second == 51 && third == 100)
                || (first == 203 && second == 0 && third == 113)
        }
        IpAddr::V6(address) => {
            let segments = address.segments();
            if segments[..5].iter().all(|segment| *segment == 0) && segments[5] == 0xffff {
                let octets = address.octets();
                return is_ssrf_blocked_ip(IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                )));
            }
            (segments[0] & 0xe000) != 0x2000
                || address.is_loopback()
                || address.is_unspecified()
                || address.is_multicast()
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
                || (segments[0] == 0x2001 && segments[1] == 0x0000)
                || segments[0] == 0x2002
        }
    }
}

fn valid_upstream_https_url(url: &str) -> bool {
    if url.len() < 9
        || url.len() > MAX_URL_BYTES
        || url
            .bytes()
            .any(|byte| byte <= 0x20 || byte == 0x7f || byte == b'\\' || byte == b'#')
    {
        return false;
    }
    let Some(remainder) = strip_https_prefix(url) else {
        return false;
    };
    let authority_end = remainder.find(['/', '?']).unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port) = if let Some(close) = authority.find(']') {
        if !authority.starts_with('[') || authority[1..close].parse::<Ipv6Addr>().is_err() {
            return false;
        }
        let host = &authority[1..close];
        let suffix = &authority[close + 1..];
        if suffix.is_empty() {
            (host, None)
        } else if let Some(port) = suffix.strip_prefix(':') {
            (host, Some(port))
        } else {
            return false;
        }
    } else if authority.contains('[') || authority.contains(']') {
        return false;
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        (host, Some(port))
    } else {
        (authority, None)
    };
    if host.is_empty()
        || port.is_some_and(|port| {
            port.parse::<u16>()
                .ok()
                .filter(|value| *value != 0)
                .is_none()
        })
    {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !is_ssrf_blocked_ip(ip);
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    let labels = host.split('.').collect::<Vec<_>>();
    if labels.len() < 2 {
        return false;
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    let hex_tld = tld.len() > 2
        && tld
            .get(..2)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("0x"))
        && tld[2..].bytes().all(|byte| byte.is_ascii_hexdigit());
    if tld.eq_ignore_ascii_case("localhost")
        || tld.eq_ignore_ascii_case("local")
        || tld.bytes().all(|byte| byte.is_ascii_digit())
        || hex_tld
    {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.as_bytes()[0].is_ascii_alphanumeric()
            && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{
        CachedMediaMetadata, MediaProxyError, MediaProxyManager, MultiStreamMediaSource,
        RANGE_CHUNK_BYTES, RangeCache, is_mp4_media, lock_unpoison, looks_like_iso_bmff_prefix,
        normalize_metadata_content_type, parse_content_range, single_reqwest_header,
        trim_global_range_cache, valid_upstream_https_url,
    };
    use reqwest::header::{HeaderMap, HeaderValue};
    use zeroize::Zeroizing;

    #[test]
    fn upstream_url_policy_rejects_credentials_fragments_and_non_https() {
        assert!(valid_upstream_https_url(
            "https://media.example.invalid/path.mp4?token=synthetic"
        ));
        assert!(valid_upstream_https_url(
            "HTTPS://media.example.invalid:443/media"
        ));
        assert!(valid_upstream_https_url(
            "https://[2606:4700:4700::1111]:443/media"
        ));
        assert!(!valid_upstream_https_url("https://[2001:db8::1]:443/media"));
        for blocked in [
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://169.254.169.254/",
            "https://10.0.0.1/",
            "https://localhost/",
            "https://media.local/",
            "https://0177.0.0.1/",
            "https://2130706433/",
            "https://0x7f000001/",
        ] {
            assert!(!valid_upstream_https_url(blocked), "{blocked}");
        }
        for invalid in [
            "http://media.example.invalid/path.mp4",
            "***media.example.invalid/video",
            "https://user:pass@media.example.invalid/video",
            "https://media.example.invalid/video#fragment",
            "https://bad host/video",
            "https://media.example.invalid:0/video",
        ] {
            assert!(!valid_upstream_https_url(invalid), "{invalid}");
        }
    }

    #[test]
    fn iso_bmff_magic_detects_mp4_without_extension_or_mime() {
        let mut bytes = vec![0, 0, 0, 24, b'f', b't', b'y', b'p'];
        bytes.extend_from_slice(b"isom0000");
        assert!(looks_like_iso_bmff_prefix(&bytes));
        assert!(!looks_like_iso_bmff_prefix(&[
            0, 0, 0, 4, b'f', b't', b'y', b'p'
        ]));

        let mut cache = RangeCache::default();
        cache.insert(0, bytes.len() as u64 - 1, bytes.clone());
        let cache_order = cache.order.clone();
        assert!(cache.starts_with_iso_bmff_magic());
        assert_eq!(cache.hits, 0);
        assert_eq!(cache.partial_hits, 0);
        assert_eq!(cache.misses, 0);
        assert_eq!(cache.covered_bytes, 0);
        assert_eq!(cache.order, cache_order);

        // The fallback metadata probe can cache byte 0 separately from the
        // subsequent prefix range; magic sniffing must join contiguous intervals.
        let mut split_cache = RangeCache::default();
        split_cache.insert(0, 0, bytes[..1].to_vec());
        split_cache.insert(1, bytes.len() as u64 - 1, bytes[1..].to_vec());
        let split_order = split_cache.order.clone();
        assert!(split_cache.has_prefix_bytes(16));
        assert!(split_cache.starts_with_iso_bmff_magic());
        assert_eq!(split_cache.hits, 0);
        assert_eq!(split_cache.partial_hits, 0);
        assert_eq!(split_cache.misses, 0);
        assert_eq!(split_cache.covered_bytes, 0);
        assert_eq!(split_cache.order, split_order);
    }

    #[test]
    fn lru_touch_keeps_live_stream_during_sixteen_prefetch_registrations()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use std::sync::atomic::AtomicU64;

        let manager = MediaProxyManager::default();
        let timeout_ms = Arc::new(AtomicU64::new(15_000));
        let transport = Arc::new(crate::host::CallbackRoundTripper::new_native(
            Arc::clone(&timeout_ms),
            core_runtime::native_http::NativeHttpConfig::default(),
        )?);
        let first = manager
            .register_stream(
                "https://media.example.invalid/current.mp4",
                Arc::clone(&transport),
                Arc::clone(&timeout_ms),
            )
            .map_err(|_| std::io::Error::other("live stream registration failed"))?;
        let source = MultiStreamMediaSource {
            registry: Arc::clone(&manager.registry),
        };
        for index in 0..16 {
            let url = format!("https://media.example.invalid/prefetch-{index}.mp4");
            manager
                .register_stream(&url, Arc::clone(&transport), Arc::clone(&timeout_ms))
                .map_err(|_| std::io::Error::other("prefetch stream registration failed"))?;
            assert!(source.lookup_and_touch(&first.stream_id).is_some());
        }
        let registry = lock_unpoison(&manager.registry);
        assert!(registry.streams.contains_key(&first.stream_id));
        assert_eq!(
            registry.lru_order.back().map(String::as_str),
            Some(first.stream_id.as_str())
        );
        drop(registry);
        manager.close();
        Ok(())
    }

    #[test]
    fn stream_limit_enforces_bounds_and_evicts_excess_lru_streams()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use std::sync::atomic::AtomicU64;
        let manager = MediaProxyManager::default();
        assert!(manager.set_max_active_streams(3).is_err());
        assert!(manager.set_max_active_streams(65).is_err());
        manager
            .set_max_active_streams(32)
            .map_err(std::io::Error::other)?;
        let timeout_ms = Arc::new(AtomicU64::new(15_000));
        let transport = Arc::new(crate::host::CallbackRoundTripper::new_native(
            Arc::clone(&timeout_ms),
            core_runtime::native_http::NativeHttpConfig::default(),
        )?);
        let mut ids = Vec::new();
        for index in 0..32 {
            let url = format!("https://media.example.invalid/stream-limit-{index}.mp4");
            ids.push(
                manager
                    .register_stream(&url, Arc::clone(&transport), Arc::clone(&timeout_ms))
                    .map_err(|_| std::io::Error::other("stream registration failed"))?
                    .stream_id,
            );
        }
        assert_eq!(manager.active_stream_count(), 32);
        let tokens = {
            let registry = lock_unpoison(&manager.registry);
            ids.iter()
                .map(|id| registry.streams.get(id).map(|e| e.cancel.clone()))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| std::io::Error::other("stream missing"))?
        };
        assert_eq!(
            manager
                .set_max_active_streams(8)
                .map_err(std::io::Error::other)?,
            8
        );
        assert_eq!(manager.active_stream_count(), 8);
        assert!(tokens[..24].iter().all(|t| t.is_cancelled()));
        assert!(tokens[24..].iter().all(|t| !t.is_cancelled()));
        manager.close();
        Ok(())
    }

    #[test]
    fn global_range_cache_cap_evicts_lru_streams_without_exceeding_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use std::sync::atomic::AtomicU64;
        const MIB: usize = 1024 * 1024;
        let manager = MediaProxyManager::default();
        manager
            .set_range_cache_limits(16 * MIB, Some(2 * MIB))
            .map_err(std::io::Error::other)?;
        let timeout_ms = Arc::new(AtomicU64::new(15_000));
        let transport = Arc::new(crate::host::CallbackRoundTripper::new_native(
            Arc::clone(&timeout_ms),
            core_runtime::native_http::NativeHttpConfig::default(),
        )?);
        let mut ids = Vec::new();
        for index in 0..4 {
            let url = format!("https://media.example.invalid/global-cache-{index}.mp4");
            ids.push(
                manager
                    .register_stream(&url, Arc::clone(&transport), Arc::clone(&timeout_ms))
                    .map_err(|_| std::io::Error::other("stream registration failed"))?
                    .stream_id,
            );
        }
        for (stream_index, id) in ids.iter().enumerate() {
            let source = {
                let registry = lock_unpoison(&manager.registry);
                registry
                    .streams
                    .get(id)
                    .map(|entry| Arc::clone(&entry.source))
                    .ok_or_else(|| std::io::Error::other("stream missing"))?
            };
            for block_index in 0..3u64 {
                let start = block_index * RANGE_CHUNK_BYTES as u64;
                let end = start + RANGE_CHUNK_BYTES as u64 - 1;
                lock_unpoison(&source.range_cache).insert(
                    start,
                    end,
                    vec![stream_index as u8; RANGE_CHUNK_BYTES],
                );
                trim_global_range_cache(
                    &Arc::downgrade(&manager.registry),
                    &manager.range_cache_global,
                    Some(source.as_ref()),
                );
                assert!(manager.range_cache_total_bytes() <= 2 * MIB);
            }
        }
        for id in &ids {
            let _ = manager.unregister_stream(id);
        }
        assert_eq!(manager.range_cache_total_bytes(), 0);
        manager.close();
        Ok(())
    }

    #[test]
    fn lazy_media_indexing_advances_in_bounded_contiguous_windows() {
        let full_range = super::ByteRange {
            start: 0,
            end_inclusive: 10 * super::LAZY_INDEX_WINDOW_BYTES - 1,
        };
        let initial_result = super::bounded_media_index_window(full_range, true);
        assert!(initial_result.is_ok(), "first lazy window should be valid");
        let Ok((initial, initial_end, range_end)) = initial_result else {
            return;
        };
        assert_eq!(initial.start, 0);
        assert_eq!(initial.end_inclusive + 1, super::LAZY_INDEX_WINDOW_BYTES);
        assert_eq!(initial_end, super::LAZY_INDEX_WINDOW_BYTES);
        assert_eq!(range_end, 10 * super::LAZY_INDEX_WINDOW_BYTES);

        let second_result = super::next_lazy_media_index_window(initial_end, range_end);
        assert!(second_result.is_ok(), "second lazy window should be valid");
        let Ok((second, second_end)) = second_result else {
            return;
        };
        assert_eq!(second.start, initial.end_inclusive + 1);
        assert_eq!(second.end_inclusive + 1, 2 * super::LAZY_INDEX_WINDOW_BYTES);
        assert_eq!(second_end, 2 * super::LAZY_INDEX_WINDOW_BYTES);

        let final_result =
            super::next_lazy_media_index_window(9 * super::LAZY_INDEX_WINDOW_BYTES, range_end);
        assert!(final_result.is_ok(), "final lazy window should be valid");
        let Ok((final_window, final_end)) = final_result else {
            return;
        };
        assert_eq!(final_window.start, 9 * super::LAZY_INDEX_WINDOW_BYTES);
        assert_eq!(final_window.end_inclusive + 1, range_end);
        assert_eq!(final_end, range_end);

        let short_range = super::ByteRange {
            start: 0,
            end_inclusive: super::LAZY_INDEX_WINDOW_BYTES / 2 - 1,
        };
        let short_result = super::bounded_media_index_window(short_range, true);
        assert!(short_result.is_ok(), "short explicit range should be valid");
        let Ok((short_index, short_end, short_total)) = short_result else {
            return;
        };
        assert_eq!(short_index.end_inclusive, short_range.end_inclusive);
        assert_eq!(short_end, short_total);
        assert!(
            super::bounded_media_index_window(
                super::ByteRange {
                    start: 0,
                    end_inclusive: u64::MAX
                },
                true
            )
            .is_err()
        );
    }

    #[test]
    fn cenc_key_cache_supports_multi_quality_backup_and_plaintext() {
        let manager = MediaProxyManager::default();
        assert_eq!(
            manager.register_cenc_key(
                vec![
                    "https://media.example.invalid/ep1_1080.mp4?token=one".to_owned(),
                    "https://media.example.invalid/ep1_1080_bak.mp4?token=two".to_owned(),
                ],
                Zeroizing::new([0x5a; 16]),
            ),
            2
        );
        assert_eq!(
            manager.register_cenc_key(
                vec!["https://media.example.invalid/ep1_720.mp4?token=three".to_owned()],
                Zeroizing::new([0x33; 16]),
            ),
            1
        );
        assert_eq!(
            *manager
                .resolve_cenc_key("https://media.example.invalid/ep1_1080_bak.mp4?token=two")
                .unwrap(),
            [0x5a; 16]
        );
        assert_eq!(
            *manager
                .resolve_cenc_key("https://media.example.invalid/ep1_720.mp4?token=three")
                .unwrap(),
            [0x33; 16]
        );
        assert!(
            manager
                .resolve_cenc_key("https://media.example.invalid/plain.mp4")
                .is_none()
        );
        manager.clear_all_cenc_keys();
        assert!(
            manager
                .resolve_cenc_key("https://media.example.invalid/ep1_720.mp4?token=three")
                .is_none()
        );
    }

    #[test]
    fn metadata_content_type_normalization_matches_mp4_detection() {
        assert_eq!(
            normalize_metadata_content_type("application/octet-stream".to_owned(), true),
            "video/mp4"
        );
        assert_eq!(
            normalize_metadata_content_type("video/mp4".to_owned(), true),
            "video/mp4"
        );
        assert_eq!(
            normalize_metadata_content_type("application/octet-stream".to_owned(), false),
            "application/octet-stream"
        );

        let clear_mp4 = CachedMediaMetadata {
            resolved_url: "https://media.example.invalid/clear.mp4?token=synthetic".to_owned(),
            length: 128,
            content_type: "application/octet-stream".to_owned(),
            cenc_index: None,
            index_probed: false,
        };
        assert!(is_mp4_media(&clear_mp4));
        assert_eq!(
            normalize_metadata_content_type(
                clear_mp4.content_type.clone(),
                is_mp4_media(&clear_mp4),
            ),
            "video/mp4"
        );
    }

    #[test]
    fn replacing_or_removing_same_url_cenc_key_replaces_registered_stream()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use std::sync::atomic::AtomicU64;

        let manager = MediaProxyManager::default();
        let url = "https://media.example.invalid/rotate.mp4?token=synthetic".to_owned();
        let timeout_ms = Arc::new(AtomicU64::new(15_000));
        let transport = Arc::new(crate::host::CallbackRoundTripper::new_native(
            Arc::clone(&timeout_ms),
            core_runtime::native_http::NativeHttpConfig::default(),
        )?);

        manager.register_cenc_key(vec![url.clone()], Zeroizing::new([0x11; 16]));
        let first = manager
            .register_stream(&url, Arc::clone(&transport), Arc::clone(&timeout_ms))
            .map_err(|_| std::io::Error::other("first stream registration failed"))?;
        assert!(!first.reused);

        manager.register_cenc_key(vec![url.clone()], Zeroizing::new([0x22; 16]));
        let second = manager
            .register_stream(&url, Arc::clone(&transport), Arc::clone(&timeout_ms))
            .map_err(|_| std::io::Error::other("rotated-key stream registration failed"))?;
        assert!(!second.reused);
        assert_ne!(first.stream_id, second.stream_id);

        manager.clear_all_cenc_keys();
        let third = manager
            .register_stream(&url, transport, timeout_ms)
            .map_err(|_| std::io::Error::other("keyless stream registration failed"))?;
        assert!(!third.reused);
        assert_ne!(second.stream_id, third.stream_id);
        manager.close();
        Ok(())
    }

    #[test]
    fn close_is_irreversible_and_races_cannot_resurrect_proxy_or_cenc_keys()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::AtomicU64;
        use std::sync::{Arc, Barrier};

        let manager = Arc::new(MediaProxyManager::default());
        let url = "https://media.example.invalid/episode.mp4?token=one".to_owned();
        assert_eq!(
            manager.register_cenc_key(vec![url.clone()], Zeroizing::new([0x5a; 16])),
            1
        );
        let timeout_ms = Arc::new(AtomicU64::new(15_000));
        let transport = Arc::new(crate::host::CallbackRoundTripper::new_native(
            Arc::clone(&timeout_ms),
            core_runtime::native_http::NativeHttpConfig::default(),
        )?);
        let barrier = Arc::new(Barrier::new(4));

        let registering_manager = Arc::clone(&manager);
        let registering_transport = Arc::clone(&transport);
        let registering_timeout = Arc::clone(&timeout_ms);
        let registering_barrier = Arc::clone(&barrier);
        let registering_url = url.clone();
        let register = std::thread::spawn(move || {
            registering_barrier.wait();
            registering_manager.register_stream(
                &registering_url,
                registering_transport,
                registering_timeout,
            )
        });

        let key_manager = Arc::clone(&manager);
        let key_barrier = Arc::clone(&barrier);
        let key_url = url.clone();
        let register_key = std::thread::spawn(move || {
            key_barrier.wait();
            key_manager.register_cenc_key(vec![key_url], Zeroizing::new([0x33; 16]))
        });

        let closing_manager = Arc::clone(&manager);
        let closing_barrier = Arc::clone(&barrier);
        let close = std::thread::spawn(move || {
            closing_barrier.wait();
            closing_manager.close();
        });

        barrier.wait();
        let _ = register
            .join()
            .map_err(|_| std::io::Error::other("stream register panicked"))?;
        let _ = register_key
            .join()
            .map_err(|_| std::io::Error::other("key register panicked"))?;
        close
            .join()
            .map_err(|_| std::io::Error::other("close panicked"))?;

        assert!(!manager.is_active());
        assert_eq!(manager.active_stream_count(), 0);
        assert!(!manager.has_cenc_key_for_url(&url));
        assert_eq!(
            manager.register_cenc_key(vec![url.clone()], Zeroizing::new([0x11; 16])),
            0
        );
        assert!(matches!(
            manager.start(&url, Arc::clone(&transport), Arc::clone(&timeout_ms)),
            Err(MediaProxyError::Closed)
        ));
        assert!(matches!(
            manager.register_stream(&url, transport, timeout_ms),
            Err(MediaProxyError::Closed)
        ));
        assert!(!manager.is_active());
        assert!(!manager.has_cenc_key_for_url(&url));
        Ok(())
    }

    #[test]
    fn rejects_duplicate_upstream_range_headers() {
        let mut headers = HeaderMap::new();
        headers.append("content-range", HeaderValue::from_static("bytes 0-9/10"));
        assert_eq!(
            single_reqwest_header(&headers, "content-range")
                .ok()
                .flatten()
                .and_then(|value| value.to_str().ok()),
            Some("bytes 0-9/10")
        );
        headers.append("content-range", HeaderValue::from_static("bytes 0-8/10"));
        assert!(single_reqwest_header(&headers, "content-range").is_err());
    }

    #[test]
    fn resolves_only_valid_https_redirect_targets() {
        assert_eq!(
            super::resolve_https_redirect(
                "https://media.example.invalid/a/video.mp4?token=x",
                "../backup.mp4"
            ),
            Some("https://media.example.invalid/backup.mp4".to_owned())
        );
        assert_eq!(
            super::resolve_https_redirect(
                "HTTPS://media.example.invalid/a/video.mp4",
                "../backup.mp4"
            ),
            Some("https://media.example.invalid/backup.mp4".to_owned())
        );
        assert_eq!(
            super::resolve_https_redirect("HTTPS://media.example.invalid/a/video.mp4", "/next.mp4"),
            Some("https://media.example.invalid/next.mp4".to_owned())
        );
        assert_eq!(
            super::resolve_https_redirect(
                "https://media.example.invalid/a/video.mp4",
                "http://other.invalid/file"
            ),
            None
        );
        assert_eq!(
            super::resolve_https_redirect(
                "https://media.example.invalid/a/video.mp4",
                "https://user@other.invalid/file"
            ),
            None
        );
    }

    #[test]
    fn content_range_parser_checks_bounds() {
        assert_eq!(
            parse_content_range(Some("bytes 3-8/9")).ok(),
            Some((3, 8, 9))
        );
        assert!(parse_content_range(Some("bytes 9-10/10")).is_err());
        assert!(parse_content_range(Some("bytes 0-1/*")).is_err());
    }
}

#[cfg(test)]
mod range_cache_tests {
    use super::{MAX_METADATA_RANGE_CACHE_BYTES, MediaProxyManager, RangeCache};
    use zeroize::Zeroizing;

    #[test]
    fn default_native_range_cache_uses_16mib_with_4mib_metadata_tier() {
        use super::{
            DEFAULT_MAX_ACTIVE_PROXY_STREAMS, DEFAULT_METADATA_RANGE_CACHE_BYTES,
            DEFAULT_RANGE_CACHE_LIMIT_BYTES, DEFAULT_TOTAL_RANGE_CACHE_BYTES,
            MAX_TOTAL_RANGE_CACHE_BYTES,
        };

        let cache = RangeCache::default();
        assert_eq!(DEFAULT_METADATA_RANGE_CACHE_BYTES, 4 * 1024 * 1024);
        assert_eq!(DEFAULT_RANGE_CACHE_LIMIT_BYTES, 16 * 1024 * 1024);
        assert_eq!(cache.limit_bytes, DEFAULT_RANGE_CACHE_LIMIT_BYTES);
        assert!(cache.body_caching_enabled());

        let manager = MediaProxyManager::default();
        assert_eq!(
            manager.current_range_cache_limit_bytes(),
            DEFAULT_RANGE_CACHE_LIMIT_BYTES
        );
        assert_eq!(
            manager.range_cache_total_limit_bytes(),
            DEFAULT_TOTAL_RANGE_CACHE_BYTES
        );
        assert_eq!(DEFAULT_MAX_ACTIVE_PROXY_STREAMS, 16);
        assert_eq!(MAX_TOTAL_RANGE_CACHE_BYTES, 1024 * 1024 * 1024);
    }

    #[test]
    fn overlapping_metadata_ranges_reuse_coverage_and_cache_remains_bounded() {
        let mut cache = RangeCache::default();
        let bytes = (0..64 * 1024).map(|n| (n % 251) as u8).collect::<Vec<_>>();
        cache.insert(28, 65_563, bytes.clone());
        assert_eq!(cache.bytes, bytes.len());

        let (partial, coverage) = cache.get_overlapping(0, 65_535);
        assert_eq!(partial.len(), 65_536);
        assert_eq!(coverage.iter().filter(|covered| **covered).count(), 65_508);
        assert!(coverage[..28].iter().all(|covered| !covered));
        assert!(coverage[28..].iter().all(|covered| *covered));
        assert_eq!(&partial[28..], &bytes[..65_508]);
        assert_eq!(cache.partial_hits, 1);

        cache.insert(0, 27, vec![0xA5; 28]);
        let (_, coverage) = cache.get_overlapping(0, 65_535);
        assert!(coverage.iter().all(|covered| *covered));
        assert_eq!(cache.hits, 1);

        for index in 1..100usize {
            let start = (index * 16 * 1024) as u64;
            let end = start + bytes.len() as u64 - 1;
            cache.insert(start, end, bytes.clone());
            assert!(cache.bytes <= MAX_METADATA_RANGE_CACHE_BYTES);
        }
        cache.insert(
            MAX_METADATA_RANGE_CACHE_BYTES as u64,
            (MAX_METADATA_RANGE_CACHE_BYTES + bytes.len() - 1) as u64,
            bytes,
        );
        assert!(cache.bytes <= MAX_METADATA_RANGE_CACHE_BYTES);
    }
    #[test]
    fn contiguous_prefix_reuses_tail_metadata_without_offset_cutoff() {
        let mut cache = RangeCache::default();
        let start = 4 * 1024 * 1024u64;
        cache.insert(start, start + 3, vec![1, 2, 3, 4]);
        cache.insert(start + 4, start + 7, vec![5, 6, 7, 8]);

        assert_eq!(
            cache.get_contiguous_prefix(start, start + 7),
            Some(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );
        assert_eq!(
            cache.get_contiguous_prefix(start + 2, start + 5),
            Some(vec![3, 4, 5, 6])
        );
        assert_eq!(
            cache.get_contiguous_prefix(start, start + 10),
            Some(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );
        assert_eq!(cache.get_contiguous_prefix(start + 100, start + 110), None);
        assert_eq!(cache.misses, 1);
    }

    #[test]
    fn cenc_key_cache_keeps_128_entries_and_evicts_the_oldest() {
        let manager = MediaProxyManager::default();
        for index in 0u16..129 {
            let url = format!("https://media.example.invalid/key-{index}.bin");
            manager.register_cenc_key(
                vec![url],
                Zeroizing::new([u8::try_from(index).unwrap_or_default(); 16]),
            );
        }
        let evicted = "https://media.example.invalid/key-0.bin";
        let retained = "https://media.example.invalid/key-1.bin";
        assert!(!manager.has_cenc_key_for_url(evicted));
        assert!(manager.has_cenc_key_for_url(retained));
        assert_eq!(
            manager.resolve_cenc_key(retained).as_deref(),
            Some(&[1; 16])
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod native_stream_integration_tests {
    use super::{
        ByteRange, DEFAULT_METADATA_RANGE_CACHE_BYTES, GlobalRangeCacheBudget, HostMediaSource,
        MAX_TIMEOUT_MS, MediaSource, ProxyDiagnosticState, RANGE_CHUNK_BYTES, RangeCache, RpcError,
        RpcServer, RpcServerOptions, lock_unpoison,
    };
    use core_media::{AES_BLOCK_BYTES, CencCipher};
    use core_runtime::native_http::NativeHttpConfig;
    use core_runtime::protocol::CancellationToken;
    use core_runtime::{OperationContext, Runtime, RuntimeLimits};
    use futures_util::StreamExt;
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use std::thread;
    use std::time::{Duration, Instant};

    fn read_request_head(stream: &mut TcpStream) -> String {
        let mut head = Vec::new();
        let mut buffer = [0_u8; 1024];
        loop {
            let read = stream.read(&mut buffer).unwrap();
            assert!(read > 0, "upstream closed before request headers completed");
            head.extend_from_slice(&buffer[..read]);
            if head.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
            assert!(
                head.len() < 16 * 1024,
                "request headers exceeded test limit"
            );
        }
        String::from_utf8(head).unwrap()
    }

    fn read_proxy_response_head(stream: &mut BufReader<TcpStream>) -> io::Result<String> {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "proxy closed before response headers completed",
                ));
            }
            head.push_str(&line);
            if line == "\r\n" {
                return Ok(head);
            }
        }
    }

    fn request_proxy_range(
        address: SocketAddr,
        capability: &str,
        start: u64,
        end_inclusive: u64,
    ) -> (String, Vec<u8>) {
        let socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut client = BufReader::new(socket);
        write!(
            client.get_mut(),
            "GET /v1/media/stream HTTP/1.1\r\nHost: localhost:{}\r\nX-BXG-Capability: {}\r\nRange: bytes={}-{}\r\nConnection: close\r\n\r\n",
            address.port(),
            capability,
            start,
            end_inclusive
        )
        .unwrap();
        client.get_mut().flush().unwrap();

        let head = read_proxy_response_head(&mut client).unwrap();
        assert!(
            head.starts_with("HTTP/1.1 206 Partial Content"),
            "unexpected proxy response: {head}"
        );
        let content_length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap();
        assert_eq!(
            content_length as u64,
            end_inclusive - start + 1,
            "unexpected proxy Content-Length: {head}"
        );
        let mut body = vec![0_u8; content_length];
        client.read_exact(&mut body).unwrap();
        (head, body)
    }

    fn parse_range(head: &str) -> (u64, u64) {
        let range = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("range").then_some(value.trim())
            })
            .unwrap()
            .strip_prefix("bytes=")
            .unwrap();
        let (start, end) = range.split_once('-').unwrap();
        (start.parse().unwrap(), end.parse().unwrap())
    }

    fn send_range_response(
        stream: &mut TcpStream,
        media: &[u8],
        start: u64,
        end: u64,
        include_body: bool,
    ) {
        let total = media.len() as u64;
        assert!(start <= end && end < total);
        let length = end - start + 1;
        let head = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {length}\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).unwrap();
        if include_body {
            let start = usize::try_from(start).unwrap();
            let end = usize::try_from(end).unwrap();
            for chunk in media[start..=end].chunks(64 * 1024) {
                stream.write_all(chunk).unwrap();
            }
        }
        stream.flush().unwrap();
    }

    fn send_partial_range_response(
        stream: &mut TcpStream,
        media: &[u8],
        start: u64,
        end: u64,
        partial_bytes: usize,
    ) {
        let total = media.len() as u64;
        assert!(start <= end && end < total);
        let length = end - start + 1;
        let head = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {length}\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).unwrap();
        let start = usize::try_from(start).unwrap();
        let end = usize::try_from(end).unwrap();
        let sent_end = end.min(start.saturating_add(partial_bytes).saturating_sub(1));
        stream.write_all(&media[start..=sent_end]).unwrap();
        stream.flush().unwrap();
    }

    fn make_source(url: String) -> (Arc<HostMediaSource>, Runtime, core_runtime::OperationLease) {
        make_source_with_key(url, None)
    }

    fn native_cenc_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut result = Vec::with_capacity(payload.len() + 8);
        result.extend_from_slice(&u32::try_from(payload.len() + 8).unwrap().to_be_bytes());
        result.extend_from_slice(kind);
        result.extend_from_slice(payload);
        result
    }

    fn native_cenc_full_box(kind: &[u8; 4], flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut body = vec![
            0,
            ((flags >> 16) & 0xff) as u8,
            ((flags >> 8) & 0xff) as u8,
            (flags & 0xff) as u8,
        ];
        body.extend_from_slice(payload);
        native_cenc_box(kind, &body)
    }

    fn replace_test_fourcc(bytes: &mut [u8], old: &[u8; 4], new: &[u8; 4]) {
        let positions = bytes
            .windows(4)
            .enumerate()
            .filter_map(|(index, value)| (value == old.as_slice()).then_some(index))
            .collect::<Vec<_>>();
        assert_eq!(positions.len(), 1, "expected one {old:?} FourCC");
        let start = positions[0];
        bytes[start..start + 4].copy_from_slice(new);
    }

    fn native_cenc_fixture(
        sample_len: usize,
        moov_at_end: bool,
        key: &[u8; AES_BLOCK_BYTES],
    ) -> (Vec<u8>, Vec<u8>, usize) {
        const CLEAR_BYTES: usize = 16;
        const IV: [u8; 8] = [0x31; 8];

        let plain_sample = (0..sample_len)
            .map(|offset| (offset % 251) as u8)
            .collect::<Vec<_>>();
        let mut encrypted_sample = plain_sample.clone();
        CencCipher::new(key, &IV)
            .unwrap()
            .apply_at_iso23001_7(0, &mut encrypted_sample[CLEAR_BYTES..])
            .unwrap();

        let mut entry_payload = vec![0u8; 78];
        let frma = native_cenc_box(b"frma", b"avc1");
        let mut schm_payload = vec![0, 0, 0, 0];
        schm_payload.extend_from_slice(b"cenc");
        schm_payload.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        let schm = native_cenc_box(b"schm", &schm_payload);
        let mut tenc_payload = vec![0, 0, 0, 0, 0, 0, 1, 8];
        tenc_payload.extend_from_slice(&[0x44; 16]);
        let tenc = native_cenc_box(b"tenc", &tenc_payload);
        let schi = native_cenc_box(b"schi", &tenc);
        let mut sinf_payload = frma;
        sinf_payload.extend_from_slice(&schm);
        sinf_payload.extend_from_slice(&schi);
        entry_payload.extend_from_slice(&native_cenc_box(b"sinf", &sinf_payload));
        let entry = native_cenc_box(b"encv", &entry_payload);

        let mut senc_payload = 1u32.to_be_bytes().to_vec();
        senc_payload.extend_from_slice(&IV);
        senc_payload.extend_from_slice(&1u16.to_be_bytes());
        senc_payload.extend_from_slice(&u16::try_from(CLEAR_BYTES).unwrap().to_be_bytes());
        senc_payload.extend_from_slice(
            &u32::try_from(sample_len - CLEAR_BYTES)
                .unwrap()
                .to_be_bytes(),
        );
        let senc = native_cenc_full_box(b"senc", 0x2, &senc_payload);

        let make_moov = |sample_offset: u32| {
            let mut stsd_payload = 1u32.to_be_bytes().to_vec();
            stsd_payload.extend_from_slice(&entry);
            let stsd = native_cenc_full_box(b"stsd", 0, &stsd_payload);

            let mut stsz_payload = 0u32.to_be_bytes().to_vec();
            stsz_payload.extend_from_slice(&1u32.to_be_bytes());
            stsz_payload.extend_from_slice(&u32::try_from(sample_len).unwrap().to_be_bytes());
            let stsz = native_cenc_full_box(b"stsz", 0, &stsz_payload);

            let mut stsc_payload = 1u32.to_be_bytes().to_vec();
            stsc_payload.extend_from_slice(&1u32.to_be_bytes());
            stsc_payload.extend_from_slice(&1u32.to_be_bytes());
            stsc_payload.extend_from_slice(&1u32.to_be_bytes());
            let stsc = native_cenc_full_box(b"stsc", 0, &stsc_payload);

            let mut stco_payload = 1u32.to_be_bytes().to_vec();
            stco_payload.extend_from_slice(&sample_offset.to_be_bytes());
            let stco = native_cenc_full_box(b"stco", 0, &stco_payload);

            let mut stbl_payload = stsd;
            stbl_payload.extend_from_slice(&stsz);
            stbl_payload.extend_from_slice(&stsc);
            stbl_payload.extend_from_slice(&stco);
            stbl_payload.extend_from_slice(&senc);
            let stbl = native_cenc_box(b"stbl", &stbl_payload);
            let minf = native_cenc_box(b"minf", &stbl);
            let mdia = native_cenc_box(b"mdia", &minf);

            let mut tkhd_payload = vec![0u8; 8];
            tkhd_payload.extend_from_slice(&1u32.to_be_bytes());
            tkhd_payload.extend_from_slice(&[0u8; 4]);
            let tkhd = native_cenc_full_box(b"tkhd", 0, &tkhd_payload);
            let mut trak_payload = tkhd;
            trak_payload.extend_from_slice(&mdia);
            native_cenc_box(b"moov", &native_cenc_box(b"trak", &trak_payload))
        };

        let prefix = native_cenc_box(b"pssh", &[0, 0, 0, 0]);
        let initial_moov = make_moov(0);
        let sample_offset = if moov_at_end {
            prefix.len() + 8
        } else {
            prefix.len() + initial_moov.len() + 8
        };
        let moov = make_moov(u32::try_from(sample_offset).unwrap());
        let mdat = native_cenc_box(b"mdat", &encrypted_sample);
        let mut encrypted_file = prefix;
        if moov_at_end {
            encrypted_file.extend_from_slice(&mdat);
            encrypted_file.extend_from_slice(&moov);
        } else {
            encrypted_file.extend_from_slice(&moov);
            encrypted_file.extend_from_slice(&mdat);
        }

        let mut expected_clear_file = encrypted_file.clone();
        expected_clear_file[sample_offset..sample_offset + sample_len]
            .copy_from_slice(&plain_sample);
        replace_test_fourcc(&mut expected_clear_file, b"encv", b"avc1");
        replace_test_fourcc(&mut expected_clear_file, b"sinf", b"free");
        replace_test_fourcc(&mut expected_clear_file, b"senc", b"free");
        replace_test_fourcc(&mut expected_clear_file, b"pssh", b"free");
        (encrypted_file, expected_clear_file, sample_offset)
    }

    fn send_native_cenc_range_response(stream: &mut TcpStream, media: &[u8], start: u64, end: u64) {
        let total = media.len() as u64;
        assert!(start <= end && end < total);
        let length = end - start + 1;
        let head = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {length}\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Type: video/mp4\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).unwrap();
        let start = usize::try_from(start).unwrap();
        let end = usize::try_from(end).unwrap();
        for chunk in media[start..=end].chunks(64 * 1024) {
            stream.write_all(chunk).unwrap();
        }
        stream.flush().unwrap();
    }

    fn serve_native_cenc_ranges(
        listener: TcpListener,
        media: Vec<u8>,
        stop: Arc<AtomicBool>,
    ) -> Vec<(u64, u64)> {
        listener.set_nonblocking(true).unwrap();
        let mut ranges = Vec::new();
        while !stop.load(Ordering::Acquire) {
            if let Some((mut socket, _)) =
                accept_until(&listener, Instant::now() + Duration::from_millis(40)).unwrap()
            {
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let head = read_request_head(&mut socket);
                let (start, end) = parse_range(&head);
                ranges.push((start, end));
                send_native_cenc_range_response(&mut socket, &media, start, end);
            }
        }
        ranges
    }

    struct StopNativeCencServer(Arc<AtomicBool>);

    impl Drop for StopNativeCencServer {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    fn make_source_with_key(
        url: String,
        cenc_key: Option<[u8; AES_BLOCK_BYTES]>,
    ) -> (Arc<HostMediaSource>, Runtime, core_runtime::OperationLease) {
        let timeout_ms = Arc::new(AtomicU64::new(15_000));
        let transport = Arc::new(
            super::super::host::CallbackRoundTripper::new_native(
                Arc::clone(&timeout_ms),
                NativeHttpConfig::default(),
            )
            .unwrap(),
        );
        let runtime = Runtime::new(RuntimeLimits::default(), 8).unwrap();
        let lease = runtime.begin_operation().unwrap();
        let range_cache_global = Arc::new(GlobalRangeCacheBudget::default());
        let source = Arc::new(HostMediaSource {
            transport,
            upstream_url: url,
            timeout_ms: Arc::new(AtomicU64::new(MAX_TIMEOUT_MS.min(15_000))),
            cenc_key: cenc_key.map(zeroize::Zeroizing::new),
            stream_cancel: CancellationToken::default(),
            init_lock: Mutex::new(()),
            cached: Mutex::new(None),
            diagnostics: Arc::new(Mutex::new(ProxyDiagnosticState::default())),
            streamed_bytes: Arc::new(AtomicU64::new(0)),
            range_cache: Arc::new(Mutex::new(RangeCache::with_limit_and_global(
                DEFAULT_METADATA_RANGE_CACHE_BYTES,
                Arc::clone(&range_cache_global),
            ))),
            range_cache_global,
            registry_weak: Weak::new(),
        });
        (source, runtime, lease)
    }

    fn assert_native_cenc_layout(moov_at_end: bool) {
        let sample_len = 2 * 1024 * 1024 + 137;
        let key = [0x21; AES_BLOCK_BYTES];
        let (encrypted_file, expected, sample_offset) =
            native_cenc_fixture(sample_len, moov_at_end, &key);
        let total_length = encrypted_file.len();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let _stop_on_drop = StopNativeCencServer(Arc::clone(&stop));
        let server_stop = Arc::clone(&stop);
        let server =
            thread::spawn(move || serve_native_cenc_ranges(listener, encrypted_file, server_stop));

        let url = format!("http://{address}/synthetic-cenc.mp4");
        let (source, runtime, lease) = make_source_with_key(url, Some(key));

        // Exercise the real player-facing Hyper endpoint, not only the source
        // adapter: metadata/indexing, upstream streaming, CENC transform and
        // the HTTP Range response must agree on absolute byte offsets.
        let proxy_server =
            RpcServer::bind("127.0.0.1:0".parse().unwrap(), RpcServerOptions::default()).unwrap();
        let proxy_address = proxy_server.local_addr().unwrap();
        let capability = proxy_server.capability_for_native_host();
        let proxy_runtime = Runtime::new(RuntimeLimits::default(), 8).unwrap();
        let proxy_runtime_for_assert = proxy_runtime.clone();
        let proxy_runtime_for_worker = proxy_runtime.clone();
        let proxy_source: Arc<dyn MediaSource> = source.clone();
        let (proxy_stop_tx, proxy_stop_rx) = tokio::sync::oneshot::channel();
        let proxy_worker = thread::spawn(move || {
            proxy_server.serve_until_hyper(proxy_runtime_for_worker, proxy_source, proxy_stop_rx)
        });

        let (full_head, full_output) =
            request_proxy_range(proxy_address, &capability, 0, total_length as u64 - 1);
        assert!(
            full_head.to_ascii_lowercase().contains(&format!(
                "content-range: bytes 0-{}/{}",
                total_length as u64 - 1,
                total_length
            )),
            "full-stream Content-Range mismatch: {full_head}"
        );
        assert_eq!(full_output, expected, "moov_at_end={moov_at_end}");

        let seek_start = u64::try_from(sample_offset + 700_123).unwrap();
        let seek_end = seek_start + 300_000 - 1;
        let (seek_head, seek_output) =
            request_proxy_range(proxy_address, &capability, seek_start, seek_end);
        assert!(
            seek_head.to_ascii_lowercase().contains(&format!(
                "content-range: bytes {seek_start}-{seek_end}/{total_length}"
            )),
            "middle-seek Content-Range mismatch: {seek_head}"
        );
        assert_eq!(
            seek_output,
            expected[seek_start as usize..=seek_end as usize],
            "middle seek must decrypt bytes at their absolute media offsets; moov_at_end={moov_at_end}"
        );
        {
            let diagnostic = super::lock_unpoison(&source.diagnostics);
            assert_eq!(diagnostic.last_range_start, Some(seek_start));
            assert_eq!(diagnostic.last_range_end, Some(seek_end));
            assert!(diagnostic.last_error.is_empty());
        }

        let _ = proxy_stop_tx.send(());
        proxy_worker.join().unwrap().unwrap();
        assert_eq!(proxy_runtime_for_assert.active_operations(), 0);
        let _ = proxy_runtime_for_assert.close(Duration::from_secs(1));

        stop.store(true, Ordering::Release);
        let ranges = server.join().unwrap();
        assert!(ranges.contains(&(0, RANGE_CHUNK_BYTES as u64 - 1)));
        assert_eq!(
            ranges
                .iter()
                .filter(|(start, end)| *start == RANGE_CHUNK_BYTES as u64
                    && *end == total_length as u64 - 1)
                .count(),
            1,
            "the full stream must use one continuous body Range GET; moov_at_end={moov_at_end}"
        );
        assert_eq!(
            ranges
                .iter()
                .filter(|(start, end)| *start == seek_start && *end == seek_end)
                .count(),
            1,
            "an arbitrary middle seek must issue one exact Range GET; moov_at_end={moov_at_end}"
        );
        for (index, range) in ranges.iter().enumerate() {
            assert!(
                !ranges[..index].contains(range),
                "metadata/index reads should reuse cached ranges rather than repeating an exact Range request; ranges={ranges:?}"
            );
        }

        drop(lease);
        let _ = runtime.close(Duration::from_secs(1));
    }

    #[test]
    fn expanded_range_cache_caches_streamed_body_for_zero_network_seek()
    -> Result<(), Box<dyn std::error::Error>> {
        let total_length = 2 * 1024 * 1024 + 137;
        let media = (0..total_length)
            .map(|offset| (offset % 251) as u8)
            .collect::<Vec<_>>();
        let expected = media.clone();
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let server_media = media.clone();
        let server = thread::spawn(move || {
            let mut ranges = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while ranges.len() < 2 {
                let Some((mut socket, _)) = accept_until(&listener, deadline).ok().flatten() else {
                    break;
                };
                if socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .is_err()
                {
                    break;
                }
                let head = read_request_head(&mut socket);
                let (start, end) = parse_range(&head);
                ranges.push(format!("bytes={start}-{end}"));
                send_range_response(&mut socket, &server_media, start, end, true);
            }
            ranges
        });
        let url = format!("http://{address}/synthetic-expanded-cache.ts");
        let (source, runtime, lease) = make_source(url);
        lock_unpoison(&source.range_cache).set_limit_bytes(16 * 1024 * 1024);
        let context: OperationContext = lease.context();
        let metadata = source.metadata("stream", &context)?;
        assert_eq!(metadata.length, total_length as u64);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let output = rt.block_on(async {
            let handle = Arc::clone(&source)
                .open_stream(
                    "stream",
                    ByteRange {
                        start: 0,
                        end_inclusive: total_length as u64 - 1,
                    },
                    &context,
                )
                .await?
                .ok_or(RpcError::InvalidRequest)?;
            let mut stream = handle.stream;
            let mut out = Vec::with_capacity(total_length);
            while let Some(chunk) = stream.next().await {
                out.extend_from_slice(&chunk?);
            }
            Ok::<Vec<u8>, Box<dyn std::error::Error>>(out)
        })?;
        assert_eq!(output, expected);
        let before = source.streamed_bytes.load(Ordering::Acquire);
        let seek_start = u64::try_from(total_length / 2)?;
        let seek_end = seek_start + 256 * 1024 - 1;
        let result = rt.block_on(async {
            let handle = Arc::clone(&source)
                .open_stream(
                    "stream",
                    ByteRange {
                        start: seek_start,
                        end_inclusive: seek_end,
                    },
                    &context,
                )
                .await?
                .ok_or(RpcError::InvalidRequest)?;
            let mut stream = handle.stream;
            let mut out = Vec::with_capacity((seek_end - seek_start + 1) as usize);
            while let Some(chunk) = stream.next().await {
                out.extend_from_slice(&chunk?);
            }
            Ok::<Vec<u8>, RpcError>(out)
        });
        assert_eq!(result?, expected[seek_start as usize..=seek_end as usize]);
        assert_eq!(
            source.streamed_bytes.load(Ordering::Acquire),
            before,
            "cached seek must not read more upstream body bytes"
        );
        drop(lease);
        assert_eq!(
            server
                .join()
                .map_err(|_| std::io::Error::other("synthetic range server panicked"))?,
            vec![
                format!("bytes=0-{}", RANGE_CHUNK_BYTES - 1),
                format!("bytes={}-{}", RANGE_CHUNK_BYTES, total_length - 1)
            ]
        );
        let _ = runtime.close(Duration::from_secs(1));
        Ok(())
    }

    #[test]
    fn native_cenc_streaming_decrypts_head_and_tail_moov_with_middle_seek() {
        assert_native_cenc_layout(false);
        assert_native_cenc_layout(true);
    }

    fn accept_until(
        listener: &TcpListener,
        deadline: Instant,
    ) -> std::io::Result<Option<(TcpStream, std::net::SocketAddr)>> {
        loop {
            match listener.accept() {
                Ok((stream, address)) => {
                    // On some platforms, accepted sockets inherit O_NONBLOCK from
                    // the listener. Restore blocking mode so read timeouts, not
                    // WouldBlock races, govern the synthetic upstream server.
                    stream.set_nonblocking(false)?;
                    return Ok(Some((stream, address)));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        }
    }

    #[test]
    fn native_media_source_streams_large_range_through_one_body_get() {
        let total_length = 2 * 1024 * 1024 + 137;
        let media = (0..total_length)
            .map(|offset| (offset % 251) as u8)
            .collect::<Vec<_>>();
        let expected = media.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server_media = media.clone();
        let server = thread::spawn(move || {
            let mut ranges = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while ranges.len() < 2 {
                let Some((mut socket, _)) = accept_until(&listener, deadline).unwrap() else {
                    break;
                };
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let head = read_request_head(&mut socket);
                let (start, end) = parse_range(&head);
                ranges.push(format!("bytes={start}-{end}"));
                send_range_response(&mut socket, &server_media, start, end, true);
            }
            // A split 512 KiB body reader would issue more Range GETs. Watch briefly
            // after consuming the full stream so such requests are visible to the test.
            let extra_deadline = Instant::now() + Duration::from_millis(200);
            while let Some((mut socket, _)) = accept_until(&listener, extra_deadline).unwrap() {
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let head = read_request_head(&mut socket);
                let (start, end) = parse_range(&head);
                ranges.push(format!("bytes={start}-{end}"));
                send_range_response(&mut socket, &server_media, start, end, true);
            }
            ranges
        });

        let url = format!("http://{address}/synthetic-segment.ts");
        let (source, runtime, lease) = make_source(url);
        let context: OperationContext = lease.context();
        let metadata = source.metadata("stream", &context).unwrap();
        assert_eq!(metadata.length, total_length as u64);
        assert_eq!(metadata.content_type, "video/mp2t");

        let runtime_current_thread = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let streamed = runtime_current_thread.block_on(async {
            let handle = Arc::clone(&source)
                .open_stream(
                    "stream",
                    ByteRange {
                        start: 0,
                        end_inclusive: total_length as u64 - 1,
                    },
                    &context,
                )
                .await
                .unwrap()
                .unwrap();
            let mut stream = handle.stream;
            let mut output = Vec::with_capacity(total_length);
            while let Some(chunk) = stream.next().await {
                output.extend_from_slice(&chunk.unwrap());
            }
            output
        });
        assert_eq!(streamed, expected);
        drop(lease);
        let ranges = server.join().unwrap();
        assert_eq!(
            ranges,
            vec![
                format!("bytes=0-{}", RANGE_CHUNK_BYTES - 1),
                format!("bytes={}-{}", RANGE_CHUNK_BYTES, total_length - 1),
            ],
            "metadata should be fetched once, followed by one continuous body Range GET"
        );
        let _ = runtime.close(Duration::from_secs(1));
    }

    #[test]
    fn cancellation_interrupts_an_inflight_native_media_body() {
        let total_length = 2 * 1024 * 1024 + 137;
        let media = (0..total_length)
            .map(|offset| (offset % 251) as u8)
            .collect::<Vec<_>>();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server_media = media.clone();
        let server = thread::spawn(move || {
            let mut ranges = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            let (mut metadata_socket, _) = accept_until(&listener, deadline).unwrap().unwrap();
            metadata_socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let metadata_head = read_request_head(&mut metadata_socket);
            let (start, end) = parse_range(&metadata_head);
            ranges.push(format!("bytes={start}-{end}"));
            send_range_response(&mut metadata_socket, &server_media, start, end, true);
            drop(metadata_socket);

            let (mut media_socket, _) = accept_until(&listener, deadline).unwrap().unwrap();
            media_socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let media_head = read_request_head(&mut media_socket);
            let (start, end) = parse_range(&media_head);
            ranges.push(format!("bytes={start}-{end}"));
            send_partial_range_response(&mut media_socket, &server_media, start, end, 64 * 1024);
            let mut probe = [0_u8; 1];
            let client_closed = match media_socket.read(&mut probe) {
                Ok(0) => true,
                Err(error) => matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::UnexpectedEof
                ),
                Ok(_) => false,
            };
            (ranges, client_closed)
        });

        let url = format!("http://{address}/synthetic-segment.ts");
        let (source, runtime, lease) = make_source(url);
        let context = lease.context();
        source.metadata("stream", &context).unwrap();
        let runtime_current_thread = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let cancellation = context.cancellation_token().clone();
        let stream_cancel = source.stream_cancel.clone();
        let response_stream = runtime_current_thread.block_on(async {
            Arc::clone(&source)
                .open_stream(
                    "stream",
                    ByteRange {
                        start: 0,
                        end_inclusive: total_length as u64 - 1,
                    },
                    &context,
                )
                .await
                .unwrap()
                .unwrap()
                .stream
        });
        let mut response_stream = response_stream;
        let cached_prefix = runtime_current_thread
            .block_on(response_stream.next())
            .unwrap()
            .unwrap();
        assert_eq!(cached_prefix.len(), RANGE_CHUNK_BYTES);
        let first_upstream_chunk = runtime_current_thread
            .block_on(response_stream.next())
            .unwrap()
            .unwrap();
        assert!(!first_upstream_chunk.is_empty());
        cancellation.cancel();
        let chunk_error = runtime_current_thread
            .block_on(response_stream.next())
            .unwrap()
            .unwrap_err();
        assert_eq!(chunk_error.kind(), std::io::ErrorKind::Interrupted);
        drop(response_stream);
        drop(lease);
        let (ranges, client_closed) = server.join().unwrap();
        assert_eq!(ranges.len(), 2);
        assert!(
            client_closed,
            "cancel must close the in-flight upstream body"
        );
        let _ = runtime.close(Duration::from_secs(1));
        stream_cancel.cancel();
    }
}

#[cfg(test)]
mod stream_diagnostic_regressions {
    use super::{
        ProxyDiagnosticState, lock_unpoison, record_media_stream_error,
        record_media_stream_io_error,
    };
    use std::io;
    use std::sync::{Arc, Mutex};

    #[test]
    fn specific_transform_diagnostics_are_not_relabelled_as_upstream_io_errors() {
        for (stage, code) in [
            ("stream_range_index_failed", "lazy_window_index_failed"),
            ("stream_transform_failed", "cenc_transform_chunk_failed"),
            ("stream_transform_failed", "cenc_transform_init_failed"),
        ] {
            let diagnostics = Arc::new(Mutex::new(ProxyDiagnosticState::default()));
            record_media_stream_error(&diagnostics, stage, code);
            record_media_stream_io_error(
                &diagnostics,
                &io::Error::new(io::ErrorKind::InvalidData, "synthetic transform failure"),
            );
            let snapshot = lock_unpoison(&diagnostics);
            assert_eq!(snapshot.stage, stage);
            assert_eq!(snapshot.last_error, code);
        }
    }
}
