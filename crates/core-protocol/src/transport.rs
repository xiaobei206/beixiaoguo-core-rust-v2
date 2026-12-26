//! Bounded HTTP exchange contracts. Adapters own incremental socket reads,
//! TLS/DNS, and must stop reading once the supplied response cap is reached.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use core_model::{CoreError, ErrorCode};

const MAX_CONFIGURABLE_REQUEST_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONFIGURABLE_REDIRECTS: usize = 10;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// None and Some(empty) are deliberately distinct.
    pub body: Option<Vec<u8>>,
    pub signed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub final_url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RedirectPolicy {
    Deny,
    SameOriginReadOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransportLimits {
    pub request_timeout_ms: u64,
    pub max_response_body_bytes: usize,
    pub max_request_body_bytes: usize,
    pub max_concurrent_requests: usize,
    pub max_redirects: usize,
}

impl Default for TransportLimits {
    fn default() -> Self {
        Self {
            request_timeout_ms: 15_000,
            max_response_body_bytes: 8 * 1024 * 1024,
            max_request_body_bytes: 1024 * 1024,
            max_concurrent_requests: 4,
            max_redirects: MAX_CONFIGURABLE_REDIRECTS,
        }
    }
}

#[derive(Clone)]
pub struct CancellationToken(Arc<CancellationState>);

struct CancellationState {
    cancelled: AtomicBool,
    signal: tokio::sync::watch::Sender<bool>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        let (signal, _receiver) = tokio::sync::watch::channel(false);
        Self(Arc::new(CancellationState {
            cancelled: AtomicBool::new(false),
            signal,
        }))
    }
}

impl CancellationToken {
    pub fn cancel(&self) {
        if !self.0.cancelled.swap(true, Ordering::AcqRel) {
            self.0.signal.send_replace(true);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Waits for cancellation without timer polling.
    pub async fn cancelled(&self) {
        let mut receiver = self.0.signal.subscribe();
        if *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if *receiver.borrow() {
                return;
            }
        }
    }
}

pub struct RequestBudget {
    limit: usize,
    used: AtomicUsize,
}

impl RequestBudget {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used: AtomicUsize::new(0),
        }
    }

    pub fn used(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }

    fn consume(&self) -> Result<(), CoreError> {
        loop {
            let current = self.used.load(Ordering::Acquire);
            if current >= self.limit {
                return Err(CoreError::new(
                    ErrorCode::RequestBudgetExceeded,
                    "transport.budget",
                ));
            }
            if self
                .used
                .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Ok(());
            }
        }
    }
}

/// A RoundTripper performs exactly one exchange and never follows redirects.
/// Implementations MUST honor cancellation/deadline and enforce the supplied
/// body limits incrementally, before buffering the complete response. The returned
/// `final_url` must be the request URL because this boundary never follows redirects.
pub trait RoundTripper: Send + Sync {
    fn round_trip(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
        deadline: Instant,
        limits: TransportLimits,
    ) -> Result<HttpResponse, CoreError>;
}

pub struct HttpClient<T: RoundTripper> {
    transport: Arc<T>,
    limits: TransportLimits,
    request_timeout_ms: AtomicU64,
    active: Arc<AtomicUsize>,
}

