//! Bounded playback route orchestration over caller-supplied protocol and transport adapters.
//!
//! The resolver owns route order, retry/fallback policy, request budgets, identity
//! overlays, status classification and redacted diagnostics. Platform clients
//! supply the actual signed-request and network implementations.

use crate::identity::CancellationToken;
use crate::{
    Playback, PlaybackAttempt, PlaybackDiagnostics, PlaybackError, PlaybackFailureKind,
    PlaybackIdentity, PlaybackIdentityCache, PlaybackIdentityError, PlaybackOptions,
    PlaybackResolution, PlaybackRoute, PlaybackSelection, PlaybackSigningMode, RequestBudget,
    build_playback, fallback_codec_variants,
};
use std::collections::BTreeMap;
use std::fmt::{self, Debug, Formatter};
use std::time::Instant;

const MAX_REQUEST_URL_BYTES: usize = 8 * 1024;
const MAX_REQUEST_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_RESPONSE_BODY_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_MAX_RESPONSE_BODY_BYTES: usize = 1024 * 1024;

/// Application profile adapter. A playback identity overlays request-local
/// fields only; implementations must not mutate persisted catalog identity.
pub trait PlaybackProfile: Clone + Send + Sync {
    fn with_playback_identity(&self, identity: &PlaybackIdentity) -> Self;
}

/// A fully built request. The transport contract forbids redirects; credentials,
/// signatures, URLs and bodies must never be included in diagnostic formatting.
#[derive(Clone, Eq, PartialEq)]
pub struct PlaybackRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub signing: PlaybackSigningMode,
    /// The video_tab route signs an explicit empty body while sending a bodyless GET.
    pub signing_body_override: Option<Vec<u8>>,
    /// Transient V103 signing profile; intentionally excluded from Debug output.
    pub(crate) signing_profile: Option<core_model::DeviceProfile>,
    /// Optional per-request deadline override, capped by the transport configuration.
    pub(crate) request_timeout_ms: Option<u64>,
}

impl PlaybackRequest {
    pub fn new(method: &str, url: &str, signing: PlaybackSigningMode) -> Self {
        Self {
            method: method.to_ascii_uppercase(),
            url: url.to_owned(),
            headers: BTreeMap::new(),
            body: Vec::new(),
            signing,
            signing_body_override: None,
            signing_profile: None,
            request_timeout_ms: None,
        }
    }

    fn validate(
        &self,
        expected_method: &str,
        expected_signing: PlaybackSigningMode,
        video_tab: bool,
    ) -> Result<(), PlaybackError> {
        if self.method != expected_method
            || self.signing != expected_signing
            || !valid_https_url(&self.url)
            || self.url.len() > MAX_REQUEST_URL_BYTES
            || self.body.len() > MAX_REQUEST_BODY_BYTES
            || self.request_timeout_ms == Some(0)
            || self.headers.len() > 64
            || self.headers.iter().any(|(name, value)| {
                name.is_empty()
                    || name.len() > 128
                    || value.len() > 16 * 1024
                    || name.chars().any(char::is_control)
                    || value.chars().any(char::is_control)
            })
        {
            return Err(PlaybackError::InvalidArgument);
        }
        if video_tab {
            if !self.body.is_empty()
                || self.signing_body_override.as_ref().map(Vec::is_empty) != Some(true)
            {
                return Err(PlaybackError::InvalidArgument);
            }
        } else if self.signing_body_override.is_some() {
            return Err(PlaybackError::InvalidArgument);
        }
        Ok(())
    }
}

impl Debug for PlaybackRequest {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlaybackRequest")
            .field("method", &self.method)
            .field("url", &"[REDACTED]")
            .field("headers", &"[REDACTED]")
            .field("body_bytes", &self.body.len())
            .field("signing", &self.signing)
            .finish()
    }
}

/// Bounded response returned by the transport. The body is not formatted.
#[derive(Clone, Eq, PartialEq)]
pub struct PlaybackResponse {
    pub status_code: u16,
    pub body: Vec<u8>,
}

impl Debug for PlaybackResponse {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlaybackResponse")
            .field("status_code", &self.status_code)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Pure protocol adapter. Every build method must be deterministic and perform
/// no I/O. The adapter decides whether a 404/405 proves a route is unavailable.
pub trait PlaybackProtocol<P: PlaybackProfile>: Send + Sync {
    fn max_route_attempts(&self, route: PlaybackRoute, profile: &P) -> u8;

    fn build_playback_request(
        &self,
        route: PlaybackRoute,
        episode_id: &str,
        attempt: u8,
        profile: &P,
        now_unix_millis: u64,
    ) -> Result<PlaybackRequest, PlaybackError>;

    fn parse_playback_response(
        &self,
        route: PlaybackRoute,
        status_code: u16,
        body: &[u8],
        episode_id: &str,
    ) -> crate::PlaybackParseOutcome;

    fn build_fallback_request(
        &self,
        route: PlaybackRoute,
        fallback_url: &str,
        profile: &P,
        now_unix_millis: u64,
    ) -> Result<PlaybackRequest, PlaybackError>;

    fn parse_fallback_response(
        &self,
        route: PlaybackRoute,
        status_code: u16,
        body: &[u8],
        episode_id: &str,
    ) -> Result<crate::PlaybackCandidate, PlaybackError>;

    fn is_route_unavailable(&self, route: PlaybackRoute, status_code: u16) -> bool;

    /// This classification is deliberately separate from route-level 404/405.
    /// The default is false unless the protocol has independent evidence.
    fn is_fallback_variant_unavailable(&self, _status_code: u16) -> bool {
        false
    }
}

/// Network boundary. Implementations must never follow redirects and must
/// enforce the supplied response bound before returning the body.
pub trait PlaybackTransport: Send + Sync {
    fn execute(
        &self,
        request: &PlaybackRequest,
        cancellation: &CancellationToken,
        max_response_bytes: usize,
    ) -> Result<PlaybackResponse, PlaybackError>;
}

/// The provider has no direct transport access. All identity exchanges must use
/// the resolver-supplied callback, which shares the playback request budget.
pub trait PlaybackIdentityProvider<P: PlaybackProfile>: Send + Sync {
    fn refresh_playback_identity(
        &self,
        profile: &P,
        now_unix_millis: u64,
        cancellation: &CancellationToken,
        exchange: &mut dyn FnMut(PlaybackRequest) -> Result<PlaybackResponse, PlaybackError>,
    ) -> Result<PlaybackIdentity, PlaybackIdentityError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaybackResolveFailure {
    pub kind: PlaybackFailureKind,
    pub route: Option<PlaybackRoute>,
    pub stage: String,
    pub http_status: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackResolveResult {
    pub resolution: PlaybackResolution,
    pub failure: Option<PlaybackResolveFailure>,
}

struct RouteOutcome {
    candidate: Option<crate::PlaybackCandidate>,
    failure: Option<PlaybackResolveFailure>,
}

struct FallbackOutcome {
    playback: Option<Playback>,
    selection: Option<PlaybackSelection>,
    attempts: Vec<PlaybackAttempt>,
    failure: Option<PlaybackResolveFailure>,
}

struct FallbackResolveContext<'b, P: PlaybackProfile> {
    route: PlaybackRoute,
    fallback_api: &'b str,
    episode_id: &'b str,
    profile: &'b P,
    options: &'b PlaybackOptions,
    now_unix_millis: u64,
    cancellation: &'b CancellationToken,
    remaining: usize,
}

/// Stateless route driver. Request budgets and identity caches are supplied by
/// the owning Core operation so all nested work shares one non-resettable limit.
pub struct PlaybackResolver<'a, P: PlaybackProfile> {
    protocol: &'a dyn PlaybackProtocol<P>,
    transport: &'a dyn PlaybackTransport,
    request_budget: &'a RequestBudget,
    identity_provider: Option<&'a dyn PlaybackIdentityProvider<P>>,
    identity_cache: Option<&'a PlaybackIdentityCache>,
    max_response_bytes: usize,
}

impl<'a, P: PlaybackProfile> PlaybackResolver<'a, P> {
    pub fn new(
        protocol: &'a dyn PlaybackProtocol<P>,
        transport: &'a dyn PlaybackTransport,
        request_budget: &'a RequestBudget,
    ) -> Self {
        Self {
            protocol,
            transport,
            request_budget,
            identity_provider: None,
            identity_cache: None,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
        }
    }

