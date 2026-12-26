//! Process-local playback identity cache with single-flight refresh and safe invalidation.
//!
//! These identifiers are independent from the persisted catalog profile. The
//! cache never serializes them, and a late refresh cannot republish state after
//! invalidation or close.

use std::fmt::{self, Debug, Display, Formatter};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

const MAX_ID_FIELD_BYTES: usize = 256;
const MAX_EGDI_BYTES: usize = 4096;
const MAX_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const WAITER_POLL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackIdentityError {
    InvalidArgument,
    InvalidIdentity,
    TtlOutOfRange,
    CacheClosed,
    Invalidated,
    Canceled,
    RefreshFailed,
    EmptyResponse,
    InvalidResponse,
    DeviceRejected,
    RequestBudgetExceeded,
    ResponseTooLarge,
    Timeout,
    HttpStatus(u16),
}

impl Display for PlaybackIdentityError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let code = match self {
            Self::InvalidArgument => "invalid_argument",
            Self::InvalidIdentity => "invalid_identity",
            Self::TtlOutOfRange => "ttl_out_of_range",
            Self::CacheClosed => "cache_closed",
            Self::Invalidated => "invalidated",
            Self::Canceled => "canceled",
            Self::RefreshFailed => "refresh_failed",
            Self::EmptyResponse => "empty_response",
            Self::InvalidResponse => "invalid_response",
            Self::DeviceRejected => "device_rejected",
            Self::RequestBudgetExceeded => "request_budget_exceeded",
            Self::ResponseTooLarge => "response_too_large",
            Self::Timeout => "timeout",
            Self::HttpStatus(_) => "http_status",
        };
        if let Self::HttpStatus(status) = self {
            write!(formatter, "http_status_{status}")
        } else {
            formatter.write_str(code)
        }
    }
}

impl std::error::Error for PlaybackIdentityError {}

#[derive(Clone, Eq, PartialEq)]
pub struct PlaybackIdentity {
    device_id: String,
    install_id: String,
    cdid: String,
    open_udid: String,
    client_udid: String,
    egdi: String,
}

impl PlaybackIdentity {
    pub fn new(
        device_id: &str,
        install_id: &str,
        cdid: &str,
        open_udid: &str,
        client_udid: &str,
        egdi: &str,
    ) -> Result<Self, PlaybackIdentityError> {
        let required = [device_id, install_id, cdid, open_udid, client_udid];
        if required.iter().any(|value| {
            value.is_empty()
                || value.len() > MAX_ID_FIELD_BYTES
                || value.chars().any(char::is_control)
        }) || egdi.len() > MAX_EGDI_BYTES
            || egdi.chars().any(char::is_control)
            || egdi.contains(';')
        {
            return Err(PlaybackIdentityError::InvalidIdentity);
        }
        Ok(Self {
            device_id: device_id.to_owned(),
            install_id: install_id.to_owned(),
            cdid: cdid.to_owned(),
            open_udid: open_udid.to_owned(),
            client_udid: client_udid.to_owned(),
            egdi: egdi.to_owned(),
        })
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn install_id(&self) -> &str {
        &self.install_id
    }

    pub fn cdid(&self) -> &str {
        &self.cdid
    }

    pub fn open_udid(&self) -> &str {
        &self.open_udid
    }

    pub fn client_udid(&self) -> &str {
        &self.client_udid
    }

    pub fn egdi(&self) -> &str {
        &self.egdi
    }

    fn is_valid(&self) -> bool {
        [
            self.device_id.as_str(),
            self.install_id.as_str(),
            self.cdid.as_str(),
            self.open_udid.as_str(),
            self.client_udid.as_str(),
        ]
        .iter()
        .all(|value| {
            !value.is_empty()
                && value.len() <= MAX_ID_FIELD_BYTES
                && !value.chars().any(char::is_control)
        }) && self.egdi.len() <= MAX_EGDI_BYTES
            && !self.egdi.chars().any(char::is_control)
            && !self.egdi.contains(';')
    }
}

impl Debug for PlaybackIdentity {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlaybackIdentity")
            .field("device_id", &"[REDACTED]")
            .field("install_id", &"[REDACTED]")
            .field("cdid", &"[REDACTED]")
            .field("open_udid", &"[REDACTED]")
            .field("client_udid", &"[REDACTED]")
            .field("egdi", &"[REDACTED]")
            .finish()
    }
}