impl<T: RoundTripper> HttpClient<T> {
    pub fn new(transport: Arc<T>, limits: TransportLimits) -> Result<Self, CoreError> {
        if limits.request_timeout_ms == 0
            || limits.max_response_body_bytes == 0
            || limits.max_request_body_bytes == 0
            || limits.max_request_body_bytes > MAX_CONFIGURABLE_REQUEST_BODY_BYTES
            || limits.max_concurrent_requests == 0
            || limits.max_redirects > MAX_CONFIGURABLE_REDIRECTS
        {
            return Err(CoreError::new(ErrorCode::InvalidArgument, "transport.new"));
        }
        Ok(Self {
            transport,
            limits,
            request_timeout_ms: AtomicU64::new(limits.request_timeout_ms),
            active: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub fn shared_active_requests(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.active)
    }

    pub fn limits(&self) -> TransportLimits {
        TransportLimits {
            request_timeout_ms: self.request_timeout_ms.load(Ordering::Acquire),
            ..self.limits
        }
    }

    pub fn set_request_timeout_ms(&self, timeout_ms: u64) -> Result<(), CoreError> {
        if timeout_ms == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "transport.timeout",
            ));
        }
        self.request_timeout_ms.store(timeout_ms, Ordering::Release);
        Ok(())
    }

    pub fn execute(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
        budget: &RequestBudget,
        redirect_policy: RedirectPolicy,
    ) -> Result<HttpResponse, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "transport.execute"));
        }
        validate_request(request)?;
        if request
            .body
            .as_ref()
            .is_some_and(|body| body.len() > self.limits.max_request_body_bytes)
        {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "transport.request_body",
            ));
        }

        let effective_limits = self.limits();
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(effective_limits.request_timeout_ms))
            .ok_or_else(|| CoreError::new(ErrorCode::Timeout, "transport.deadline"))?;
        let mut current = request.clone();
        let mut redirects = 0usize;

        loop {
            if cancel.is_cancelled() {
                return Err(CoreError::new(ErrorCode::Canceled, "transport.execute"));
            }
            if Instant::now() >= deadline {
                return Err(CoreError::new(ErrorCode::Timeout, "transport.deadline"));
            }
            // The active slot covers exactly one in-flight exchange, matching
            // the Go client's MaxConcurrentRequests behavior.
            let response = {
                let active = self.active.fetch_add(1, Ordering::AcqRel);
                if active >= self.limits.max_concurrent_requests {
                    self.active.fetch_sub(1, Ordering::AcqRel);
                    return Err(CoreError::new(
                        ErrorCode::ConcurrencyLimit,
                        "transport.concurrent",
                    ));
                }
                let _slot = InFlight(&self.active);
                budget.consume()?;
                self.transport
                    .round_trip(&current, cancel, deadline, effective_limits)?
            };

            if cancel.is_cancelled() {
                return Err(CoreError::new(ErrorCode::Canceled, "transport.response"));
            }
            if Instant::now() > deadline {
                return Err(CoreError::new(ErrorCode::Timeout, "transport.response"));
            }
            if response.body.len() > self.limits.max_response_body_bytes {
                return Err(CoreError::new(
                    ErrorCode::ResponseTooLarge,
                    "transport.response",
                ));
            }
            if !response.final_url.is_empty() && response.final_url != current.url {
                return Err(CoreError::new(
                    ErrorCode::RedirectRejected,
                    "transport.adapter_followed_redirect",
                ));
            }

            if !is_redirect_status(response.status) {
                return Ok(HttpResponse {
                    final_url: current.url,
                    ..response
                });
            }

            let method_is_read_only = current.method.eq_ignore_ascii_case("GET")
                || current.method.eq_ignore_ascii_case("HEAD");
            if current.signed
                || !method_is_read_only
                || current.body.as_ref().is_some_and(|body| !body.is_empty())
                || redirect_policy != RedirectPolicy::SameOriginReadOnly
                || redirects >= self.limits.max_redirects
            {
                return Err(CoreError::new(
                    ErrorCode::RedirectRejected,
                    "transport.redirect_policy",
                ));
            }

            let location = redirect_location(&response.headers)?;
            let target = resolve_redirect(&current.url, location).ok_or_else(|| {
                CoreError::new(ErrorCode::RedirectRejected, "transport.redirect_target")
            })?;
            if !same_origin(&current.url, &target) {
                return Err(CoreError::new(
                    ErrorCode::RedirectRejected,
                    "transport.cross_origin_redirect",
                ));
            }
            current.url = target;
            redirects += 1;
        }
    }
}

struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            0x21 | 0x23
                | 0x24
                | 0x25
                | 0x26
                | 0x27
                | 0x2A
                | 0x2B
                | 0x2D
                | 0x2E
                | 0x5E
                | 0x5F
                | 0x60
                | 0x7C
                | 0x7E
        )
}