    pub fn with_identity(
        mut self,
        provider: &'a dyn PlaybackIdentityProvider<P>,
        cache: &'a PlaybackIdentityCache,
    ) -> Self {
        self.identity_provider = Some(provider);
        self.identity_cache = Some(cache);
        self
    }

    pub fn with_max_response_bytes(mut self, limit: usize) -> Self {
        self.max_response_bytes = limit;
        self
    }

    pub fn resolve(
        &self,
        catalog_profile: &P,
        episode_id: &str,
        options: &PlaybackOptions,
        now_unix_millis: u64,
        cancellation: &CancellationToken,
    ) -> PlaybackResolveResult {
        let used_at_start = self.request_budget.used();
        let mut result = PlaybackResolveResult {
            resolution: PlaybackResolution {
                playback: None,
                selection: None,
                diagnostics: PlaybackDiagnostics {
                    request_budget: self.request_budget.limit(),
                    capabilities_known: !options.capabilities.supported_codecs.is_empty(),
                    ..PlaybackDiagnostics::default()
                },
            },
            failure: None,
        };

        if cancellation.is_cancelled() {
            self.finish(&mut result, used_at_start);
            result.failure = Some(failure(PlaybackFailureKind::Canceled, None, "preflight", 0));
            return result;
        }
        if episode_id.trim().is_empty()
            || episode_id.len() > 128
            || episode_id.chars().any(char::is_control)
            || options.quality.len() > 32
            || options.quality.chars().any(char::is_control)
            || options.capabilities.supported_codecs.len() > 32
            || options.capabilities.preferred_codecs.len() > 16
            || options
                .capabilities
                .supported_codecs
                .iter()
                .chain(options.capabilities.preferred_codecs.iter())
                .any(|codec| {
                    codec.is_empty() || codec.len() > 64 || codec.chars().any(char::is_control)
                })
            || self.max_response_bytes == 0
            || self.max_response_bytes > MAX_RESPONSE_BODY_BYTES
        {
            self.finish(&mut result, used_at_start);
            result.failure = Some(failure(PlaybackFailureKind::Protocol, None, "preflight", 0));
            return result;
        }
        if self.identity_provider.is_some() != self.identity_cache.is_some() {
            self.finish(&mut result, used_at_start);
            result.failure = Some(failure(
                PlaybackFailureKind::DevicePrecondition,
                None,
                "identity_config",
                0,
            ));
            return result;
        }

        let mut profile = catalog_profile.clone();
        let mut identity_generation = 0_u64;
        if let (Some(provider), Some(cache)) = (self.identity_provider, self.identity_cache) {
            let refreshed = cache.get(false, Instant::now(), cancellation, |refresh_cancel| {
                self.refresh_identity(provider, catalog_profile, &refresh_cancel, now_unix_millis)
            });
            match refreshed {
                Ok((identity, generation)) => {
                    profile = catalog_profile.with_playback_identity(&identity);
                    identity_generation = generation;
                }
                Err(error) => {
                    let kind = identity_error_kind(error);
                    result
                        .resolution
                        .diagnostics
                        .attempts
                        .push(PlaybackAttempt {
                            route: Some(PlaybackRoute::VideoTab),
                            attempt: 0,
                            stage: "identity".to_owned(),
                            failure: Some(kind),
                            http_status: identity_error_http_status(error),
                            fallback: false,
                            variant: 0,
                        });
                    if matches!(
                        kind,
                        PlaybackFailureKind::Canceled
                            | PlaybackFailureKind::Timeout
                            | PlaybackFailureKind::RequestBudget
                            | PlaybackFailureKind::ResponseTooLarge
                    ) {
                        self.finish(&mut result, used_at_start);
                        result.failure = Some(failure(kind, None, "identity", 0));
                        return result;
                    }
                }
            }
        }

        let mut fallback_remaining = fallback_codec_variants().len();
        let mut multi_endpoint_unavailable = false;
        let mut identity_refreshed = false;
        let mut last_failure = failure(PlaybackFailureKind::NoCompatibleStream, None, "resolve", 0);
        let mut selection_failure = None;

        for route in PlaybackRoute::ORDER {
            if cancellation.is_cancelled() {
                last_failure = failure(PlaybackFailureKind::Canceled, Some(route), "route", 0);
                break;
            }
            if route == PlaybackRoute::NoSceneMultiV5 && multi_endpoint_unavailable {
                continue;
            }

            // Reuse a newer concurrently committed identity generation instead
            // of rotating twice after another request already recovered it.
            if let (Some(cache), Some(_provider)) = (self.identity_cache, self.identity_provider) {
                if let Some((identity, generation)) = cache.cached(Instant::now()) {
                    if generation > identity_generation {
                        profile = catalog_profile.with_playback_identity(&identity);
                        identity_generation = generation;
                    }
                }
            }

            let declared = self.protocol.max_route_attempts(route, &profile);
            if declared == 0 {
                continue;
            }
            let is_identity_profile = identity_generation > 0;
            let attempts = if is_identity_profile && route != PlaybackRoute::VideoTab {
                declared.min(1)
            } else {
                declared
            };
            if !valid_route_attempts(route, declared, attempts) {
                last_failure = failure(
                    PlaybackFailureKind::Protocol,
                    Some(route),
                    "attempt_policy",
                    0,
                );
                result.resolution.diagnostics.attempts.push(attempt_record(
                    route,
                    0,
                    "attempt_policy",
                    Some(PlaybackFailureKind::Protocol),
                    0,
                    false,
                    0,
                ));
                break;
            }

            let mut route_outcome = self.resolve_route(
                route,
                attempts,
                episode_id,
                &profile,
                now_unix_millis,
                cancellation,
            );
            result
                .resolution
                .diagnostics
                .attempts
                .append(&mut route_outcome.1);

            if let Some(route_failure) = route_outcome.0.failure.clone() {
                last_failure = route_failure.clone();

                // MiniReel's process-local identity is independent of the
                // persisted catalog profile. Only empty responses and the
                // explicit anonymous-device rejection may rotate it once.
                if identity_generation > 0
                    && !identity_refreshed
                    && matches!(
                        route_failure.kind,
                        PlaybackFailureKind::EmptyResponse | PlaybackFailureKind::DeviceRejected
                    )
                {
                    identity_refreshed = true;
                    if let (Some(provider), Some(cache)) =
                        (self.identity_provider, self.identity_cache)
                    {
                        match cache.refresh_if_generation(
                            identity_generation,
                            Instant::now(),
                            cancellation,
                            |refresh_cancel| {
                                self.refresh_identity(
                                    provider,
                                    catalog_profile,
                                    &refresh_cancel,
                                    now_unix_millis,
                                )
                            },
                        ) {
                            Ok((identity, next_generation))
                                if next_generation > identity_generation =>
                            {
                                profile = catalog_profile.with_playback_identity(&identity);
                                identity_generation = next_generation;
                                result.resolution.diagnostics.attempts.push(attempt_record(
                                    route,
                                    0,
                                    "identity_refresh",
                                    None,
                                    0,
                                    false,
                                    0,
                                ));
                                // Re-evaluate the attempt policy against the refreshed profile.
                                // VideoTab retains the configured two-origin failover; other
                                // identity-profile routes remain bounded to one attempt.
                                let refreshed_declared =
                                    self.protocol.max_route_attempts(route, &profile);
                                let refreshed_attempts = if route != PlaybackRoute::VideoTab {
                                    refreshed_declared.min(1)
                                } else {
                                    refreshed_declared
                                };
                                if !valid_route_attempts(
                                    route,
                                    refreshed_declared,
                                    refreshed_attempts,
                                ) {
                                    last_failure = failure(
                                        PlaybackFailureKind::Protocol,
                                        Some(route),
                                        "attempt_policy",
                                        0,
                                    );
                                    result.resolution.diagnostics.attempts.push(attempt_record(
                                        route,
                                        0,
                                        "attempt_policy",
                                        Some(PlaybackFailureKind::Protocol),
                                        0,
                                        false,
                                        0,
                                    ));
                                    break;
                                }
                                route_outcome = self.resolve_route(
                                    route,
                                    refreshed_attempts,
                                    episode_id,
                                    &profile,
                                    now_unix_millis,
                                    cancellation,
                                );
                                result
                                    .resolution
                                    .diagnostics
                                    .attempts
                                    .append(&mut route_outcome.1);
                            }
                            Ok(_) => {}
                            Err(error) => {
                                let kind = identity_error_kind(error);
                                result.resolution.diagnostics.attempts.push(attempt_record(
                                    route,
                                    0,
                                    "identity_refresh",
                                    Some(kind),
                                    identity_error_http_status(error),
                                    false,
                                    0,
                                ));
                                if matches!(
                                    kind,
                                    PlaybackFailureKind::Canceled
                                        | PlaybackFailureKind::Timeout
                                        | PlaybackFailureKind::RequestBudget
                                        | PlaybackFailureKind::ResponseTooLarge
                                ) {
                                    last_failure =
                                        failure(kind, Some(route), "identity_refresh", 0);
                                    break;
                                }
                            }
                        }
                    }
                }

                let partial_fallback_api = if route_outcome.0.failure.is_some() {
                    route_outcome
                        .0
                        .candidate
                        .as_ref()
                        .map(|candidate| candidate.fallback_api.clone())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let mut partial_fallback_attempted = false;
                if !partial_fallback_api.is_empty() && fallback_remaining > 0 {
                    partial_fallback_attempted = true;
                    result.resolution.diagnostics.fallback_used = true;
                    let fallback = self.resolve_fallback(FallbackResolveContext {
                        route,
                        fallback_api: &partial_fallback_api,
                        episode_id,
                        profile: &profile,
                        options,
                        now_unix_millis,
                        cancellation,
                        remaining: fallback_remaining,
                    });
                    fallback_remaining = fallback_remaining.saturating_sub(fallback.attempts.len());
                    result
                        .resolution
                        .diagnostics
                        .attempts
                        .extend(fallback.attempts);
                    if let (Some(playback), Some(selection)) =
                        (fallback.playback, fallback.selection)
                    {
                        self.complete_success(&mut result, playback, selection, route, true);
                        self.finish(&mut result, used_at_start);
                        return result;
                    }
                    if let Some(fallback_failure) = fallback.failure {
                        last_failure = fallback_failure.clone();
                        if !may_advance(fallback_failure.kind) {
                            break;
                        }
                    }
                }

                if let Some(retry_failure) = route_outcome.0.failure.take() {
                    if !partial_fallback_attempted {
                        last_failure = retry_failure.clone();
                    }
                    if route == PlaybackRoute::MultiV5
                        && retry_failure.kind == PlaybackFailureKind::RouteUnavailable
                    {
                        multi_endpoint_unavailable = true;
                    }
                    if !may_advance(retry_failure.kind) {
                        last_failure = retry_failure;
                        break;
                    }
                    continue;
                }
            }

            let Some(candidate) = route_outcome.0.candidate.take() else {
                continue;
            };
            match build_playback(
                candidate.clone(),
                episode_id,
                (now_unix_millis / 1000) as i64,
            ) {
                Ok(playback) => match playback.select(options) {
                    Ok(selection) => {
                        self.complete_success(&mut result, playback, selection, route, false);
                        self.finish(&mut result, used_at_start);
                        return result;
                    }
                    Err(_) => {
                        let selected_failure = failure(
                            PlaybackFailureKind::NoCompatibleStream,
                            Some(route),
                            "select",
                            0,
                        );
                        if selection_failure.is_none() {
                            selection_failure = Some(selected_failure.clone());
                        }
                        last_failure = selected_failure;
                        result.resolution.diagnostics.attempts.push(attempt_record(
                            route,
                            0,
                            "select",
                            Some(PlaybackFailureKind::NoCompatibleStream),
                            0,
                            false,
                            0,
                        ));
                    }
                },
                Err(_) => {
                    last_failure = failure(
                        PlaybackFailureKind::InvalidResponse,
                        Some(route),
                        "validate",
                        0,
                    );
                    result.resolution.diagnostics.attempts.push(attempt_record(
                        route,
                        0,
                        "validate",
                        Some(PlaybackFailureKind::InvalidResponse),
                        0,
                        false,
                        0,
                    ));
                }
            }

            if !candidate.fallback_api.is_empty() && fallback_remaining > 0 {
                result.resolution.diagnostics.fallback_used = true;
                let fallback = self.resolve_fallback(FallbackResolveContext {
                    route,
                    fallback_api: &candidate.fallback_api,
                    episode_id,
                    profile: &profile,
                    options,
                    now_unix_millis,
                    cancellation,
                    remaining: fallback_remaining,
                });
                fallback_remaining = fallback_remaining.saturating_sub(fallback.attempts.len());
                result
                    .resolution
                    .diagnostics
                    .attempts
                    .extend(fallback.attempts);
                if let (Some(playback), Some(selection)) = (fallback.playback, fallback.selection) {
                    self.complete_success(&mut result, playback, selection, route, true);
                    self.finish(&mut result, used_at_start);
                    return result;
                }
                if let Some(fallback_failure) = fallback.failure {
                    last_failure = fallback_failure.clone();
                    if !may_advance(fallback_failure.kind) {
                        break;
                    }
                }
            }
        }

        self.finish(&mut result, used_at_start);
        result.failure = Some(prefer_selection_failure(last_failure, selection_failure));
        result
    }

    fn resolve_route(
        &self,
        route: PlaybackRoute,
        attempts: u8,
        episode_id: &str,
        profile: &P,
        now_unix_millis: u64,
        cancellation: &CancellationToken,
    ) -> (RouteOutcome, Vec<PlaybackAttempt>) {
        let mut diagnostics = Vec::with_capacity(attempts as usize);
        for attempt in 1..=attempts {
            if cancellation.is_cancelled() {
                diagnostics.push(attempt_record(
                    route,
                    attempt,
                    "request",
                    Some(PlaybackFailureKind::Canceled),
                    0,
                    false,
                    0,
                ));
                return (
                    RouteOutcome {
                        candidate: None,
                        failure: Some(failure(
                            PlaybackFailureKind::Canceled,
                            Some(route),
                            "request",
                            0,
                        )),
                    },
                    diagnostics,
                );
            }

            let request = match self.protocol.build_playback_request(
                route,
                episode_id,
                attempt,
                profile,
                now_unix_millis,
            ) {
                Ok(request) => request,
                Err(error) => {
                    let kind = error_kind(error, "build");
                    diagnostics.push(attempt_record(
                        route,
                        attempt,
                        "build",
                        Some(kind),
                        0,
                        false,
                        0,
                    ));
                    return (
                        RouteOutcome {
                            candidate: None,
                            failure: Some(failure(kind, Some(route), "build", 0)),
                        },
                        diagnostics,
                    );
                }
            };
            let (method, signing, video_tab) = route_request_policy(route);
            if request.validate(method, signing, video_tab).is_err() {
                diagnostics.push(attempt_record(
                    route,
                    attempt,
                    "build",
                    Some(PlaybackFailureKind::Protocol),
                    0,
                    false,
                    0,
                ));
                return (
                    RouteOutcome {
                        candidate: None,
                        failure: Some(failure(
                            PlaybackFailureKind::Protocol,
                            Some(route),
                            "build",
                            0,
                        )),
                    },
                    diagnostics,
                );
            }

            let response = match self.execute(&request, cancellation) {
                Ok(response) => response,
                Err(error) => {
                    let kind = error_kind(error, "request");
                    diagnostics.push(attempt_record(
                        route,
                        attempt,
                        "request",
                        Some(kind),
                        0,
                        false,
                        0,
                    ));
                    if route == PlaybackRoute::VideoTab
                        && attempt < attempts
                        && matches!(
                            kind,
                            PlaybackFailureKind::Transport | PlaybackFailureKind::Timeout
                        )
                    {
                        continue;
                    }
                    return (
                        RouteOutcome {
                            candidate: None,
                            failure: Some(failure(kind, Some(route), "request", 0)),
                        },
                        diagnostics,
                    );
                }
            };

            if !(200..300).contains(&response.status_code) {
                let kind = status_kind(
                    response.status_code,
                    self.protocol
                        .is_route_unavailable(route, response.status_code),
                );
                diagnostics.push(attempt_record(
                    route,
                    attempt,
                    "response",
                    Some(kind),
                    response.status_code,
                    false,
                    0,
                ));
                if route == PlaybackRoute::VideoTab
                    && attempt < attempts
                    && matches!(
                        kind,
                        PlaybackFailureKind::RouteUnavailable
                            | PlaybackFailureKind::Transport
                            | PlaybackFailureKind::Timeout
                    )
                {
                    continue;
                }
                return (
                    RouteOutcome {
                        candidate: None,
                        failure: Some(failure(kind, Some(route), "response", response.status_code)),
                    },
                    diagnostics,
                );
            }

            if response.body.iter().all(u8::is_ascii_whitespace) {
                diagnostics.push(attempt_record(
                    route,
                    attempt,
                    "response",
                    Some(PlaybackFailureKind::EmptyResponse),
                    response.status_code,
                    false,
                    0,
                ));
                if attempt < attempts && route != PlaybackRoute::Legacy {
                    continue;
                }
                return (
                    RouteOutcome {
                        candidate: None,
                        failure: Some(failure(
                            PlaybackFailureKind::EmptyResponse,
                            Some(route),
                            "response",
                            response.status_code,
                        )),
                    },
                    diagnostics,
                );
            }

            let parsed = self.protocol.parse_playback_response(
                route,
                response.status_code,
                &response.body,
                episode_id,
            );
            match (parsed.candidate, parsed.error) {
                (Some(candidate), None) => {
                    diagnostics.push(attempt_record(
                        route,
                        attempt,
                        "parsed",
                        None,
                        response.status_code,
                        false,
                        0,
                    ));
                    return (
                        RouteOutcome {
                            candidate: Some(candidate),
                            failure: None,
                        },
                        diagnostics,
                    );
                }
                (candidate, Some(error)) => {
                    let kind = error_kind(error, "parse");
                    diagnostics.push(attempt_record(
                        route,
                        attempt,
                        "parse",
                        Some(kind),
                        response.status_code,
                        false,
                        0,
                    ));
                    return (
                        RouteOutcome {
                            candidate,
                            failure: Some(failure(
                                kind,
                                Some(route),
                                "parse",
                                response.status_code,
                            )),
                        },
                        diagnostics,
                    );
                }
                (None, None) => {
                    diagnostics.push(attempt_record(
                        route,
                        attempt,
                        "parse",
                        Some(PlaybackFailureKind::Protocol),
                        response.status_code,
                        false,
                        0,
                    ));
                    return (
                        RouteOutcome {
                            candidate: None,
                            failure: Some(failure(
                                PlaybackFailureKind::Protocol,
                                Some(route),
                                "parse",
                                response.status_code,
                            )),
                        },
                        diagnostics,
                    );
                }
            }
        }

        (
            RouteOutcome {
                candidate: None,
                failure: Some(failure(
                    PlaybackFailureKind::EmptyResponse,
                    Some(route),
                    "attempts_exhausted",
                    0,
                )),
            },
            diagnostics,
        )
    }

    fn resolve_fallback(&self, context: FallbackResolveContext<'_, P>) -> FallbackOutcome {
        let FallbackResolveContext {
            route,
            fallback_api,
            episode_id,
            profile,
            options,
            now_unix_millis,
            cancellation,
            remaining,
        } = context;
        let mut outcome = FallbackOutcome {
            playback: None,
            selection: None,
            attempts: Vec::new(),
            failure: None,
        };
        if !valid_fallback_api(fallback_api) {
            outcome.failure = Some(failure(
                PlaybackFailureKind::InvalidResponse,
                Some(route),
                "fallback_url",
                0,
            ));
            return outcome;
        }

        let variants = fallback_codec_variants();
        for (index, variant) in variants.iter().take(remaining).enumerate() {
            if cancellation.is_cancelled() {
                outcome.failure = Some(failure(
                    PlaybackFailureKind::Canceled,
                    Some(route),
                    "fallback",
                    0,
                ));
                break;
            }
            let fallback_url = match fallback_url(fallback_api, variant) {
                Ok(value) => value,
                Err(_) => {
                    outcome.attempts.push(attempt_record(
                        route,
                        0,
                        "fallback_url",
                        Some(PlaybackFailureKind::InvalidResponse),
                        0,
                        true,
                        (index + 1) as u8,
                    ));
                    outcome.failure = Some(failure(
                        PlaybackFailureKind::InvalidResponse,
                        Some(route),
                        "fallback_url",
                        0,
                    ));
                    break;
                }
            };
            let request = match self.protocol.build_fallback_request(
                route,
                &fallback_url,
                profile,
                now_unix_millis,
            ) {
                Ok(request) => request,
                Err(error) => {
                    let kind = error_kind(error, "fallback_build");
                    outcome.attempts.push(attempt_record(
                        route,
                        0,
                        "fallback_build",
                        Some(kind),
                        0,
                        true,
                        (index + 1) as u8,
                    ));
                    outcome.failure = Some(failure(kind, Some(route), "fallback_build", 0));
                    break;
                }
            };
            if request
                .validate("GET", PlaybackSigningMode::PreSigned, false)
                .is_err()
            {
                outcome.attempts.push(attempt_record(
                    route,
                    0,
                    "fallback_build",
                    Some(PlaybackFailureKind::Protocol),
                    0,
                    true,
                    (index + 1) as u8,
                ));
                outcome.failure = Some(failure(
                    PlaybackFailureKind::Protocol,
                    Some(route),
                    "fallback_build",
                    0,
                ));
                break;
            }

            let response = match self.execute(&request, cancellation) {
                Ok(response) => response,
                Err(error) => {
                    let kind = error_kind(error, "fallback_request");
                    outcome.attempts.push(attempt_record(
                        route,
                        0,
                        "fallback_request",
                        Some(kind),
                        0,
                        true,
                        (index + 1) as u8,
                    ));
                    outcome.failure = Some(failure(kind, Some(route), "fallback_request", 0));
                    if !may_advance(kind) {
                        break;
                    }
                    continue;
                }
            };

            if !(200..300).contains(&response.status_code) {
                let route_unavailable = (response.status_code == 404
                    || response.status_code == 405)
                    && self
                        .protocol
                        .is_fallback_variant_unavailable(response.status_code);
                let kind = status_kind(response.status_code, route_unavailable);
                outcome.attempts.push(attempt_record(
                    route,
                    0,
                    "fallback_response",
                    Some(kind),
                    response.status_code,
                    true,
                    (index + 1) as u8,
                ));
                outcome.failure = Some(failure(
                    kind,
                    Some(route),
                    "fallback_response",
                    response.status_code,
                ));
                if !may_advance(kind) {
                    break;
                }
                continue;
            }

            if response.body.iter().all(u8::is_ascii_whitespace) {
                outcome.attempts.push(attempt_record(
                    route,
                    0,
                    "fallback_parse",
                    Some(PlaybackFailureKind::EmptyResponse),
                    response.status_code,
                    true,
                    (index + 1) as u8,
                ));
                outcome.failure = Some(failure(
                    PlaybackFailureKind::EmptyResponse,
                    Some(route),
                    "fallback_parse",
                    response.status_code,
                ));
                continue;
            }

            let candidate = match self.protocol.parse_fallback_response(
                route,
                response.status_code,
                &response.body,
                episode_id,
            ) {
                Ok(candidate) => candidate,
                Err(error) => {
                    let kind = error_kind(error, "fallback_parse");
                    outcome.attempts.push(attempt_record(
                        route,
                        0,
                        "fallback_parse",
                        Some(kind),
                        response.status_code,
                        true,
                        (index + 1) as u8,
                    ));
                    outcome.failure = Some(failure(
                        kind,
                        Some(route),
                        "fallback_parse",
                        response.status_code,
                    ));
                    if !may_advance(kind) {
                        break;
                    }
                    continue;
                }
            };

            match build_playback(candidate, episode_id, (now_unix_millis / 1000) as i64) {
                Ok(playback) => match playback.select(options) {
                    Ok(selection) => {
                        outcome.attempts.push(attempt_record(
                            route,
                            0,
                            "fallback_complete",
                            None,
                            response.status_code,
                            true,
                            (index + 1) as u8,
                        ));
                        outcome.playback = Some(playback);
                        outcome.selection = Some(selection);
                        outcome.failure = None;
                        return outcome;
                    }
                    Err(_) => {
                        outcome.attempts.push(attempt_record(
                            route,
                            0,
                            "fallback_select",
                            Some(PlaybackFailureKind::NoCompatibleStream),
                            response.status_code,
                            true,
                            (index + 1) as u8,
                        ));
                        outcome.failure = Some(failure(
                            PlaybackFailureKind::NoCompatibleStream,
                            Some(route),
                            "fallback_select",
                            response.status_code,
                        ));
                    }
                },
                Err(_) => {
                    outcome.attempts.push(attempt_record(
                        route,
                        0,
                        "fallback_validate",
                        Some(PlaybackFailureKind::InvalidResponse),
                        response.status_code,
                        true,
                        (index + 1) as u8,
                    ));
                    outcome.failure = Some(failure(
                        PlaybackFailureKind::InvalidResponse,
                        Some(route),
                        "fallback_validate",
                        response.status_code,
                    ));
                }
            }
        }
        outcome
    }

    fn refresh_identity(
        &self,
        provider: &dyn PlaybackIdentityProvider<P>,
        profile: &P,
        cancellation: &CancellationToken,
        _now_unix_millis: u64,
    ) -> Result<PlaybackIdentity, PlaybackIdentityError> {
        let mut exchange = |request: PlaybackRequest| {
            if !matches!(request.method.as_str(), "GET" | "POST")
                || !valid_https_url(&request.url)
                || request.signing != PlaybackSigningMode::PreSigned
                || (request.method == "GET" && !request.body.is_empty())
                || request.body.len() > MAX_REQUEST_BODY_BYTES
            {
                return Err(PlaybackError::InvalidArgument);
            }
            self.execute(&request, cancellation)
        };
        provider.refresh_playback_identity(profile, _now_unix_millis, cancellation, &mut exchange)
    }

    fn execute(
        &self,
        request: &PlaybackRequest,
        cancellation: &CancellationToken,
    ) -> Result<PlaybackResponse, PlaybackError> {
        if cancellation.is_cancelled() {
            return Err(PlaybackError::Canceled);
        }
        self.request_budget.consume()?;
        let response = self.transport.execute(
            request,
            cancellation,
            self.max_response_bytes.min(MAX_RESPONSE_BODY_BYTES),
        )?;
        if response.body.len() > self.max_response_bytes.min(MAX_RESPONSE_BODY_BYTES) {
            return Err(PlaybackError::ResponseTooLarge);
        }
        if cancellation.is_cancelled() {
            return Err(PlaybackError::Canceled);
        }
        Ok(response)
    }

    fn complete_success(
        &self,
        result: &mut PlaybackResolveResult,
        playback: Playback,
        selection: PlaybackSelection,
        route: PlaybackRoute,
        fallback: bool,
    ) {
        result.resolution.diagnostics.selected_route = Some(route);
        result.resolution.diagnostics.selected_definition = selection.stream.definition.clone();
        result.resolution.diagnostics.selected_codec = selection.stream.codec.clone();
        result.resolution.diagnostics.fallback_used |= fallback;
        result
            .resolution
            .diagnostics
            .attempts
            .push(attempt_record(route, 0, "complete", None, 0, fallback, 0));
        result.resolution.playback = Some(playback);
        result.resolution.selection = Some(selection);
        result.failure = None;
    }

    fn finish(&self, result: &mut PlaybackResolveResult, used_at_start: u32) {
        result.resolution.diagnostics.requests =
            self.request_budget.used().saturating_sub(used_at_start);
        result.resolution.diagnostics.request_budget = self.request_budget.limit();
    }
}

fn valid_route_attempts(route: PlaybackRoute, declared: u8, used: u8) -> bool {
    match route {
        PlaybackRoute::SingleV5 => {
            (declared == 2 || declared == 3) && (1..=declared).contains(&used)
        }
        PlaybackRoute::MultiV5 => declared == 2 && (used == 1 || used == 2),
        PlaybackRoute::VideoTab => used == 1 || used == 2,
        PlaybackRoute::DynamicV5 | PlaybackRoute::NoSceneMultiV5 | PlaybackRoute::Legacy => {
            declared == 1 && used == 1
        }
    }
}

fn route_request_policy(route: PlaybackRoute) -> (&'static str, PlaybackSigningMode, bool) {
    match route {
        PlaybackRoute::VideoTab => ("GET", PlaybackSigningMode::V5, true),
        PlaybackRoute::Legacy => ("POST", PlaybackSigningMode::PreSigned, false),
        PlaybackRoute::SingleV5
        | PlaybackRoute::DynamicV5
        | PlaybackRoute::MultiV5
        | PlaybackRoute::NoSceneMultiV5 => ("POST", PlaybackSigningMode::V5, false),
    }
}

fn valid_https_url(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_REQUEST_URL_BYTES || !raw.starts_with("https://") {
        return false;
    }
    let remainder = &raw[8..];
    let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty()
        && !authority.contains('@')
        && !raw.contains('#')
        && !authority.chars().any(char::is_control)
}

fn valid_fallback_api(raw: &str) -> bool {
    if !valid_https_url(raw) || raw.len() > 4096 {
        return false;
    }
    let remainder = &raw[8..];
    let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    host == "fqnovel.com"
        || host.ends_with(".fqnovel.com")
        || host == "snssdk.com"
        || host.ends_with(".snssdk.com")
        || host == "bytedanceapi.com"
        || host.ends_with(".bytedanceapi.com")
        || host == "bytevcloudapi.com"
        || host.ends_with(".bytevcloudapi.com")
        || host == "toutiaoapi.com"
        || host.ends_with(".toutiaoapi.com")
        || host == "fanqienovel.com"
        || host.ends_with(".fanqienovel.com")
}

fn fallback_url(raw: &str, variant: &str) -> Result<String, PlaybackError> {
    const ALLOWED: [&str; 5] = [
        "codec_type=1&force_codec=h264",
        "codec_type=1",
        "codec_type=3",
        "codec_type=0&force_codec=h264",
        "",
    ];
    if !valid_fallback_api(raw) || !ALLOWED.contains(&variant) {
        return Err(PlaybackError::InvalidArgument);
    }
    if variant.is_empty() {
        return Ok(raw.to_owned());
    }
    let (base, query) = match raw.split_once('?') {
        Some((base, query)) => (base, query),
        None => (raw, ""),
    };
    let mut parts = Vec::new();
    for part in query.split('&').filter(|part| !part.is_empty()) {
        let key = part.split('=').next().unwrap_or_default();
        let decoded = decode_query_key(key).unwrap_or_else(|| key.to_owned());
        if decoded != "codec_type" && decoded != "force_codec" {
            parts.push(part.to_owned());
        }
    }
    parts.extend(variant.split('&').map(str::to_owned));
    if parts.is_empty() {
        Ok(base.to_owned())
    } else {
        Ok(format!("{base}?{}", parts.join("&")))
    }
}

fn decode_query_key(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[index + 1])?;
            let low = hex_value(bytes[index + 2])?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_value(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn status_kind(status: u16, route_unavailable: bool) -> PlaybackFailureKind {
    match status {
        401 | 403 => PlaybackFailureKind::Authentication,
        404 | 405 if route_unavailable => PlaybackFailureKind::RouteUnavailable,
        429 => PlaybackFailureKind::RateLimited,
        500..=599 => PlaybackFailureKind::Server,
        _ => PlaybackFailureKind::HttpStatus,
    }
}

fn error_kind(error: PlaybackError, stage: &str) -> PlaybackFailureKind {
    match error {
        PlaybackError::Canceled => PlaybackFailureKind::Canceled,
        PlaybackError::Timeout => PlaybackFailureKind::Timeout,
        PlaybackError::RequestBudgetExceeded => PlaybackFailureKind::RequestBudget,
        PlaybackError::ResponseTooLarge => PlaybackFailureKind::ResponseTooLarge,
        PlaybackError::Signature => PlaybackFailureKind::Signature,
        PlaybackError::ConcurrencyLimit => PlaybackFailureKind::ConcurrencyLimit,
        PlaybackError::RedirectRejected => PlaybackFailureKind::Transport,
        PlaybackError::DeviceRejected => PlaybackFailureKind::DeviceRejected,
        PlaybackError::NoCompatibleStream => PlaybackFailureKind::NoCompatibleStream,
        PlaybackError::InvalidResponse | PlaybackError::InvalidKeyMaterial
            if stage.contains("parse") || stage.contains("validate") =>
        {
            PlaybackFailureKind::InvalidResponse
        }
        PlaybackError::Transport => PlaybackFailureKind::Transport,
        _ => PlaybackFailureKind::Protocol,
    }
}

fn identity_error_kind(error: PlaybackIdentityError) -> PlaybackFailureKind {
    match error {
        PlaybackIdentityError::Canceled => PlaybackFailureKind::Canceled,
        PlaybackIdentityError::CacheClosed | PlaybackIdentityError::Invalidated => {
            PlaybackFailureKind::DevicePrecondition
        }
        PlaybackIdentityError::InvalidArgument
        | PlaybackIdentityError::InvalidIdentity
        | PlaybackIdentityError::TtlOutOfRange
        | PlaybackIdentityError::RefreshFailed => PlaybackFailureKind::DevicePrecondition,
        PlaybackIdentityError::EmptyResponse => PlaybackFailureKind::EmptyResponse,
        PlaybackIdentityError::InvalidResponse => PlaybackFailureKind::InvalidResponse,
        PlaybackIdentityError::DeviceRejected => PlaybackFailureKind::DeviceRejected,
        PlaybackIdentityError::RequestBudgetExceeded => PlaybackFailureKind::RequestBudget,
        PlaybackIdentityError::ResponseTooLarge => PlaybackFailureKind::ResponseTooLarge,
        PlaybackIdentityError::Timeout => PlaybackFailureKind::Timeout,
        PlaybackIdentityError::HttpStatus(status) => status_kind(status, false),
    }
}

fn identity_error_http_status(error: PlaybackIdentityError) -> u16 {
    match error {
        PlaybackIdentityError::HttpStatus(status) => status,
        _ => 0,
    }
}

fn may_advance(kind: PlaybackFailureKind) -> bool {
    matches!(
        kind,
        PlaybackFailureKind::RouteUnavailable
            | PlaybackFailureKind::EmptyResponse
            | PlaybackFailureKind::InvalidResponse
            | PlaybackFailureKind::NoCompatibleStream
    )
}

fn failure(
    kind: PlaybackFailureKind,
    route: Option<PlaybackRoute>,
    stage: &str,
    http_status: u16,
) -> PlaybackResolveFailure {
    PlaybackResolveFailure {
        kind,
        route,
        stage: stage.to_owned(),
        http_status,
    }
}

fn prefer_selection_failure(
    last_failure: PlaybackResolveFailure,
    selection_failure: Option<PlaybackResolveFailure>,
) -> PlaybackResolveFailure {
    match selection_failure {
        Some(selected)
            if last_failure.kind == PlaybackFailureKind::Signature
                && selected.kind == PlaybackFailureKind::NoCompatibleStream =>
        {
            selected
        }
        _ => last_failure,
    }
}

fn attempt_record(
    route: PlaybackRoute,
    attempt: u8,
    stage: &str,
    kind: Option<PlaybackFailureKind>,
    http_status: u16,
    fallback: bool,
    variant: u8,
) -> PlaybackAttempt {
    PlaybackAttempt {
        route: Some(route),
        attempt,
        stage: stage.to_owned(),
        failure: kind,
        http_status,
        fallback,
        variant,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PlaybackIdentityProvider, PlaybackProfile, PlaybackProtocol, PlaybackRequest,
        PlaybackResolveResult, PlaybackResolver, PlaybackResponse, PlaybackTransport,
    };
    use crate::identity::{CancellationToken, PlaybackIdentityError};
    use crate::{
        PlaybackCandidate, PlaybackCapabilities, PlaybackError, PlaybackIdentity, PlaybackOptions,
        PlaybackRoute, PlaybackSigningMode, PlaybackStreamCandidate, RequestBudget,
    };
    use std::sync::Mutex;
    use std::time::Instant;

    #[derive(Clone, Default)]
    struct Profile {
        identity: Option<PlaybackIdentity>,
    }

    impl PlaybackProfile for Profile {
        fn with_playback_identity(&self, identity: &PlaybackIdentity) -> Self {
            Self {
                identity: Some(identity.clone()),
            }
        }
    }

    struct FakeProtocol;

    impl PlaybackProtocol<Profile> for FakeProtocol {
        fn max_route_attempts(&self, route: PlaybackRoute, _profile: &Profile) -> u8 {
            match route {
                PlaybackRoute::VideoTab => 1,
                PlaybackRoute::SingleV5 | PlaybackRoute::MultiV5 => 2,
                PlaybackRoute::DynamicV5 | PlaybackRoute::Legacy => 1,
                PlaybackRoute::NoSceneMultiV5 => 0,
            }
        }

        fn build_playback_request(
            &self,
            route: PlaybackRoute,
            _episode_id: &str,
            _attempt: u8,
            _profile: &Profile,
            _now_unix_millis: u64,
        ) -> Result<PlaybackRequest, PlaybackError> {
            let (method, signing) = match route {
                PlaybackRoute::VideoTab => ("GET", PlaybackSigningMode::V5),
                PlaybackRoute::Legacy => ("POST", PlaybackSigningMode::PreSigned),
                _ => ("POST", PlaybackSigningMode::V5),
            };
            let mut request = PlaybackRequest::new(method, "https://api.invalid/playback", signing);
            if route == PlaybackRoute::VideoTab {
                request.signing_body_override = Some(Vec::new());
            }
            Ok(request)
        }

        fn parse_playback_response(
            &self,
            _route: PlaybackRoute,
            _status_code: u16,
            body: &[u8],
            episode_id: &str,
        ) -> crate::PlaybackParseOutcome {
            if body == b"device-rejected" {
                return crate::PlaybackParseOutcome::failure(PlaybackError::DeviceRejected, None);
            }
            if body == b"invalid" {
                return crate::PlaybackParseOutcome::failure(PlaybackError::InvalidResponse, None);
            }
            if body == b"invalid-with-fallback" {
                return crate::PlaybackParseOutcome::failure(
                    PlaybackError::InvalidResponse,
                    Some(PlaybackCandidate {
                        fallback_api: "https://api.fqnovel.com/fallback?token=synthetic".to_owned(),
                        ..PlaybackCandidate::default()
                    }),
                );
            }
            let codec = if body == b"hevc" { "hevc" } else { "h264" };
            crate::PlaybackParseOutcome::success(PlaybackCandidate {
                episode_id: episode_id.to_owned(),
                fallback_api: if codec == "hevc" {
                    "https://api.fqnovel.com/fallback?token=synthetic".to_owned()
                } else {
                    String::new()
                },
                streams: vec![PlaybackStreamCandidate {
                    definition: "720p".to_owned(),
                    quality: "720p".to_owned(),
                    codec: codec.to_owned(),
                    width: 1280,
                    height: 720,
                    url: "https://media.invalid/video.mp4".to_owned(),
                    ..PlaybackStreamCandidate::default()
                }],
                ..PlaybackCandidate::default()
            })
        }

        fn build_fallback_request(
            &self,
            _route: PlaybackRoute,
            fallback_url: &str,
            _profile: &Profile,
            _now_unix_millis: u64,
        ) -> Result<PlaybackRequest, PlaybackError> {
            Ok(PlaybackRequest::new(
                "GET",
                fallback_url,
                PlaybackSigningMode::PreSigned,
            ))
        }

        fn parse_fallback_response(
            &self,
            route: PlaybackRoute,
            status_code: u16,
            body: &[u8],
            episode_id: &str,
        ) -> Result<PlaybackCandidate, PlaybackError> {
            let parsed = self.parse_playback_response(route, status_code, body, episode_id);
            match (parsed.candidate, parsed.error) {
                (Some(candidate), None) => Ok(candidate),
                (_, Some(error)) => Err(error),
                (None, None) => Err(PlaybackError::InvalidResponse),
            }
        }

        fn is_route_unavailable(&self, _route: PlaybackRoute, status_code: u16) -> bool {
            status_code == 404 || status_code == 405
        }

        fn is_fallback_variant_unavailable(&self, status_code: u16) -> bool {
            status_code == 404 || status_code == 405
        }
    }

    struct FakeTransport {
        responses: Mutex<Vec<PlaybackResponse>>,
    }

    impl FakeTransport {
        fn new(statuses: Vec<u16>) -> Self {
            Self::with_responses(
                statuses
                    .into_iter()
                    .map(|status_code| PlaybackResponse {
                        status_code,
                        body: if (200..300).contains(&status_code) {
                            br#"{"fixture":"synthetic"}"#.to_vec()
                        } else {
                            Vec::new()
                        },
                    })
                    .collect(),
            )
        }

        fn with_responses(responses: Vec<PlaybackResponse>) -> Self {
            Self {
                responses: Mutex::new(responses),
            }
        }
    }

    impl PlaybackTransport for FakeTransport {
        fn execute(
            &self,
            _request: &PlaybackRequest,
            cancellation: &CancellationToken,
            max_response_bytes: usize,
        ) -> Result<PlaybackResponse, PlaybackError> {
            if cancellation.is_cancelled() {
                return Err(PlaybackError::Canceled);
            }
            let mut responses = self
                .responses
                .lock()
                .map_err(|_| PlaybackError::Transport)?;
            if responses.is_empty() {
                return Err(PlaybackError::Transport);
            }
            let response = responses.remove(0);
            if response.body.len() > max_response_bytes {
                return Err(PlaybackError::ResponseTooLarge);
            }
            Ok(response)
        }
    }

    #[test]
    fn route_order_advances_only_on_positive_unavailability_evidence()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::new(vec![404, 200]);
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let result: PlaybackResolveResult = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &PlaybackOptions {
                quality: "720p".to_owned(),
                capabilities: PlaybackCapabilities::default(),
            },
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::SingleV5)
        );
        assert_eq!(result.resolution.diagnostics.requests, 2);
        assert_eq!(
            result.resolution.diagnostics.attempts[0].route,
            Some(PlaybackRoute::VideoTab)
        );
        assert_eq!(
            result.resolution.diagnostics.attempts[1].route,
            Some(PlaybackRoute::SingleV5)
        );
        Ok(())
    }