struct CancellationInner {
    signal: core_protocol::CancellationToken,
    children: Mutex<Vec<Weak<CancellationInner>>>,
}

/// Wrapper over Core cancellation with parent-linked child tokens. Identity
/// refresh can be canceled by either its owner operation or cache invalidation,
/// without allowing the child to cancel the caller's operation token.
#[derive(Clone)]
pub struct CancellationToken(Arc<CancellationInner>);

impl Default for CancellationToken {
    fn default() -> Self {
        Self(Arc::new(CancellationInner {
            signal: core_protocol::CancellationToken::default(),
            children: Mutex::new(Vec::new()),
        }))
    }
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an independently cancelable token that also observes parent
    /// cancellation. Parent cancellation propagates to all descendants.
    fn child_of(parent: &Self) -> Self {
        let child = Self::new();
        let mut children = lock_unpoisoned(&parent.0.children);
        if parent.0.signal.is_cancelled() {
            child.cancel();
        } else {
            children.retain(|item| item.strong_count() > 0);
            children.push(Arc::downgrade(&child.0));
        }
        child
    }

    pub fn cancel(&self) {
        cancel_with_descendants(&self.0);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.signal.is_cancelled()
    }

    pub(crate) fn protocol_token(&self) -> core_protocol::CancellationToken {
        self.0.signal.clone()
    }
}

fn cancel_with_descendants(inner: &Arc<CancellationInner>) {
    let children = {
        let mut registered = lock_unpoisoned(&inner.children);
        inner.signal.cancel();
        registered.retain(|item| item.strong_count() > 0);
        registered
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>()
    };
    for child in children {
        cancel_with_descendants(&child);
    }
}

struct RefreshFlight {
    cancel: CancellationToken,
    outcome: Mutex<Option<Result<(PlaybackIdentity, u64), PlaybackIdentityError>>>,
    ready: Condvar,
}

impl RefreshFlight {
    fn new(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            outcome: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn complete(&self, result: Result<(PlaybackIdentity, u64), PlaybackIdentityError>) {
        let mut outcome = lock_unpoisoned(&self.outcome);
        if outcome.is_none() {
            *outcome = Some(result);
        }
        self.ready.notify_all();
    }

    fn current_result(&self) -> Option<Result<(PlaybackIdentity, u64), PlaybackIdentityError>> {
        lock_unpoisoned(&self.outcome).clone()
    }
}

struct CacheState {
    value: Option<PlaybackIdentity>,
    expires_at: Option<Instant>,
    generation: u64,
    refresh: Option<Arc<RefreshFlight>>,
    closed: bool,
}

struct RefreshFlightGuard<'a> {
    state: &'a Mutex<CacheState>,
    flight: Arc<RefreshFlight>,
    completed: bool,
}

impl Drop for RefreshFlightGuard<'_> {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        {
            let mut state = lock_unpoisoned(self.state);
            if state
                .refresh
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.flight))
            {
                state.refresh = None;
            }
        }
        self.flight
            .complete(Err(PlaybackIdentityError::RefreshFailed));
    }
}