fn validate_request(request: &HttpRequest) -> Result<(), CoreError> {
    if request.method.is_empty() || !request.method.bytes().all(is_token_byte) {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "transport.request_method",
        ));
    }
    let parsed_url = parse_absolute_url(&request.url)
        .ok_or_else(|| CoreError::new(ErrorCode::InvalidArgument, "transport.request_url"))?;
    if request.signed && parsed_url.scheme != "https" {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "transport.signed_https",
        ));
    }
    for (name, value) in &request.headers {
        if name.is_empty()
            || !name.bytes().all(is_token_byte)
            || value
                .chars()
                .any(|character| character.is_control() && character != '\t')
        {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "transport.request_header",
            ));
        }
    }
    Ok(())
}

fn redirect_location(headers: &[(String, String)]) -> Result<&str, CoreError> {
    let mut locations = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("location"));
    let location = locations
        .next()
        .map(|(_, value)| value.as_str())
        .ok_or_else(|| {
            CoreError::new(ErrorCode::RedirectRejected, "transport.redirect_location")
        })?;
    if location.is_empty() || locations.next().is_some() {
        return Err(CoreError::new(
            ErrorCode::RedirectRejected,
            "transport.redirect_location_ambiguous",
        ));
    }
    Ok(location)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ParsedHttpUrl {
    pub(crate) scheme: String,
    pub(crate) authority: String,
    host: String,
    port: Option<u16>,
    pub(crate) path: String,
    pub(crate) query: String,
}

impl ParsedHttpUrl {
    fn origin(&self) -> String {
        format!("{}://{}", self.scheme, self.authority)
    }

    fn effective_port(&self) -> Option<u16> {
        self.port.or(match self.scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        })
    }
}

fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u16>().ok().filter(|port| *port > 0)
}

pub(crate) fn parse_absolute_url(value: &str) -> Option<ParsedHttpUrl> {
    if value.is_empty()
        || value.contains('#')
        || value.contains('\\')
        || value
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return None;
    }

    let (raw_scheme, remainder) = value.split_once("://")?;
    let scheme = raw_scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }

    let authority_end = remainder.find(['/', '?']).unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }

    let (host, port) = if authority.starts_with('[') {
        let closing = authority.find(']')?;
        let literal = &authority[1..closing];
        if literal.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        let host = authority[..=closing].to_ascii_lowercase();
        let suffix = &authority[closing + 1..];
        let port = if suffix.is_empty() {
            None
        } else {
            Some(parse_port(suffix.strip_prefix(':')?)?)
        };
        (host, port)
    } else {
        if authority.matches(':').count() > 1 {
            return None;
        }
        match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_ascii_lowercase(), Some(parse_port(port)?)),
            None => (authority.to_ascii_lowercase(), None),
        }
    };

    if host.is_empty()
        || !host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'[' | b']' | b':')
        })
    {
        return None;
    }

    let remainder_path = &remainder[authority_end..];
    let (path, query) = if remainder_path.is_empty() {
        ("/".to_owned(), String::new())
    } else if let Some(query) = remainder_path.strip_prefix('?') {
        ("/".to_owned(), query.to_owned())
    } else {
        let (path, query) = remainder_path
            .split_once('?')
            .unwrap_or((remainder_path, ""));
        (path.to_owned(), query.to_owned())
    };
    if !path.starts_with('/') {
        return None;
    }

    Some(ParsedHttpUrl {
        scheme,
        authority: authority.to_owned(),
        host,
        port,
        path,
        query,
    })
}

fn same_origin(left: &str, right: &str) -> bool {
    match (parse_absolute_url(left), parse_absolute_url(right)) {
        (Some(left), Some(right)) => {
            left.scheme == right.scheme
                && left.host == right.host
                && left.effective_port() == right.effective_port()
        }
        _ => false,
    }
}

fn resolve_redirect(current: &str, location: &str) -> Option<String> {
    if location.is_empty()
        || location.contains('#')
        || location.contains('\\')
        || location
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return None;
    }

    let parsed = parse_absolute_url(current)?;
    let candidate = if location.contains("://") {
        location.to_owned()
    } else if location.starts_with("//") {
        format!("{}:{}", parsed.scheme, location)
    } else if location.starts_with('/') {
        format!("{}{}", parsed.origin(), location)
    } else if location.starts_with('?') {
        format!("{}{}{}", parsed.origin(), parsed.path, location)
    } else {
        let (relative_path, query) = match location.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (location, None),
        };
        let directory = parsed
            .path
            .rsplit_once('/')
            .map(|(prefix, _)| format!("{prefix}/"))
            .unwrap_or_else(|| "/".to_owned());
        let normalized_path = normalize_path(&format!("{directory}{relative_path}"));
        let suffix = query.map(|value| format!("?{value}")).unwrap_or_default();
        format!("{}{}{}", parsed.origin(), normalized_path, suffix)
    };

    parse_absolute_url(&candidate)?;
    Some(candidate)
}