    #[test]
    fn partial_candidate_fallback_runs_after_primary_parse_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 200,
                body: b"invalid-with-fallback".to_vec(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"fallback".to_vec(),
            },
        ]);
        let budget = RequestBudget::new(4)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-fallback",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::VideoTab)
        );
        assert!(result.resolution.diagnostics.fallback_used);
        assert_eq!(result.resolution.diagnostics.requests, 2);
        assert!(result.resolution.playback.is_some());
        Ok(())
    }

    #[test]
    fn route_404_without_adapter_evidence_is_terminal() -> Result<(), Box<dyn std::error::Error>> {
        struct ConservativeProtocol(FakeProtocol);
        impl PlaybackProtocol<Profile> for ConservativeProtocol {
            fn max_route_attempts(&self, route: PlaybackRoute, profile: &Profile) -> u8 {
                self.0.max_route_attempts(route, profile)
            }
            fn build_playback_request(
                &self,
                route: PlaybackRoute,
                episode_id: &str,
                attempt: u8,
                profile: &Profile,
                now: u64,
            ) -> Result<PlaybackRequest, PlaybackError> {
                self.0
                    .build_playback_request(route, episode_id, attempt, profile, now)
            }
            fn parse_playback_response(
                &self,
                route: PlaybackRoute,
                status: u16,
                body: &[u8],
                episode: &str,
            ) -> crate::PlaybackParseOutcome {
                self.0.parse_playback_response(route, status, body, episode)
            }
            fn build_fallback_request(
                &self,
                route: PlaybackRoute,
                url: &str,
                profile: &Profile,
                now: u64,
            ) -> Result<PlaybackRequest, PlaybackError> {
                self.0.build_fallback_request(route, url, profile, now)
            }
            fn parse_fallback_response(
                &self,
                route: PlaybackRoute,
                status: u16,
                body: &[u8],
                episode: &str,
            ) -> Result<PlaybackCandidate, PlaybackError> {
                self.0.parse_fallback_response(route, status, body, episode)
            }
            fn is_route_unavailable(&self, _route: PlaybackRoute, _status: u16) -> bool {
                false
            }
        }

        let protocol = ConservativeProtocol(FakeProtocol);
        let transport = FakeTransport::new(vec![404]);
        let budget = RequestBudget::new(4)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert_eq!(
            result.failure.as_ref().map(|item| item.kind),
            Some(crate::PlaybackFailureKind::HttpStatus)
        );
        assert_eq!(result.resolution.diagnostics.requests, 1);
        Ok(())
    }

    #[test]
    fn fallback_query_preserves_signed_components_and_replaces_only_codec_selectors()
    -> Result<(), Box<dyn std::error::Error>> {
        let url = super::fallback_url(
            "https://api.fqnovel.com/playback?token=a%2Fb&%63odec_type=2&ts=9#blocked",
            "codec_type=1&force_codec=h264",
        );
        assert!(url.is_err());
        let url = super::fallback_url(
            "https://api.fqnovel.com/playback?token=a%2Fb&%63odec_type=2&ts=9",
            "codec_type=1&force_codec=h264",
        )?;
        assert_eq!(
            url,
            "https://api.fqnovel.com/playback?token=a%2Fb&ts=9&codec_type=1&force_codec=h264"
        );
        Ok(())
    }

    struct FakeIdentityProvider;

    impl PlaybackIdentityProvider<Profile> for FakeIdentityProvider {
        fn refresh_playback_identity(
            &self,
            _profile: &Profile,
            _now_unix_millis: u64,
            _cancellation: &CancellationToken,
            _exchange: &mut dyn FnMut(PlaybackRequest) -> Result<PlaybackResponse, PlaybackError>,
        ) -> Result<PlaybackIdentity, PlaybackIdentityError> {
            PlaybackIdentity::new(
                "device-synthetic",
                "install-synthetic",
                "cdid-synthetic",
                "open-synthetic",
                "client-synthetic",
                "egdi-synthetic",
            )
        }
    }

    struct CountingIdentityProvider {
        calls: std::sync::atomic::AtomicUsize,
        exchange_identity: bool,
    }

    impl PlaybackIdentityProvider<Profile> for CountingIdentityProvider {
        fn refresh_playback_identity(
            &self,
            _profile: &Profile,
            _now_unix_millis: u64,
            _cancellation: &CancellationToken,
            exchange: &mut dyn FnMut(PlaybackRequest) -> Result<PlaybackResponse, PlaybackError>,
        ) -> Result<PlaybackIdentity, PlaybackIdentityError> {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.exchange_identity {
                let request = PlaybackRequest::new(
                    "POST",
                    "https://api.invalid/identity",
                    PlaybackSigningMode::PreSigned,
                );
                let response =
                    exchange(request).map_err(|_| PlaybackIdentityError::RefreshFailed)?;
                if !(200..300).contains(&response.status_code) {
                    return Err(PlaybackIdentityError::RefreshFailed);
                }
            }
            PlaybackIdentity::new(
                "device-counted",
                "install-counted",
                "cdid-counted",
                "open-counted",
                "client-counted",
                "egdi-counted",
            )
        }
    }

    #[test]
    fn playback_identity_is_overlaid_without_mutating_catalog_profile()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::new(vec![404, 200]);
        let budget = RequestBudget::new(8)?;
        let cache = crate::PlaybackIdentityCache::new(std::time::Duration::from_secs(60))?;
        let provider = FakeIdentityProvider;
        let resolver =
            PlaybackResolver::new(&protocol, &transport, &budget).with_identity(&provider, &cache);
        let profile = Profile::default();
        let result = resolver.resolve(
            &profile,
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert!(profile.identity.is_none());
        assert!(cache.cached(Instant::now()).is_some());
        Ok(())
    }

    #[test]
    fn authentication_rate_limit_and_server_errors_do_not_downgrade_routes()
    -> Result<(), Box<dyn std::error::Error>> {
        for (status, expected) in [
            (401, crate::PlaybackFailureKind::Authentication),
            (403, crate::PlaybackFailureKind::Authentication),
            (429, crate::PlaybackFailureKind::RateLimited),
            (500, crate::PlaybackFailureKind::Server),
            (503, crate::PlaybackFailureKind::Server),
        ] {
            let protocol = FakeProtocol;
            let transport = FakeTransport::new(vec![status, 200]);
            let budget = RequestBudget::new(8)?;
            let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
            let result = resolver.resolve(
                &Profile::default(),
                "episode-m4-001",
                &PlaybackOptions::default(),
                1_800_000_000_000,
                &CancellationToken::new(),
            );
            assert_eq!(
                result.failure.as_ref().map(|item| item.kind),
                Some(expected)
            );
            assert_eq!(result.resolution.diagnostics.requests, 1);
        }
        Ok(())
    }

    #[test]
    fn single_v5_retries_one_empty_response_within_its_declared_attempt_ceiling()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"valid".to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::SingleV5)
        );
        assert_eq!(result.resolution.diagnostics.requests, 3);
        assert!(
            result
                .resolution
                .diagnostics
                .attempts
                .iter()
                .any(|attempt| {
                    attempt.route == Some(PlaybackRoute::SingleV5) && attempt.attempt == 2
                })
        );
        Ok(())
    }

    #[test]
    fn fallback_executes_bounded_variant_after_no_compatible_stream()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 200,
                body: b"hevc".to_vec(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"fallback".to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let options = PlaybackOptions {
            quality: String::new(),
            capabilities: PlaybackCapabilities {
                supported_codecs: vec!["h264".to_owned()],
                preferred_codecs: Vec::new(),
            },
        };
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &options,
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert!(result.resolution.diagnostics.fallback_used);
        assert_eq!(result.resolution.diagnostics.requests, 2);
        assert!(
            result
                .resolution
                .diagnostics
                .attempts
                .iter()
                .any(|attempt| {
                    attempt.fallback && attempt.stage == "fallback_complete" && attempt.variant == 1
                })
        );
        Ok(())
    }

    #[test]
    fn fallback_variants_advance_only_on_explicit_unavailability_and_share_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 200,
                body: b"hevc".to_vec(),
            },
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"fallback".to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let options = PlaybackOptions {
            capabilities: PlaybackCapabilities {
                supported_codecs: vec!["h264".to_owned()],
                preferred_codecs: Vec::new(),
            },
            ..PlaybackOptions::default()
        };
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &options,
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert_eq!(result.resolution.diagnostics.requests, 3);
        assert!(
            result
                .resolution
                .diagnostics
                .attempts
                .iter()
                .any(|attempt| {
                    attempt.fallback && attempt.stage == "fallback_complete" && attempt.variant == 2
                })
        );

        let budget_limited_transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 200,
                body: b"hevc".to_vec(),
            },
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"fallback".to_vec(),
            },
        ]);
        let limited_budget = RequestBudget::new(2)?;
        let limited_resolver =
            PlaybackResolver::new(&protocol, &budget_limited_transport, &limited_budget);
        let limited = limited_resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &options,
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert_eq!(
            limited.failure.as_ref().map(|item| item.kind),
            Some(crate::PlaybackFailureKind::RequestBudget)
        );
        assert_eq!(limited.resolution.diagnostics.requests, 2);
        assert_eq!(limited_budget.used(), 2);
        Ok(())
    }

    #[test]
    fn fallback_authentication_failure_is_terminal() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 200,
                body: b"hevc".to_vec(),
            },
            PlaybackResponse {
                status_code: 401,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"fallback".to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let options = PlaybackOptions {
            capabilities: PlaybackCapabilities {
                supported_codecs: vec!["h264".to_owned()],
                preferred_codecs: Vec::new(),
            },
            ..PlaybackOptions::default()
        };
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &options,
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert_eq!(
            result.failure.as_ref().map(|item| item.kind),
            Some(crate::PlaybackFailureKind::Authentication)
        );
        assert_eq!(result.resolution.diagnostics.requests, 2);
        Ok(())
    }

    #[test]
    fn identity_refresh_is_single_flight_and_limited_to_one_recovery()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 200,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"valid".to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let cache = crate::PlaybackIdentityCache::new(std::time::Duration::from_secs(60))?;
        let provider = CountingIdentityProvider {
            calls: std::sync::atomic::AtomicUsize::new(0),
            exchange_identity: false,
        };
        let resolver =
            PlaybackResolver::new(&protocol, &transport, &budget).with_identity(&provider, &cache);
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::SingleV5)
        );
        assert_eq!(result.resolution.diagnostics.requests, 3);
        Ok(())
    }

    #[test]
    fn device_rejection_rotates_identity_once_then_retries_same_route()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![
            PlaybackResponse {
                status_code: 200,
                body: b"device-rejected".to_vec(),
            },
            PlaybackResponse {
                status_code: 200,
                body: b"valid".to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let cache = crate::PlaybackIdentityCache::new(std::time::Duration::from_secs(60))?;
        let provider = CountingIdentityProvider {
            calls: std::sync::atomic::AtomicUsize::new(0),
            exchange_identity: false,
        };
        let resolver =
            PlaybackResolver::new(&protocol, &transport, &budget).with_identity(&provider, &cache);
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none());
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert_eq!(result.resolution.diagnostics.requests, 2);
        Ok(())
    }

    #[test]
    fn identity_exchange_and_playback_requests_share_one_budget()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = FakeProtocol;
        let transport = FakeTransport::new(vec![200, 200]);
        let budget = RequestBudget::new(1)?;
        let cache = crate::PlaybackIdentityCache::new(std::time::Duration::from_secs(60))?;
        let provider = CountingIdentityProvider {
            calls: std::sync::atomic::AtomicUsize::new(0),
            exchange_identity: true,
        };
        let resolver =
            PlaybackResolver::new(&protocol, &transport, &budget).with_identity(&provider, &cache);
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert_eq!(
            result.failure.as_ref().map(|item| item.kind),
            Some(crate::PlaybackFailureKind::RequestBudget)
        );
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(budget.used(), 1);
        assert_eq!(result.resolution.diagnostics.requests, 1);
        Ok(())
    }

    #[test]
    fn response_limit_is_enforced_by_transport_boundary() -> Result<(), Box<dyn std::error::Error>>
    {
        let protocol = FakeProtocol;
        let transport = FakeTransport::with_responses(vec![PlaybackResponse {
            status_code: 200,
            body: b"oversized".to_vec(),
        }]);
        let budget = RequestBudget::new(4)?;
        let resolver =
            PlaybackResolver::new(&protocol, &transport, &budget).with_max_response_bytes(4);
        let result = resolver.resolve(
            &Profile::default(),
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert_eq!(
            result.failure.as_ref().map(|item| item.kind),
            Some(crate::PlaybackFailureKind::ResponseTooLarge)
        );
        assert_eq!(result.resolution.diagnostics.requests, 1);
        Ok(())
    }
    #[test]
    fn legacy_signature_does_not_hide_modern_route_selection_failure() {
        let selected = super::PlaybackResolveFailure {
            kind: crate::PlaybackFailureKind::NoCompatibleStream,
            route: Some(PlaybackRoute::VideoTab),
            stage: "select".to_owned(),
            http_status: 0,
        };
        let legacy = super::PlaybackResolveFailure {
            kind: crate::PlaybackFailureKind::Signature,
            route: Some(PlaybackRoute::Legacy),
            stage: "build".to_owned(),
            http_status: 0,
        };
        assert_eq!(
            super::prefer_selection_failure(legacy, Some(selected.clone())),
            selected
        );
    }

    #[test]
    fn fallback_api_allows_vod_domains_without_accepting_lookalike_suffixes() {
        assert!(super::valid_fallback_api(
            "https://vod.bytedanceapi.com/playback"
        ));
        assert!(super::valid_fallback_api(
            "https://api.fanqienovel.com/fallback"
        ));
        assert!(!super::valid_fallback_api(
            "https://bytedanceapi.com.attacker.invalid/playback"
        ));
        assert!(!super::valid_fallback_api(
            "http://vod.bytedanceapi.com/playback"
        ));
    }
}