/// A single-flight, process-local identity cache. Failed refreshes preserve the
/// last good identity; invalidate and close cancel publication and wake waiters.
pub struct PlaybackIdentityCache {
    ttl: Duration,
    state: Mutex<CacheState>,
    #[cfg(test)]
    before_publish: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl PlaybackIdentityCache {
    pub fn new(ttl: Duration) -> Result<Self, PlaybackIdentityError> {
        if ttl.is_zero() || ttl > MAX_TTL {
            return Err(PlaybackIdentityError::TtlOutOfRange);
        }
        Ok(Self {
            ttl,
            state: Mutex::new(CacheState {
                value: None,
                expires_at: None,
                generation: 0,
                refresh: None,
                closed: false,
            }),
            #[cfg(test)]
            before_publish: Mutex::new(None),
        })
    }

    #[cfg(test)]
    fn run_before_publish_hook(&self) {
        let hook = lock_unpoisoned(&self.before_publish).clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    pub fn get<F>(
        &self,
        force: bool,
        now: Instant,
        caller_cancel: &CancellationToken,
        refresh: F,
    ) -> Result<(PlaybackIdentity, u64), PlaybackIdentityError>
    where
        F: FnOnce(CancellationToken) -> Result<PlaybackIdentity, PlaybackIdentityError>,
    {
        self.get_internal(force, None, now, caller_cancel, refresh)
    }

    /// Avoid a second identity rotation if another request already replaced the
    /// generation rejected by this route.
    pub fn refresh_if_generation<F>(
        &self,
        failed_generation: u64,
        now: Instant,
        caller_cancel: &CancellationToken,
        refresh: F,
    ) -> Result<(PlaybackIdentity, u64), PlaybackIdentityError>
    where
        F: FnOnce(CancellationToken) -> Result<PlaybackIdentity, PlaybackIdentityError>,
    {
        self.get_internal(true, Some(failed_generation), now, caller_cancel, refresh)
    }

    fn get_internal<F>(
        &self,
        force: bool,
        expected_generation: Option<u64>,
        now: Instant,
        caller_cancel: &CancellationToken,
        refresh: F,
    ) -> Result<(PlaybackIdentity, u64), PlaybackIdentityError>
    where
        F: FnOnce(CancellationToken) -> Result<PlaybackIdentity, PlaybackIdentityError>,
    {
        if caller_cancel.is_cancelled() {
            return Err(PlaybackIdentityError::Canceled);
        }
        let mut refresh_fn = Some(refresh);
        let (flight, is_owner) = {
            let mut state = lock_unpoisoned(&self.state);
            if state.closed {
                return Err(PlaybackIdentityError::CacheClosed);
            }
            let fresh = state
                .expires_at
                .map(|expires_at| now < expires_at)
                .unwrap_or(false);
            if let (Some(expected), Some(value)) = (expected_generation, state.value.as_ref()) {
                if fresh && state.generation != expected {
                    return Ok((value.clone(), state.generation));
                }
            }
            if !force && fresh {
                if let Some(value) = state.value.as_ref() {
                    return Ok((value.clone(), state.generation));
                }
            }
            if let Some(in_flight) = state.refresh.as_ref() {
                (Arc::clone(in_flight), false)
            } else {
                // Match Go's context.WithCancel(ctx): owner cancellation
                // propagates into this child, while cache invalidation can
                // cancel it without canceling the caller's whole operation.
                let next = Arc::new(RefreshFlight::new(CancellationToken::child_of(
                    caller_cancel,
                )));
                state.refresh = Some(Arc::clone(&next));
                (next, true)
            }
        };
        if !is_owner {
            return wait_for_flight(&flight, caller_cancel);
        }
        let mut flight_guard = RefreshFlightGuard {
            state: &self.state,
            flight: Arc::clone(&flight),
            completed: false,
        };

        let Some(refresh_fn) = refresh_fn.take() else {
            return Err(PlaybackIdentityError::InvalidArgument);
        };
        let refreshed = refresh_fn(flight.cancel.clone());
        let refreshed = if flight.cancel.is_cancelled() {
            Err(PlaybackIdentityError::Canceled)
        } else {
            refreshed
        };

        // Test-only seam for deterministic cancellation at the publication boundary.
        #[cfg(test)]
        self.run_before_publish_hook();

        let result = {
            let mut state = lock_unpoisoned(&self.state);
            if let Some(completed) = flight.current_result() {
                completed
            } else {
                let still_current = state
                    .refresh
                    .as_ref()
                    .map(|current| Arc::ptr_eq(current, &flight))
                    .unwrap_or(false);
                if state.closed {
                    Err(PlaybackIdentityError::CacheClosed)
                } else if !still_current {
                    Err(PlaybackIdentityError::Invalidated)
                } else if flight.cancel.is_cancelled() {
                    // This check under the cache-state mutex is the publication
                    // linearization point: cancellation ordered before it cannot publish.
                    Err(PlaybackIdentityError::Canceled)
                } else {
                    match refreshed {
                        Ok(identity) if identity.is_valid() => {
                            state.generation = state.generation.saturating_add(1);
                            state.value = Some(identity.clone());
                            state.expires_at = now.checked_add(self.ttl);
                            Ok((identity, state.generation))
                        }
                        Ok(_) => Err(PlaybackIdentityError::InvalidIdentity),
                        Err(error) => Err(error),
                    }
                }
            }
        };

        {
            let mut state = lock_unpoisoned(&self.state);
            if state
                .refresh
                .as_ref()
                .map(|current| Arc::ptr_eq(current, &flight))
                .unwrap_or(false)
            {
                state.refresh = None;
            }
        }
        // The state-locked decision above linearizes cancellation vs publication.
        // Do not report Canceled after a successful value was already committed.
        flight.complete(result.clone());
        flight_guard.completed = true;
        result
    }

    pub fn cached(&self, now: Instant) -> Option<(PlaybackIdentity, u64)> {
        let state = lock_unpoisoned(&self.state);
        if state.closed || !state.expires_at.map(|expiry| now < expiry).unwrap_or(false) {
            return None;
        }
        state
            .value
            .as_ref()
            .map(|value| (value.clone(), state.generation))
    }

    pub fn invalidate(&self) {
        let flight = {
            let mut state = lock_unpoisoned(&self.state);
            if state.closed {
                return;
            }
            state.generation = state.generation.saturating_add(1);
            state.value = None;
            state.expires_at = None;
            state.refresh.take()
        };
        if let Some(flight) = flight {
            flight.cancel.cancel();
            flight.complete(Err(PlaybackIdentityError::Invalidated));
        }
    }

    pub fn close(&self) {
        let flight = {
            let mut state = lock_unpoisoned(&self.state);
            state.closed = true;
            state.value = None;
            state.expires_at = None;
            state.refresh.take()
        };
        if let Some(flight) = flight {
            flight.cancel.cancel();
            flight.complete(Err(PlaybackIdentityError::CacheClosed));
        }
    }
}

fn wait_for_flight(
    flight: &RefreshFlight,
    caller_cancel: &CancellationToken,
) -> Result<(PlaybackIdentity, u64), PlaybackIdentityError> {
    let mut outcome = lock_unpoisoned(&flight.outcome);
    loop {
        if let Some(result) = outcome.as_ref() {
            return result.clone();
        }
        if caller_cancel.is_cancelled() {
            return Err(PlaybackIdentityError::Canceled);
        }
        let (next, _) = flight
            .ready
            .wait_timeout(outcome, WAITER_POLL)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        outcome = next;
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::{
        CancellationToken, MAX_TTL, PlaybackIdentity, PlaybackIdentityCache, PlaybackIdentityError,
        lock_unpoisoned,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn child_cancellation_isolated_and_parent_cancellation_propagates() {
        let parent = CancellationToken::new();
        let child = CancellationToken::child_of(&parent);
        let grandchild = CancellationToken::child_of(&child);

        child.cancel();
        assert!(child.is_cancelled());
        assert!(grandchild.is_cancelled());
        assert!(!parent.is_cancelled());

        let parent = CancellationToken::new();
        let child = CancellationToken::child_of(&parent);
        let grandchild = CancellationToken::child_of(&child);
        parent.cancel();
        assert!(parent.is_cancelled());
        assert!(child.is_cancelled());
        assert!(grandchild.is_cancelled());
    }

    fn identity(suffix: &str) -> Result<PlaybackIdentity, PlaybackIdentityError> {
        PlaybackIdentity::new(
            &format!("device-{suffix}"),
            &format!("install-{suffix}"),
            &format!("cdid-{suffix}"),
            &format!("open-{suffix}"),
            &format!("client-{suffix}"),
            &format!("egdi-{suffix}"),
        )
    }

    #[test]
    fn ttl_force_refresh_and_generation_are_stable() -> Result<(), Box<dyn std::error::Error>> {
        let cache = PlaybackIdentityCache::new(Duration::from_secs(60))?;
        let token = CancellationToken::new();
        let now = Instant::now();
        let first = cache.get(false, now, &token, |_| identity("one"))?;
        assert_eq!(first.1, 1);
        let cached = cache.get(false, now, &token, |_| identity("unused"))?;
        assert_eq!(cached, first);
        let refreshed = cache.get(true, now + Duration::from_secs(1), &token, |_| {
            identity("two")
        })?;
        assert_eq!(refreshed.1, 2);
        assert_eq!(refreshed.0.device_id(), "device-two");
        let expired = cache.get(false, now + Duration::from_secs(120), &token, |_| {
            identity("three")
        })?;
        assert_eq!(expired.1, 3);
        Ok(())
    }

    #[test]
    fn refresh_unwind_clears_single_flight_for_the_next_request()
    -> Result<(), Box<dyn std::error::Error>> {
        let cache = PlaybackIdentityCache::new(Duration::from_secs(60))?;
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
                std::panic::resume_unwind(Box::new("synthetic refresh unwind"));
            });
        }));
        assert!(unwound.is_err());