fn normalize_path(path: &str) -> String {
    let trailing_slash = path.ends_with('/');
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
    let mut normalized = format!("/{}", segments.join("/"));
    if trailing_slash && normalized != "/" {
        normalized.push('/');
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Fake(AtomicUsize, HttpResponse);

    impl RoundTripper for Fake {
        fn round_trip(
            &self,
            _request: &HttpRequest,
            _cancel: &CancellationToken,
            _deadline: Instant,
            _limits: TransportLimits,
        ) -> Result<HttpResponse, CoreError> {
            self.0.fetch_add(1, Ordering::AcqRel);
            Ok(self.1.clone())
        }
    }

    fn request(method: &str, signed: bool) -> HttpRequest {
        HttpRequest {
            method: method.to_owned(),
            url: "https://api.example.invalid/v1".to_owned(),
            headers: Vec::new(),
            body: None,
            signed,
        }
    }

    fn response(final_url: &str) -> HttpResponse {
        HttpResponse {
            status: 200,
            final_url: final_url.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    #[test]
    fn defaults_match_go_core_resource_contract() {
        let limits = TransportLimits::default();
        assert_eq!(limits.request_timeout_ms, 15_000);
        assert_eq!(limits.max_response_body_bytes, 8 * 1024 * 1024);
        assert_eq!(limits.max_request_body_bytes, 1024 * 1024);
        assert_eq!(limits.max_concurrent_requests, 4);
        assert_eq!(limits.max_redirects, 10);
    }

    #[test]
    fn signed_and_state_changing_redirects_are_rejected() {
        let fake = Arc::new(Fake(
            AtomicUsize::new(0),
            response("https://api.example.invalid/next"),
        ));
        let client = HttpClient::new(fake, TransportLimits::default());
        assert!(client.is_ok());
        if let Ok(client) = client {
            let cancel = CancellationToken::default();
            let budget = RequestBudget::new(4);
            assert!(
                client
                    .execute(
                        &request("GET", true),
                        &cancel,
                        &budget,
                        RedirectPolicy::SameOriginReadOnly
                    )
                    .is_err()
            );
            assert!(
                client
                    .execute(
                        &request("POST", false),
                        &cancel,
                        &budget,
                        RedirectPolicy::SameOriginReadOnly
                    )
                    .is_err()
            );
        }
    }

    #[test]
    fn request_budget_and_cancellation_are_enforced_before_io() {
        let fake = Arc::new(Fake(
            AtomicUsize::new(0),
            response("https://api.example.invalid/v1"),
        ));
        let calls = Arc::clone(&fake);
        let client = HttpClient::new(fake, TransportLimits::default());
        assert!(client.is_ok());
        if let Ok(client) = client {
            let cancel = CancellationToken::default();
            cancel.cancel();
            let budget = RequestBudget::new(0);
            assert!(
                client
                    .execute(
                        &request("GET", false),
                        &cancel,
                        &budget,
                        RedirectPolicy::Deny
                    )
                    .is_err()
            );
            assert_eq!(calls.0.load(Ordering::Acquire), 0);
        }
    }

    struct SequenceFake {
        responses: std::sync::Mutex<Vec<HttpResponse>>,
        urls: std::sync::Mutex<Vec<String>>,
    }

    impl RoundTripper for SequenceFake {
        fn round_trip(
            &self,
            request: &HttpRequest,
            _cancel: &CancellationToken,
            _deadline: Instant,
            _limits: TransportLimits,
        ) -> Result<HttpResponse, CoreError> {
            self.urls
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.urls"))?
                .push(request.url.clone());
            let mut responses = self
                .responses
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.responses"))?;
            if responses.is_empty() {
                return Err(CoreError::new(ErrorCode::Transport, "test.no_response"));
            }
            Ok(responses.remove(0))
        }
    }

    fn redirect(location: &str, request_url: &str) -> HttpResponse {
        HttpResponse {
            status: 302,
            final_url: request_url.to_owned(),
            headers: vec![("Location".to_owned(), location.to_owned())],
            body: Vec::new(),
        }
    }

    #[test]
    fn follows_only_same_origin_unsigned_read_only_redirects_and_charges_each_exchange()
    -> Result<(), Box<dyn std::error::Error>> {
        let fake = Arc::new(SequenceFake {
            responses: std::sync::Mutex::new(vec![
                redirect("/next", "https://api.example.invalid/v1"),
                HttpResponse {
                    status: 200,
                    final_url: "https://api.example.invalid/next".to_owned(),
                    headers: Vec::new(),
                    body: b"ok".to_vec(),
                },
            ]),
            urls: std::sync::Mutex::new(Vec::new()),
        });
        let observed = Arc::clone(&fake);
        let client = HttpClient::new(fake, TransportLimits::default())?;
        let cancel = CancellationToken::default();
        let budget = RequestBudget::new(2);
        let response = client.execute(
            &request("GET", false),
            &cancel,
            &budget,
            RedirectPolicy::SameOriginReadOnly,
        )?;
        assert_eq!(response.status, 200);
        assert_eq!(response.final_url, "https://api.example.invalid/next");
        assert_eq!(budget.used(), 2);
        assert_eq!(
            *observed
                .urls
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.urls"))?,
            vec![
                "https://api.example.invalid/v1".to_owned(),
                "https://api.example.invalid/next".to_owned(),
            ]
        );
        Ok(())
    }

    #[test]
    fn rejects_cross_origin_signed_and_state_changing_redirects()
    -> Result<(), Box<dyn std::error::Error>> {
        for (method, signed, policy, location) in [
            (
                "GET",
                false,
                RedirectPolicy::SameOriginReadOnly,
                "https://other.invalid/",
            ),
            ("GET", true, RedirectPolicy::SameOriginReadOnly, "/next"),
            ("POST", false, RedirectPolicy::SameOriginReadOnly, "/next"),
            ("GET", false, RedirectPolicy::Deny, "/next"),
        ] {
            let fake = Arc::new(SequenceFake {
                responses: std::sync::Mutex::new(vec![redirect(
                    location,
                    "https://api.example.invalid/v1",
                )]),
                urls: std::sync::Mutex::new(Vec::new()),
            });
            let client = HttpClient::new(fake, TransportLimits::default())?;
            let error = client.execute(
                &request(method, signed),
                &CancellationToken::default(),
                &RequestBudget::new(4),
                policy,
            );
            assert!(error.is_err());
        }
        Ok(())
    }

    #[test]
    fn rejects_signed_http_before_transport_io() -> Result<(), Box<dyn std::error::Error>> {
        let fake = Arc::new(Fake(
            AtomicUsize::new(0),
            response("http://api.example.invalid/v1"),
        ));
        let client = HttpClient::new(Arc::clone(&fake), TransportLimits::default())?;
        let mut outbound = request("GET", true);
        outbound.url = "http://api.example.invalid/v1".to_owned();
        assert!(
            client
                .execute(
                    &outbound,
                    &CancellationToken::default(),
                    &RequestBudget::new(2),
                    RedirectPolicy::Deny,
                )
                .is_err()
        );
        assert_eq!(fake.0.load(Ordering::Acquire), 0);
        Ok(())
    }

    #[test]
    fn enforces_go_request_body_and_redirect_hard_ceilings()
    -> Result<(), Box<dyn std::error::Error>> {
        let fake = Arc::new(Fake(
            AtomicUsize::new(0),
            response("https://api.example.invalid/v1"),
        ));
        let max_body = MAX_CONFIGURABLE_REQUEST_BODY_BYTES;
        let at_body_limit = TransportLimits {
            max_request_body_bytes: max_body,
            ..TransportLimits::default()
        };
        let over_body_limit = TransportLimits {
            max_request_body_bytes: max_body + 1,
            ..TransportLimits::default()
        };
        let at_redirect_limit = TransportLimits {
            max_redirects: MAX_CONFIGURABLE_REDIRECTS,
            ..TransportLimits::default()
        };
        let over_redirect_limit = TransportLimits {
            max_redirects: MAX_CONFIGURABLE_REDIRECTS + 1,
            ..TransportLimits::default()
        };
        assert!(HttpClient::new(Arc::clone(&fake), at_body_limit).is_ok());
        assert!(HttpClient::new(Arc::clone(&fake), over_body_limit).is_err());
        assert!(HttpClient::new(Arc::clone(&fake), at_redirect_limit).is_ok());
        assert!(HttpClient::new(Arc::clone(&fake), over_redirect_limit).is_err());

        let client = HttpClient::new(
            Arc::clone(&fake),
            TransportLimits {
                max_request_body_bytes: max_body,
                ..TransportLimits::default()
            },
        )?;
        let exact_limit = HttpRequest {
            body: Some(vec![0; max_body]),
            ..request("POST", false)
        };
        assert!(
            client
                .execute(
                    &exact_limit,
                    &CancellationToken::default(),
                    &RequestBudget::new(2),
                    RedirectPolicy::Deny,
                )
                .is_ok()
        );
        assert_eq!(fake.0.load(Ordering::Acquire), 1);
        let over_limit = HttpRequest {
            body: Some(vec![0; max_body + 1]),
            ..request("POST", false)
        };
        assert!(
            client
                .execute(
                    &over_limit,
                    &CancellationToken::default(),
                    &RequestBudget::new(2),
                    RedirectPolicy::Deny,
                )
                .is_err()
        );
        assert_eq!(fake.0.load(Ordering::Acquire), 1);
        Ok(())
    }

    #[test]
    fn body_size_limits_and_redirect_budget_are_enforced() -> Result<(), Box<dyn std::error::Error>>
    {
        let response_fake = Arc::new(Fake(
            AtomicUsize::new(0),
            HttpResponse {
                status: 200,
                final_url: "https://api.example.invalid/v1".to_owned(),
                headers: Vec::new(),
                body: vec![0; 5],
            },
        ));
        let small_response = TransportLimits {
            max_response_body_bytes: 4,
            ..TransportLimits::default()
        };
        let client = HttpClient::new(Arc::clone(&response_fake), small_response)?;
        assert!(
            client
                .execute(
                    &request("GET", false),
                    &CancellationToken::default(),
                    &RequestBudget::new(2),
                    RedirectPolicy::Deny,
                )
                .is_err()
        );

        let oversized_request = HttpRequest {
            body: Some(vec![0; 5]),
            ..request("POST", false)
        };
        let small_request = TransportLimits {
            max_request_body_bytes: 4,
            ..TransportLimits::default()
        };
        let client = HttpClient::new(Arc::clone(&response_fake), small_request)?;
        assert!(
            client
                .execute(
                    &oversized_request,
                    &CancellationToken::default(),
                    &RequestBudget::new(2),
                    RedirectPolicy::Deny,
                )
                .is_err()
        );

        let fake = Arc::new(SequenceFake {
            responses: std::sync::Mutex::new(vec![redirect(
                "/next",
                "https://api.example.invalid/v1",
            )]),
            urls: std::sync::Mutex::new(Vec::new()),
        });
        let no_redirects = TransportLimits {
            max_redirects: 0,
            ..TransportLimits::default()
        };
        let client = HttpClient::new(fake, no_redirects)?;
        assert!(
            client
                .execute(
                    &request("GET", false),
                    &CancellationToken::default(),
                    &RequestBudget::new(2),
                    RedirectPolicy::SameOriginReadOnly,
                )
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn validates_http_urls_and_rejects_ambiguous_redirect_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for invalid in [
            "file:///tmp/secret",
            "https://user@api.example.invalid/path",
            "https://api.example.invalid:0/path",
            "https://api.example.invalid:65536/path",
            "https://api.example.invalid/path#fragment",
            "https://api.example.invalid\\path",
        ] {
            assert!(parse_absolute_url(invalid).is_none(), "{invalid}");
        }
        assert!(parse_absolute_url("https://[2001:db8::1]/path").is_some());
        assert!(parse_absolute_url("https://[2001:db8::1]:443/path").is_some());
        for invalid in [
            "https://[not-ipv6]/path",
            "https://[2001:db8::zz]/path",
            "https://[v1.fe80::]/path",
            "https://[::1]:/path",
            "https://[::1]extra/path",
        ] {
            assert!(parse_absolute_url(invalid).is_none(), "{invalid}");
        }
        assert!(parse_absolute_url("https://API.example.invalid:443/path").is_some());
        assert!(same_origin(
            "https://api.example.invalid/path",
            "https://API.example.invalid:443/next",
        ));
        assert!(!same_origin(
            "https://api.example.invalid/path",
            "http://api.example.invalid/next",
        ));

        let duplicate = vec![
            ("Location".to_owned(), "/one".to_owned()),
            ("location".to_owned(), "/two".to_owned()),
        ];
        assert!(redirect_location(&duplicate).is_err());
        assert!(redirect_location(&[]).is_err());
        Ok(())
    }

    #[test]
    fn rejects_non_empty_body_redirects_and_invalid_location_targets()
    -> Result<(), Box<dyn std::error::Error>> {
        let fake = Arc::new(SequenceFake {
            responses: std::sync::Mutex::new(vec![redirect(
                "/next",
                "https://api.example.invalid/v1",
            )]),
            urls: std::sync::Mutex::new(Vec::new()),
        });
        let client = HttpClient::new(Arc::clone(&fake), TransportLimits::default())?;
        let outbound = HttpRequest {
            body: Some(b"must-not-be-replayed".to_vec()),
            ..request("GET", false)
        };
        assert!(
            client
                .execute(
                    &outbound,
                    &CancellationToken::default(),
                    &RequestBudget::new(2),
                    RedirectPolicy::SameOriginReadOnly,
                )
                .is_err()
        );
        assert_eq!(
            fake.urls
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.urls"))?
                .len(),
            1
        );

        for location in [
            "/next#fragment",
            "https://user@api.example.invalid/next",
            "file:///etc/passwd",
            "https://api.example.invalid:0/next",
            "/next\\other",
        ] {
            assert!(resolve_redirect("https://api.example.invalid/v1", location).is_none());
        }
        assert_eq!(
            resolve_redirect(
                "https://api.example.invalid/a/b",
                "../next?cursor=synthetic",
            )
            .as_deref(),
            Some("https://api.example.invalid/next?cursor=synthetic"),
        );
        Ok(())
    }

    #[test]
    fn invalid_request_is_rejected_before_transport_io() -> Result<(), Box<dyn std::error::Error>> {
        let fake = Arc::new(Fake(
            AtomicUsize::new(0),
            response("https://api.example.invalid/v1"),
        ));
        let client = HttpClient::new(Arc::clone(&fake), TransportLimits::default())?;
        for (method, url) in [
            ("bad method", "https://api.example.invalid/v1"),
            ("GET", "file:///tmp/secret"),
            ("GET", "https://user@api.example.invalid/v1"),
        ] {
            let mut outbound = request(method, false);
            outbound.url = url.to_owned();
            assert!(
                client
                    .execute(
                        &outbound,
                        &CancellationToken::default(),
                        &RequestBudget::new(4),
                        RedirectPolicy::Deny,
                    )
                    .is_err()
            );
        }
        assert_eq!(fake.0.load(Ordering::Acquire), 0);
        Ok(())
    }
    #[test]
    fn request_timeout_can_be_increased_after_client_creation()
    -> Result<(), Box<dyn std::error::Error>> {
        let fake = Arc::new(Fake(
            AtomicUsize::new(0),
            response("https://api.example.invalid/v1"),
        ));
        let client = HttpClient::new(Arc::clone(&fake), TransportLimits::default())?;
        assert_eq!(
            client.limits().request_timeout_ms,
            TransportLimits::default().request_timeout_ms
        );
        client.set_request_timeout_ms(60_000)?;
        assert_eq!(client.limits().request_timeout_ms, 60_000);
        Ok(())
    }
}