        let recovered = cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
            identity("after-unwind")
        })?;
        assert_eq!(recovered.0.device_id(), "device-after-unwind");
        Ok(())
    }

    #[test]
    fn refresh_unwind_wakes_concurrent_waiters_without_deadlock()
    -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let owner_cache = Arc::clone(&cache);
        let owner = thread::spawn(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = owner_cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
                    started_tx
                        .send(())
                        .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                    release_rx
                        .recv()
                        .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                    std::panic::resume_unwind(Box::new("synthetic concurrent refresh unwind"));
                });
            }))
        });
        started_rx.recv_timeout(Duration::from_secs(2))?;

        let waiter_cache = Arc::clone(&cache);
        let (waiter_started_tx, waiter_started_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let _ = waiter_started_tx.send(());
            waiter_cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
                identity("unexpected-waiter-owner")
            })
        });
        waiter_started_rx.recv_timeout(Duration::from_secs(2))?;
        thread::sleep(Duration::from_millis(30));
        let _ = release_tx.send(());

        let owner_result = owner
            .join()
            .map_err(|_| std::io::Error::other("owner thread panicked"))?;
        assert!(owner_result.is_err());
        let waiter_result = waiter
            .join()
            .map_err(|_| std::io::Error::other("waiter thread panicked"))?;
        assert_eq!(waiter_result, Err(PlaybackIdentityError::RefreshFailed));
        Ok(())
    }

    #[test]
    fn failed_refresh_preserves_last_good_value() -> Result<(), Box<dyn std::error::Error>> {
        let cache = PlaybackIdentityCache::new(Duration::from_secs(60))?;
        let token = CancellationToken::new();
        let now = Instant::now();
        let first = cache.get(false, now, &token, |_| identity("good"))?;
        let failed = cache.get(true, now + Duration::from_secs(1), &token, |_| {
            Err(PlaybackIdentityError::RefreshFailed)
        });
        assert_eq!(failed, Err(PlaybackIdentityError::RefreshFailed));
        assert_eq!(cache.cached(now + Duration::from_secs(2)), Some(first));
        Ok(())
    }

    #[test]
    fn refresh_if_generation_reuses_a_newer_identity() -> Result<(), Box<dyn std::error::Error>> {
        let cache = PlaybackIdentityCache::new(Duration::from_secs(60))?;
        let token = CancellationToken::new();
        let now = Instant::now();
        let first = cache.get(false, now, &token, |_| identity("one"))?;
        let second = cache.get(true, now + Duration::from_secs(1), &token, |_| {
            identity("two")
        })?;
        let calls = AtomicUsize::new(0);
        let latest =
            cache.refresh_if_generation(first.1, now + Duration::from_secs(2), &token, |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                identity("should-not-run")
            })?;
        assert_eq!(latest, second);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[test]
    fn concurrent_getters_share_one_refresh() -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first_cache = Arc::clone(&cache);
        let first_calls = Arc::clone(&calls);
        let first = thread::spawn(move || {
            first_cache.get(false, Instant::now(), &CancellationToken::new(), |cancel| {
                first_calls.fetch_add(1, Ordering::Relaxed);
                started_tx
                    .send(())
                    .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                loop {
                    if cancel.is_cancelled() {
                        return Err(PlaybackIdentityError::Canceled);
                    }
                    match release_rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(()) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(PlaybackIdentityError::RefreshFailed);
                        }
                    }
                }
                identity("shared")
            })
        });
        started_rx.recv()?;
        let second_cache = Arc::clone(&cache);
        let second_calls = Arc::clone(&calls);
        let second = thread::spawn(move || {
            second_cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
                second_calls.fetch_add(1, Ordering::Relaxed);
                identity("unexpected")
            })
        });
        let _ = release_tx.send(());
        let first_result = first
            .join()
            .map_err(|_| std::io::Error::other("refresh worker panicked"))??;
        let second_result = second
            .join()
            .map_err(|_| std::io::Error::other("waiter worker panicked"))??;
        assert_eq!(first_result, second_result);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn owner_cancellation_prevents_late_identity_publication()
    -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let owner_cancel = CancellationToken::new();
        let worker_cancel = owner_cancel.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let owner_cache = Arc::clone(&cache);
        let owner = thread::spawn(move || {
            owner_cache.get(false, Instant::now(), &worker_cancel, |_cache_cancel| {
                started_tx
                    .send(())
                    .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                // Simulate a provider that ignores cancellation and returns late.
                release_rx
                    .recv()
                    .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                identity("late-after-owner-cancel")
            })
        });
        started_rx.recv()?;
        owner_cancel.cancel();
        release_tx
            .send(())
            .map_err(|_| std::io::Error::other("release canceled owner refresh"))?;

        let owner_result = owner
            .join()
            .map_err(|_| std::io::Error::other("owner worker panicked"))?;
        assert_eq!(owner_result, Err(PlaybackIdentityError::Canceled));
        assert_eq!(cache.cached(Instant::now()), None);

        let recovered = cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
            identity("recovered-after-cancel")
        })?;
        assert_eq!(recovered.1, 1);
        assert_eq!(recovered.0.device_id(), "device-recovered-after-cancel");
        Ok(())
    }

    #[test]
    fn owner_cancellation_at_publication_boundary_prevents_cache_commit()
    -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let owner_cancel = CancellationToken::new();
        let worker_cancel = owner_cancel.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = std::sync::Mutex::new(release_rx);
        {
            let mut hook = lock_unpoisoned(&cache.before_publish);
            *hook = Some(Arc::new(move || {
                let _ = entered_tx.send(());
                if let Ok(receiver) = release_rx.lock() {
                    let _ = receiver.recv();
                }
            }));
        }
        let owner_cache = Arc::clone(&cache);
        let owner = thread::spawn(move || {
            owner_cache.get(false, Instant::now(), &worker_cancel, |_| {
                identity("publication-boundary-race")
            })
        });
        // Provider return and the pre-lock cancellation check have completed.
        entered_rx.recv()?;
        owner_cancel.cancel();
        release_tx
            .send(())
            .map_err(|_| std::io::Error::other("release publication boundary"))?;
        let result = owner
            .join()
            .map_err(|_| std::io::Error::other("publication race worker panicked"))?;
        assert_eq!(result, Err(PlaybackIdentityError::Canceled));
        assert_eq!(cache.cached(Instant::now()), None);
        Ok(())
    }

    #[test]
    fn invalidate_cancels_refresh_and_prevents_late_publication()
    -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_cache = Arc::clone(&cache);
        let worker = thread::spawn(move || {
            worker_cache.get(false, Instant::now(), &CancellationToken::new(), |cancel| {
                started_tx
                    .send(())
                    .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                loop {
                    if cancel.is_cancelled() {
                        return Err(PlaybackIdentityError::Canceled);
                    }
                    match release_rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(()) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(PlaybackIdentityError::RefreshFailed);
                        }
                    }
                }
                identity("too-late")
            })
        });
        started_rx.recv()?;
        cache.invalidate();
        let _ = release_tx.send(());
        let result = worker
            .join()
            .map_err(|_| std::io::Error::other("refresh worker panicked"))?;
        assert_eq!(result, Err(PlaybackIdentityError::Invalidated));
        assert_eq!(cache.cached(Instant::now()), None);
        Ok(())
    }

    #[test]
    fn close_cancels_refresh_and_rejects_future_reads() -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_cache = Arc::clone(&cache);
        let worker = thread::spawn(move || {
            worker_cache.get(false, Instant::now(), &CancellationToken::new(), |cancel| {
                started_tx
                    .send(())
                    .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                loop {
                    if cancel.is_cancelled() {
                        return Err(PlaybackIdentityError::Canceled);
                    }
                    match release_rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(()) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(PlaybackIdentityError::RefreshFailed);
                        }
                    }
                }
                identity("closed")
            })
        });
        started_rx.recv()?;
        cache.close();
        let _ = release_tx.send(());
        let result = worker
            .join()
            .map_err(|_| std::io::Error::other("refresh worker panicked"))?;
        assert_eq!(result, Err(PlaybackIdentityError::CacheClosed));
        assert_eq!(
            cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
                identity("later")
            }),
            Err(PlaybackIdentityError::CacheClosed)
        );
        Ok(())
    }

    #[test]
    fn identity_debug_output_redacts_all_identifiers() -> Result<(), Box<dyn std::error::Error>> {
        let value = identity("synthetic-secret-001")?;
        let debug = format!("{value:?}");
        for secret in [
            "device-synthetic-secret-001",
            "install-synthetic-secret-001",
            "cdid-synthetic-secret-001",
            "open-synthetic-secret-001",
            "client-synthetic-secret-001",
            "egdi-synthetic-secret-001",
        ] {
            assert!(!debug.contains(secret));
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_ttl_and_identity_values() -> Result<(), Box<dyn std::error::Error>> {
        assert!(matches!(
            PlaybackIdentityCache::new(Duration::ZERO),
            Err(PlaybackIdentityError::TtlOutOfRange)
        ));
        assert!(matches!(
            PlaybackIdentityCache::new(MAX_TTL + Duration::from_secs(1)),
            Err(PlaybackIdentityError::TtlOutOfRange)
        ));
        assert!(PlaybackIdentityCache::new(MAX_TTL).is_ok());

        let cache = PlaybackIdentityCache::new(Duration::from_secs(60))?;
        let result = cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
            let mut invalid = identity("invalid")?;
            invalid.cdid.clear();
            Ok(invalid)
        });
        assert_eq!(result, Err(PlaybackIdentityError::InvalidIdentity));
        assert_eq!(cache.cached(Instant::now()), None);
        Ok(())
    }

    #[test]
    fn waiter_cancellation_does_not_abort_shared_refresh() -> Result<(), Box<dyn std::error::Error>>
    {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let refresh_calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let owner_cache = Arc::clone(&cache);
        let owner_calls = Arc::clone(&refresh_calls);
        let owner = thread::spawn(move || {
            owner_cache.get(
                false,
                Instant::now(),
                &CancellationToken::new(),
                |refresh_cancel| {
                    owner_calls.fetch_add(1, Ordering::Relaxed);
                    started_tx
                        .send(())
                        .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                    loop {
                        if refresh_cancel.is_cancelled() {
                            return Err(PlaybackIdentityError::Canceled);
                        }
                        match release_rx.recv_timeout(Duration::from_millis(10)) {
                            Ok(()) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => {
                                return Err(PlaybackIdentityError::RefreshFailed);
                            }
                        }
                    }
                    identity("waiter-shared")
                },
            )
        });
        started_rx.recv()?;

        let flight = lock_unpoisoned(&cache.state)
            .refresh
            .as_ref()
            .cloned()
            .ok_or_else(|| std::io::Error::other("missing identity refresh flight"))?;
        let outcome_guard = lock_unpoisoned(&flight.outcome);
        let waiter_cancel = CancellationToken::new();
        let worker_cancel = waiter_cancel.clone();
        let waiter_cache = Arc::clone(&cache);
        let waiter_calls = Arc::clone(&refresh_calls);
        let (waiter_started_tx, waiter_started_rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            waiter_started_tx
                .send(())
                .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
            waiter_cache.get(false, Instant::now(), &worker_cancel, |_| {
                waiter_calls.fetch_add(1, Ordering::Relaxed);
                identity("unexpected-waiter-refresh")
            })
        });
        waiter_started_rx.recv()?;
        thread::sleep(Duration::from_millis(30));
        waiter_cancel.cancel();
        drop(outcome_guard);

        assert_eq!(
            waiter
                .join()
                .map_err(|_| std::io::Error::other("waiter worker panicked"))?,
            Err(PlaybackIdentityError::Canceled)
        );
        assert!(!flight.cancel.is_cancelled());
        assert_eq!(refresh_calls.load(Ordering::Relaxed), 1);

        release_tx
            .send(())
            .map_err(|_| std::io::Error::other("release shared refresh"))?;
        let owner_result = owner
            .join()
            .map_err(|_| std::io::Error::other("owner worker panicked"))??;
        assert_eq!(owner_result.0.device_id(), "device-waiter-shared");
        assert_eq!(cache.cached(Instant::now()), Some(owner_result));
        Ok(())
    }

    #[test]
    fn late_non_cooperative_refresh_cannot_replace_post_invalidation_generation()
    -> Result<(), Box<dyn std::error::Error>> {
        let cache = Arc::new(PlaybackIdentityCache::new(Duration::from_secs(60))?);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_cache = Arc::clone(&cache);
        let worker = thread::spawn(move || {
            worker_cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
                started_tx
                    .send(())
                    .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                release_rx
                    .recv()
                    .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                // Deliberately ignore cancellation; invalidation must still win.
                identity("stale-provider-result")
            })
        });
        started_rx.recv()?;
        cache.invalidate();
        let replacement = cache.get(false, Instant::now(), &CancellationToken::new(), |_| {
            identity("newer-generation")
        })?;
        assert_eq!(replacement.0.device_id(), "device-newer-generation");
        release_tx
            .send(())
            .map_err(|_| std::io::Error::other("release stale refresh"))?;
        let stale = worker
            .join()
            .map_err(|_| std::io::Error::other("stale worker panicked"))?;
        assert_eq!(stale, Err(PlaybackIdentityError::Invalidated));
        assert_eq!(cache.cached(Instant::now()), Some(replacement));
        Ok(())
    }
}
