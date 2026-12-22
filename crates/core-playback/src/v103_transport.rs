//! Core signer and bounded HTTP bridge for the V103 playback protocol.

use crate::identity::CancellationToken;
use crate::resolver::{PlaybackRequest, PlaybackResponse, PlaybackTransport};
use crate::{PlaybackError, PlaybackSigningMode};
use core_model::{CoreError, ErrorCode};
use core_protocol::{
    CancellationToken as CoreCancellationToken, HttpClient, HttpRequest, RedirectPolicy,
    RequestBudget as CoreRequestBudget, RoundTripper, SignatureBackend, SigningFamily,
    SigningInput, TransportLimits, V103Signer,
};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct V103TransportConfig {
    pub request_timeout_ms: u64,
    pub max_request_body_bytes: usize,
    pub max_concurrent_requests: usize,
}

impl Default for V103TransportConfig {
    fn default() -> Self {
        Self {
            request_timeout_ms: 15_000,
            max_request_body_bytes: 2 * 1024 * 1024,
            max_concurrent_requests: 4,
        }
    }
}

impl V103TransportConfig {
    fn validate(self) -> Result<Self, PlaybackError> {
        if self.request_timeout_ms == 0
            || self.max_request_body_bytes == 0
            || self.max_request_body_bytes > 8 * 1024 * 1024
            || self.max_concurrent_requests == 0
            || self.max_concurrent_requests > 64
        {
            return Err(PlaybackError::InvalidArgument);
        }
        Ok(self)
    }
}

/// Uses the real Core V103Signer backend and an injected single-exchange RoundTripper.
pub struct V103PlaybackTransport<T: RoundTripper, B: SignatureBackend> {
    round_tripper: Arc<T>,
    signer: V103Signer<B>,
    active_requests: Arc<AtomicUsize>,
    config: V103TransportConfig,
}

impl<T: RoundTripper, B: SignatureBackend> V103PlaybackTransport<T, B> {
    pub fn new(round_tripper: Arc<T>, signer: V103Signer<B>) -> Self {
        Self {
            round_tripper,
            signer,
            active_requests: Arc::new(AtomicUsize::new(0)),
            config: V103TransportConfig::default(),
        }
    }

    /// Shares the in-flight request counter with other per-operation transport adapters.
    pub fn with_shared_active_requests(
        mut self,
        active_requests: Arc<AtomicUsize>,
    ) -> Self {
        self.active_requests = active_requests;
        self
    }

    pub fn with_config(mut self, config: V103TransportConfig) -> Result<Self, PlaybackError> {
        self.config = config.validate()?;
        Ok(self)
    }

    pub fn config(&self) -> V103TransportConfig {
        self.config
    }
}

impl<T: RoundTripper, B: SignatureBackend> std::fmt::Debug for V103PlaybackTransport<T, B> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("V103PlaybackTransport")
            .field("config", &self.config)
            .field(
                "active_requests",
                &self.active_requests.load(Ordering::Acquire),
            )
            .finish_non_exhaustive()
    }
}

struct SharedRoundTripper<T: RoundTripper> {
    inner: Arc<T>,
    active: Arc<AtomicUsize>,
    limit: usize,
}

struct ActiveRequestGuard(Arc<AtomicUsize>);

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl<T: RoundTripper> RoundTripper for SharedRoundTripper<T> {
    fn round_trip(
        &self,
        request: &HttpRequest,
        cancellation: &CoreCancellationToken,
        deadline: Instant,
        limits: TransportLimits,
    ) -> Result<core_protocol::HttpResponse, CoreError> {
        let active = self.active.fetch_add(1, Ordering::AcqRel);
        if active >= self.limit {
            self.active.fetch_sub(1, Ordering::AcqRel);
            return Err(CoreError::new(
                ErrorCode::ConcurrencyLimit,
                "playback.transport.concurrency",
            ));
        }
        let _guard = ActiveRequestGuard(Arc::clone(&self.active));
        self.inner
            .round_trip(request, cancellation, deadline, limits)
    }
}

impl<T: RoundTripper, B: SignatureBackend> PlaybackTransport for V103PlaybackTransport<T, B> {
    fn execute(
        &self,
        request: &PlaybackRequest,
        cancellation: &CancellationToken,
        max_response_bytes: usize,
    ) -> Result<PlaybackResponse, PlaybackError> {
        if cancellation.is_cancelled() {
            return Err(PlaybackError::Canceled);
        }
        if max_response_bytes == 0
            || request.request_timeout_ms == Some(0)
            || request.body.len() > self.config.max_request_body_bytes
            || signing_target(&request.url).is_none()
            || !matches!(request.method.as_str(), "GET" | "POST")
        {
            return Err(PlaybackError::InvalidArgument);
        }

        let core_cancellation = cancellation.protocol_token();
        let mut url = request.url.clone();
        let mut headers = request
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<Vec<_>>();

        match request.signing {
            PlaybackSigningMode::V5 => {
                let profile = request
                    .signing_profile
                    .as_ref()
                    .ok_or(PlaybackError::InvalidArgument)?;
                let signing_body = request
                    .signing_body_override
                    .clone()
                    .unwrap_or_else(|| request.body.clone());
                let input = SigningInput {
                    method: request.method.clone(),
                    url: request.url.clone(),
                    body: Some(signing_body),
                    profile: profile.clone(),
                    family: SigningFamily::PlaybackV5,
                };
                let signature = self
                    .signer
                    .sign(&input, &core_cancellation)
                    .map_err(map_core_error)?;
                if !same_signing_target(&request.url, &signature.url) {
                    return Err(PlaybackError::Signature);
                }
                headers = merge_signature_headers(headers, signature.headers)?;
                url = signature.url;
            }
            PlaybackSigningMode::PreSigned => {
                if request.signing_body_override.is_some() {
                    return Err(PlaybackError::InvalidArgument);
                }
            }
            PlaybackSigningMode::Unspecified => return Err(PlaybackError::InvalidArgument),
        }

        validate_headers(&headers)?;
        let transmitted_body = if request.method == "GET" && request.body.is_empty() {
            None
        } else {
            Some(request.body.clone())
        };
        let outbound = HttpRequest {
            method: request.method.clone(),
            url,
            headers,
            body: transmitted_body,
            signed: true,
        };

        let limits = TransportLimits {
            request_timeout_ms: request
                .request_timeout_ms
                .unwrap_or(self.config.request_timeout_ms)
                .min(self.config.request_timeout_ms),
            max_response_body_bytes: max_response_bytes.min(4 * 1024 * 1024),
            max_request_body_bytes: self.config.max_request_body_bytes,
            max_concurrent_requests: self.config.max_concurrent_requests,
            max_redirects: 0,
        };
        let bounded = SharedRoundTripper {
            inner: Arc::clone(&self.round_tripper),
            active: Arc::clone(&self.active_requests),
            limit: self.config.max_concurrent_requests,
        };
        let client = HttpClient::new(Arc::new(bounded), limits).map_err(map_core_error)?;
        // PlaybackResolver has already consumed its operation-wide budget unit.
        // This one-exchange Core budget prevents hidden transport retries.
        let one_exchange = CoreRequestBudget::new(1);
        let response = client
            .execute(
                &outbound,
                &core_cancellation,
                &one_exchange,
                RedirectPolicy::Deny,
            )
            .map_err(map_core_error)?;
        Ok(PlaybackResponse {
            status_code: response.status,
            body: response.body,
        })
    }
}

fn map_core_error(error: CoreError) -> PlaybackError {
    match error.code().as_str() {
        "invalid_argument" => PlaybackError::InvalidArgument,
        "canceled" => PlaybackError::Canceled,
        "timeout" => PlaybackError::Timeout,
        "request_budget_exceeded" => PlaybackError::RequestBudgetExceeded,
        "response_too_large" => PlaybackError::ResponseTooLarge,
        "concurrency_limit" => PlaybackError::ConcurrencyLimit,
        "signature_invalid" | "signer_unavailable" => PlaybackError::Signature,
        "redirect_rejected" => PlaybackError::RedirectRejected,
        "device_rejected" => PlaybackError::DeviceRejected,
        _ => PlaybackError::Transport,
    }
}

fn merge_signature_headers(
    request_headers: Vec<(String, String)>,
    signature_headers: Vec<(String, String)>,
) -> Result<Vec<(String, String)>, PlaybackError> {
    let mut names = BTreeSet::new();
    let mut merged = Vec::with_capacity(request_headers.len() + signature_headers.len());
    for (name, value) in request_headers {
        if !valid_header(&name, &value) || !names.insert(name.to_ascii_lowercase()) {
            return Err(PlaybackError::InvalidArgument);
        }
        merged.push((name, value));
    }
    let mut signature_names = BTreeSet::new();
    for (name, value) in signature_headers {
        let lower = name.to_ascii_lowercase();
        if !valid_header(&name, &value)
            || value.trim().is_empty()
            || matches!(
                lower.as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "cookie"
                    | "set-cookie"
                    | "host"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
            )
            || !signature_names.insert(lower)
        {
            return Err(PlaybackError::Signature);
        }
        if let Some((_, existing_value)) = merged
            .iter_mut()
            .find(|(existing_name, _)| existing_name.eq_ignore_ascii_case(&name))
        {
            *existing_value = value;
        } else {
            merged.push((name, value));
        }
    }
    Ok(merged)
}

fn validate_headers(headers: &[(String, String)]) -> Result<(), PlaybackError> {
    let mut names = BTreeSet::new();
    for (name, value) in headers {
        if !valid_header(name, value) || !names.insert(name.to_ascii_lowercase()) {
            return Err(PlaybackError::InvalidArgument);
        }
    }
    Ok(())
}

fn valid_header(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(is_token_byte)
        && value.chars().all(|ch| !ch.is_control() || ch == '\t')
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

fn same_signing_target(original: &str, signed: &str) -> bool {
    match (signing_target(original), signing_target(signed)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

fn signing_target(raw: &str) -> Option<(String, String)> {
    let remainder = raw.strip_prefix("https://")?;
    if raw.contains('#')
        || raw.contains('\\')
        || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let authority_end = remainder.find(['/', '?']).unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let tail = &remainder[authority_end..];
    let path = if tail.is_empty() || tail.starts_with('?') {
        "/"
    } else {
        tail.split('?').next().unwrap_or("/")
    };
    Some((authority.to_ascii_lowercase(), path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::PlaybackProtocol;
    use crate::v103::V103DeviceMetadata;
    use crate::{
        PlaybackIdentity, PlaybackIdentityCache, PlaybackIdentityError, PlaybackIdentityProvider,
        PlaybackOptions, PlaybackProfile, PlaybackRequest, PlaybackResolver, PlaybackRoute,
        PlaybackSigningMode, RequestBudget, V103PlaybackProfile,
    };
    use core_protocol::{HttpResponse, Signature};
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[derive(Clone, Default)]
    struct TestProfile {
        metadata: V103DeviceMetadata,
    }

    impl PlaybackProfile for TestProfile {
        fn with_playback_identity(&self, identity: &PlaybackIdentity) -> Self {
            let mut result = self.clone();
            result.metadata.device_id = identity.device_id().to_owned();
            result.metadata.install_id = identity.install_id().to_owned();
            result.metadata.cdid = identity.cdid().to_owned();
            result.metadata.open_udid = identity.open_udid().to_owned();
            result.metadata.client_udid = identity.client_udid().to_owned();
            result.metadata.egdi = identity.egdi().to_owned();
            result
        }
    }

    impl V103PlaybackProfile for TestProfile {
        fn v103_device_metadata(&self) -> &V103DeviceMetadata {
            &self.metadata
        }
    }

    fn profile() -> TestProfile {
        TestProfile {
            metadata: V103DeviceMetadata {
                device_id: "transport-device".to_owned(),
                install_id: "transport-install".to_owned(),
                cdid: "transport-cdid".to_owned(),
                open_udid: "transport-open".to_owned(),
                client_udid: "transport-client".to_owned(),
                egdi: "transport-egdi".to_owned(),
                channel: "demo".to_owned(),
                resolution: "2400*1080".to_owned(),
                dpi: 420,
                model: "Model-T".to_owned(),
                brand: "Synthetic".to_owned(),
                os_api: 35,
                os_version: "17".to_owned(),
                build: "BUILD.T".to_owned(),
                rom_version: "rom-t".to_owned(),
                store_region: "US".to_owned(),
                store_region_src: "synthetic".to_owned(),
                guest_cookie: "session=transport-test".to_owned(),
            },
        }
    }

    struct TestBackend {
        inputs: Arc<Mutex<Vec<SigningInput>>>,
        rewrite_path: bool,
    }

    impl SignatureBackend for TestBackend {
        fn sign(
            &self,
            input: &SigningInput,
            cancellation: &CoreCancellationToken,
        ) -> Result<Signature, CoreError> {
            if cancellation.is_cancelled() {
                return Err(CoreError::new(ErrorCode::Canceled, "test.sign"));
            }
            self.inputs
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.sign.lock"))?
                .push(input.clone());
            let url = if self.rewrite_path {
                input
                    .url
                    .replace("/reading/bookapi/video_tab/video_model/v1/", "/unexpected/")
            } else {
                input.url.clone()
            };
            Ok(Signature {
                url,
                headers: vec![("x-test-signature".to_owned(), "synthetic".to_owned())],
            })
        }
    }

    struct TestRoundTripper {
        requests: Arc<Mutex<Vec<(HttpRequest, TransportLimits)>>>,
        status: u16,
        body: Vec<u8>,
    }

    impl RoundTripper for TestRoundTripper {
        fn round_trip(
            &self,
            request: &HttpRequest,
            cancellation: &CoreCancellationToken,
            _deadline: Instant,
            limits: TransportLimits,
        ) -> Result<core_protocol::HttpResponse, CoreError> {
            if cancellation.is_cancelled() {
                return Err(CoreError::new(ErrorCode::Canceled, "test.http"));
            }
            self.requests
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.http.lock"))?
                .push((request.clone(), limits));
            Ok(HttpResponse {
                status: self.status,
                final_url: request.url.clone(),
                headers: Vec::new(),
                body: self.body.clone(),
            })
        }
    }

    #[test]
    fn signature_headers_override_non_sensitive_names_but_reject_protected_and_duplicates()
    -> Result<(), Box<dyn std::error::Error>> {
        let request_headers = vec![
            ("x-ss-req-ticket".to_owned(), "old".to_owned()),
            ("Cookie".to_owned(), "session=preserved".to_owned()),
        ];
        let merged = merge_signature_headers(
            request_headers.clone(),
            vec![
                ("X-SS-REQ-TICKET".to_owned(), "new".to_owned()),
                ("x-ss-stub".to_owned(), "digest".to_owned()),
            ],
        )
        .map_err(|_| std::io::Error::other("non-sensitive signature headers should merge"))?;
        assert_eq!(
            merged
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("x-ss-req-ticket"))
                .count(),
            1
        );
        assert!(merged.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("x-ss-req-ticket") && value == "new"
        }));
        assert!(merged.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("cookie") && value == "session=preserved"
        }));
        assert!(
            merge_signature_headers(
                request_headers.clone(),
                vec![("Cookie".to_owned(), "replacement=bad".to_owned())]
            )
            .is_err()
        );
        assert!(
            merge_signature_headers(
                request_headers,
                vec![
                    ("x-signature".to_owned(), "first".to_owned()),
                    ("X-SIGNATURE".to_owned(), "duplicate".to_owned()),
                ]
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn video_tab_signs_empty_but_sends_no_body_and_merges_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let request = crate::V103PlaybackProtocol::new().build_playback_request(
            crate::PlaybackRoute::VideoTab,
            "episode-transport-1",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let transport = V103PlaybackTransport::new(
            Arc::new(TestRoundTripper {
                requests: Arc::clone(&requests),
                status: 200,
                body: br#"{"ok":true}"#.to_vec(),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&inputs),
                rewrite_path: false,
            }),
        );
        assert_eq!(
            transport
                .execute(&request, &CancellationToken::new(), 4096)?
                .status_code,
            200
        );
        let signed = inputs
            .lock()
            .map_err(|_| std::io::Error::other("signing lock"))?;
        assert_eq!(signed.len(), 1);
        assert_eq!(signed[0].body, Some(Vec::new()));
        assert_eq!(signed[0].family, SigningFamily::PlaybackV5);
        drop(signed);
        let sent = requests
            .lock()
            .map_err(|_| std::io::Error::other("http lock"))?;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0.body, None);
        assert!(sent[0].0.signed);
        assert!(
            sent[0]
                .0
                .headers
                .iter()
                .any(|(name, _)| name == "User-Agent")
        );
        assert!(sent[0].0.headers.iter().any(|(name, _)| name == "Cookie"));
        assert!(
            sent[0]
                .0
                .headers
                .iter()
                .any(|(name, _)| name == "x-test-signature")
        );
        assert_eq!(sent[0].1.max_response_body_bytes, 4096);
        Ok(())
    }

    #[test]
    fn signed_post_transmits_the_exact_gzip_body_given_to_signer()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let request = crate::V103PlaybackProtocol::new().build_playback_request(
            crate::PlaybackRoute::SingleV5,
            "episode-transport-2",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let transport = V103PlaybackTransport::new(
            Arc::new(TestRoundTripper {
                requests: Arc::clone(&requests),
                status: 200,
                body: Vec::new(),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&inputs),
                rewrite_path: false,
            }),
        );
        transport.execute(&request, &CancellationToken::new(), 8192)?;
        let signed = inputs
            .lock()
            .map_err(|_| std::io::Error::other("signing lock"))?;
        let sent = requests
            .lock()
            .map_err(|_| std::io::Error::other("http lock"))?;
        assert_eq!(signed[0].body.as_ref(), Some(&request.body));
        assert_eq!(sent[0].0.body.as_ref(), Some(&request.body));
        assert_eq!(
            sent[0]
                .0
                .headers
                .iter()
                .find(|(name, _)| name == "Content-Encoding")
                .map(|(_, value)| value.as_str()),
            Some("gzip")
        );
        Ok(())
    }

    #[test]
    fn signer_cannot_change_authority_or_path() -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let request = crate::V103PlaybackProtocol::new().build_playback_request(
            crate::PlaybackRoute::VideoTab,
            "episode-transport-3",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let transport = V103PlaybackTransport::new(
            Arc::new(TestRoundTripper {
                requests: Arc::clone(&requests),
                status: 200,
                body: Vec::new(),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::new(Mutex::new(Vec::new())),
                rewrite_path: true,
            }),
        );
        assert_eq!(
            transport.execute(&request, &CancellationToken::new(), 4096),
            Err(PlaybackError::Signature)
        );
        assert!(
            requests
                .lock()
                .map_err(|_| std::io::Error::other("http lock"))?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn redirects_are_denied_and_response_bound_is_forwarded()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let request = crate::V103PlaybackProtocol::new().build_playback_request(
            crate::PlaybackRoute::VideoTab,
            "episode-transport-4",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let transport = V103PlaybackTransport::new(
            Arc::new(TestRoundTripper {
                requests: Arc::clone(&requests),
                status: 302,
                body: Vec::new(),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::new(Mutex::new(Vec::new())),
                rewrite_path: false,
            }),
        );
        assert_eq!(
            transport.execute(&request, &CancellationToken::new(), 1024),
            Err(PlaybackError::RedirectRejected)
        );
        let sent = requests
            .lock()
            .map_err(|_| std::io::Error::other("http lock"))?;
        assert_eq!(sent[0].1.max_response_body_bytes, 1024);
        assert_eq!(sent[0].1.max_redirects, 0);
        Ok(())
    }

    #[test]
    fn pre_cancelled_playback_never_signs_or_reaches_http() -> Result<(), Box<dyn std::error::Error>>
    {
        let profile = profile();
        let request = crate::V103PlaybackProtocol::new().build_playback_request(
            crate::PlaybackRoute::VideoTab,
            "episode-transport-cancel",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let signing_inputs = Arc::new(Mutex::new(Vec::new()));
        let http_requests = Arc::new(Mutex::new(Vec::new()));
        let transport = V103PlaybackTransport::new(
            Arc::new(TestRoundTripper {
                requests: Arc::clone(&http_requests),
                status: 200,
                body: Vec::new(),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&signing_inputs),
                rewrite_path: false,
            }),
        );
        let cancellation = CancellationToken::new();
        cancellation.cancel();

        assert_eq!(
            transport.execute(&request, &cancellation, 4096),
            Err(PlaybackError::Canceled)
        );
        assert!(
            signing_inputs
                .lock()
                .map_err(|_| std::io::Error::other("signing lock"))?
                .is_empty()
        );
        assert!(
            http_requests
                .lock()
                .map_err(|_| std::io::Error::other("http lock"))?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn zero_request_timeout_is_rejected_before_signing_or_http()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let mut request = crate::V103PlaybackProtocol::new().build_playback_request(
            crate::PlaybackRoute::VideoTab,
            "episode-transport-zero-timeout",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        request.request_timeout_ms = Some(0);
        let inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let transport = V103PlaybackTransport::new(
            Arc::new(TestRoundTripper {
                requests: Arc::clone(&requests),
                status: 200,
                body: Vec::new(),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&inputs),
                rewrite_path: false,
            }),
        );

        assert_eq!(
            transport.execute(&request, &CancellationToken::new(), 4096),
            Err(PlaybackError::InvalidArgument)
        );
        assert!(
            inputs
                .lock()
                .map_err(|_| std::io::Error::other("signing lock"))?
                .is_empty()
        );
        assert!(
            requests
                .lock()
                .map_err(|_| std::io::Error::other("HTTP lock"))?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn response_body_limit_is_enforced_by_core_http_client()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let request = crate::V103PlaybackProtocol::new().build_playback_request(
            crate::PlaybackRoute::VideoTab,
            "episode-transport-size",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let http_requests = Arc::new(Mutex::new(Vec::new()));
        let transport = V103PlaybackTransport::new(
            Arc::new(TestRoundTripper {
                requests: Arc::clone(&http_requests),
                status: 200,
                body: vec![b'x'; 9],
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::new(Mutex::new(Vec::new())),
                rewrite_path: false,
            }),
        );

        assert_eq!(
            transport.execute(&request, &CancellationToken::new(), 8),
            Err(PlaybackError::ResponseTooLarge)
        );
        let sent = http_requests
            .lock()
            .map_err(|_| std::io::Error::other("http lock"))?;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1.max_response_body_bytes, 8);
        Ok(())
    }

    type ScriptedResponseQueue = Arc<Mutex<VecDeque<(u16, Vec<u8>)>>>;
    type ScriptedRequestLog = Arc<Mutex<Vec<(HttpRequest, TransportLimits)>>>;

    struct ScriptedRoundTripper {
        responses: ScriptedResponseQueue,
        requests: ScriptedRequestLog,
    }

    impl RoundTripper for ScriptedRoundTripper {
        fn round_trip(
            &self,
            request: &HttpRequest,
            cancellation: &CoreCancellationToken,
            _deadline: Instant,
            limits: TransportLimits,
        ) -> Result<core_protocol::HttpResponse, CoreError> {
            if cancellation.is_cancelled() {
                return Err(CoreError::new(ErrorCode::Canceled, "test.scripted_http"));
            }
            self.requests
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.scripted_http.lock"))?
                .push((request.clone(), limits));
            let (status, body) = self
                .responses
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::Transport, "test.scripted_http.queue"))?
                .pop_front()
                .ok_or_else(|| {
                    CoreError::new(ErrorCode::Transport, "test.scripted_http.exhausted")
                })?;
            Ok(HttpResponse {
                status,
                final_url: request.url.clone(),
                headers: Vec::new(),
                body,
            })
        }
    }

    #[test]
    fn m4e_chain() -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let signing_inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responses = Arc::new(Mutex::new(VecDeque::from([
            (404, Vec::new()),
            (404, Vec::new()),
            (404, Vec::new()),
            (
                200,
                include_bytes!("../../../fixtures/m4/dynamic_dash_response.json").to_vec(),
            ),
        ])));
        let transport = V103PlaybackTransport::new(
            Arc::new(ScriptedRoundTripper {
                responses,
                requests: Arc::clone(&requests),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&signing_inputs),
                rewrite_path: false,
            }),
        );
        let protocol = crate::V103PlaybackProtocol::new();
        let budget = RequestBudget::new(16)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget)
            .with_max_response_bytes(64 * 1024);
        let result = resolver.resolve(
            &profile,
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );

        assert!(
            result.failure.is_none(),
            "resolver failure: {:?}",
            result.failure
        );
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::DynamicV5)
        );
        assert_eq!(result.resolution.diagnostics.requests, 4);
        assert_eq!(result.resolution.diagnostics.request_budget, 16);
        assert_eq!(result.resolution.diagnostics.attempts.len(), 5);
        assert!(!result.resolution.diagnostics.fallback_used);

        let playback = result
            .resolution
            .playback
            .as_ref()
            .ok_or_else(|| std::io::Error::other("resolver omitted playback"))?;
        assert_eq!(playback.episode_id, "episode-m4-001");
        assert!(playback.all_streams_protected());
        assert_eq!(playback.streams.len(), 1);
        assert!(playback.streams[0].dash);

        let selection = result
            .resolution
            .selection
            .as_ref()
            .ok_or_else(|| std::io::Error::other("resolver omitted selection"))?;
        assert!(selection.key_material().is_some());
        assert!(!selection.derive_content_key()?.hex().is_empty());

        let attempt_routes: Vec<_> = result
            .resolution
            .diagnostics
            .attempts
            .iter()
            .filter(|attempt| attempt.stage != "complete")
            .map(|attempt| attempt.route)
            .collect();
        assert_eq!(
            result
                .resolution
                .diagnostics
                .attempts
                .last()
                .map(|attempt| attempt.stage.as_str()),
            Some("complete")
        );
        assert_eq!(
            attempt_routes,
            vec![
                Some(PlaybackRoute::VideoTab),
                Some(PlaybackRoute::VideoTab),
                Some(PlaybackRoute::SingleV5),
                Some(PlaybackRoute::DynamicV5),
            ]
        );

        let sent = requests
            .lock()
            .map_err(|_| std::io::Error::other("scripted HTTP lock"))?;
        assert_eq!(sent.len(), 4);
        assert!(
            sent[0]
                .0
                .url
                .contains("/reading/bookapi/video_tab/video_model/v1/")
        );
        assert!(
            sent[1]
                .0
                .url
                .contains("/reading/bookapi/video_tab/video_model/v1/")
        );
        assert!(sent[2].0.url.contains("/novel/player/video_model/v1/"));
        assert!(
            sent[3]
                .0
                .url
                .contains("/novel/player/multi_video_model/player/v1/")
        );
        assert!(sent[0].0.body.is_none());
        assert!(sent[3].0.body.is_some());

        let signed = signing_inputs
            .lock()
            .map_err(|_| std::io::Error::other("scripted signing lock"))?;
        assert_eq!(signed.len(), 4);
        Ok(())
    }

    struct SyntheticPassportProvider {
        calls: AtomicUsize,
    }

    impl PlaybackIdentityProvider<TestProfile> for SyntheticPassportProvider {
        fn refresh_playback_identity(
            &self,
            _profile: &TestProfile,
            _now_unix_millis: u64,
            _cancellation: &CancellationToken,
            exchange: &mut dyn FnMut(
                PlaybackRequest,
            ) -> Result<crate::PlaybackResponse, PlaybackError>,
        ) -> Result<PlaybackIdentity, PlaybackIdentityError> {
            let generation = self.calls.fetch_add(1, Ordering::AcqRel) + 1;
            let request = PlaybackRequest::new(
                "POST",
                "https://passport.fixture.invalid/service/2/device_register/",
                PlaybackSigningMode::PreSigned,
            );
            let response = exchange(request).map_err(|_| PlaybackIdentityError::RefreshFailed)?;
            if !(200..300).contains(&response.status_code) {
                return Err(PlaybackIdentityError::HttpStatus(response.status_code));
            }
            let suffix = generation.to_string();
            PlaybackIdentity::new(
                &format!("passport-device-{suffix}"),
                &format!("passport-install-{suffix}"),
                &format!("passport-cdid-{suffix}"),
                &format!("passport-open-{suffix}"),
                &format!("passport-client-{suffix}"),
                &format!("passport-egdi-{suffix}"),
            )
        }
    }

    #[test]
    fn m4e_identity_rotation_reaches_the_same_route_then_selects_and_derives()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let signing_inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responses = Arc::new(Mutex::new(VecDeque::from([
            (200, b"synthetic registration one".to_vec()),
            (200, br#"{"code":110001,"data":{}}"#.to_vec()),
            (200, b"synthetic registration two".to_vec()),
            (
                200,
                include_bytes!("../../../fixtures/m4/dynamic_dash_response.json").to_vec(),
            ),
        ])));
        let transport = V103PlaybackTransport::new(
            Arc::new(ScriptedRoundTripper {
                responses,
                requests: Arc::clone(&requests),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&signing_inputs),
                rewrite_path: false,
            }),
        );
        let protocol = crate::V103PlaybackProtocol::new();
        let budget = RequestBudget::new(8)?;
        let cache = PlaybackIdentityCache::new(Duration::from_secs(2 * 60 * 60))?;
        let provider = SyntheticPassportProvider {
            calls: AtomicUsize::new(0),
        };
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget)
            .with_identity(&provider, &cache)
            .with_max_response_bytes(64 * 1024);
        let result = resolver.resolve(
            &profile,
            "episode-m4-identity",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );

        assert!(
            result.failure.is_none(),
            "identity e2e failure: {:?}",
            result.failure
        );
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::VideoTab)
        );
        assert_eq!(result.resolution.diagnostics.requests, 4);
        assert_eq!(budget.used(), 4);
        assert_eq!(provider.calls.load(Ordering::Acquire), 2);
        assert_eq!(cache.cached(Instant::now()).map(|value| value.1), Some(2));
        assert_eq!(profile.metadata.device_id, "transport-device");
        let playback = result
            .resolution
            .playback
            .as_ref()
            .ok_or("identity e2e omitted playback")?;
        assert!(playback.all_streams_protected());
        let selection = result
            .resolution
            .selection
            .as_ref()
            .ok_or("identity e2e omitted selection")?;
        assert!(selection.key_material().is_some());
        assert_eq!(
            selection.derive_content_key()?.hex(),
            "0123456789abcdef0123456789abcdef"
        );

        let sent = requests
            .lock()
            .map_err(|_| std::io::Error::other("identity HTTP log"))?;
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[0].0.method, "POST");
        assert!(sent[0].0.url.contains("/service/2/device_register/"));
        assert_eq!(sent[1].0.method, "GET");
        assert!(
            sent[1]
                .0
                .url
                .contains("/reading/bookapi/video_tab/video_model/v1/")
        );
        assert_eq!(sent[2].0.method, "POST");
        assert!(sent[2].0.url.contains("/service/2/device_register/"));
        assert_eq!(sent[3].0.method, "GET");
        assert!(
            sent[3]
                .0
                .url
                .contains("/reading/bookapi/video_tab/video_model/v1/")
        );

        let signed = signing_inputs
            .lock()
            .map_err(|_| std::io::Error::other("identity signing log"))?;
        assert_eq!(signed.len(), 2);
        assert_eq!(signed[0].profile.device_id, "passport-device-1");
        assert_eq!(signed[1].profile.device_id, "passport-device-2");
        assert!(
            result
                .resolution
                .diagnostics
                .attempts
                .iter()
                .any(|attempt| {
                    attempt.stage == "identity_refresh" && attempt.failure.is_none()
                })
        );
        Ok(())
    }

    #[test]
    fn m4e_identity_refresh_http_failure_is_terminal_and_redacted()
    -> Result<(), Box<dyn std::error::Error>> {
        const SENTINEL: &[u8] = b"SENSITIVE-SYNTHETIC-IDENTITY-BODY-DO-NOT-LOG";
        let signing_inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responses = Arc::new(Mutex::new(VecDeque::from([
            (200, b"synthetic registration one".to_vec()),
            (200, br#"{"code":110001,"data":{}}"#.to_vec()),
            (503, SENTINEL.to_vec()),
        ])));
        let transport = V103PlaybackTransport::new(
            Arc::new(ScriptedRoundTripper {
                responses,
                requests: Arc::clone(&requests),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&signing_inputs),
                rewrite_path: false,
            }),
        );
        let protocol = crate::V103PlaybackProtocol::new();
        let budget = RequestBudget::new(8)?;
        let cache = PlaybackIdentityCache::new(Duration::from_secs(2 * 60 * 60))?;
        let provider = SyntheticPassportProvider {
            calls: AtomicUsize::new(0),
        };
        let resolver =
            PlaybackResolver::new(&protocol, &transport, &budget).with_identity(&provider, &cache);
        let result = resolver.resolve(
            &profile(),
            "episode-m4-identity-refresh-failure",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );

        assert_eq!(
            result.failure.as_ref().map(|failure| failure.kind),
            Some(crate::PlaybackFailureKind::DeviceRejected)
        );
        assert_eq!(result.resolution.diagnostics.requests, 3);
        assert_eq!(budget.used(), 3);
        let refresh = result
            .resolution
            .diagnostics
            .attempts
            .iter()
            .find(|attempt| attempt.stage == "identity_refresh")
            .ok_or("missing identity refresh failure diagnostic")?;
        assert_eq!(refresh.failure, Some(crate::PlaybackFailureKind::Server));
        assert_eq!(refresh.http_status, 503);
        assert_eq!(cache.cached(Instant::now()).map(|value| value.1), Some(1));
        assert_eq!(
            signing_inputs
                .lock()
                .map_err(|_| std::io::Error::other("sign log"))?
                .len(),
            1
        );
        let debug = format!("{result:?}");
        assert!(!debug.contains(std::str::from_utf8(SENTINEL)?));
        assert_eq!(
            requests
                .lock()
                .map_err(|_| std::io::Error::other("request log"))?
                .len(),
            3
        );
        Ok(())
    }

    #[test]
    fn m4e_concrete_passport_provider_survives_activation_503_and_110001()
    -> Result<(), Box<dyn std::error::Error>> {
        struct TestEntropy;

        impl crate::PassportEntropy for TestEntropy {
            fn fill_bytes(&self, output: &mut [u8]) -> Result<(), PlaybackIdentityError> {
                for (index, byte) in output.iter_mut().enumerate() {
                    *byte = ((index.wrapping_mul(29) + 7) & 0xff) as u8;
                }
                Ok(())
            }
        }

        let profile = profile();
        let signing_inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responses = Arc::new(Mutex::new(VecDeque::from([
            (200, br#"{"code":0,"device_id_str":"12345678901","install_id_str":"23456789012","klink_egdi":"synthetic-egdi-one"}"#.to_vec()),
            (503, b"activation is best effort".to_vec()),
            (200, br#"{"code":110001,"data":{}}"#.to_vec()),
            (200, br#"{"code":"0","device_id_str":"34567890123","install_id_str":"45678901234","egdi":"synthetic-egdi-two"}"#.to_vec()),
            (200, b"activation accepted".to_vec()),
            (404, b"synthetic first VideoTab origin unavailable".to_vec()),
            (200, include_bytes!("../../../fixtures/m4/dynamic_dash_response.json").to_vec()),
        ])));
        let transport = V103PlaybackTransport::new(
            Arc::new(ScriptedRoundTripper {
                responses,
                requests: Arc::clone(&requests),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&signing_inputs),
                rewrite_path: false,
            }),
        );
        let protocol = crate::V103PlaybackProtocol::new();
        let budget = RequestBudget::new(8)?;
        let cache = PlaybackIdentityCache::new(Duration::from_secs(2 * 60 * 60))?;
        let provider = crate::PassportMiniReelIdentityProvider::new(TestEntropy);
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget)
            .with_identity(&provider, &cache)
            .with_max_response_bytes(64 * 1024);
        let result = resolver.resolve(
            &profile,
            "episode-m4-passport-e2e",
            &PlaybackOptions::default(),
            1_800_000_000_123,
            &CancellationToken::new(),
        );

        assert!(
            result.failure.is_none(),
            "Passport resolver failure: {:?}",
            result.failure
        );
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::VideoTab)
        );
        assert_eq!(result.resolution.diagnostics.requests, 7);
        assert_eq!(budget.used(), 7);
        assert_eq!(cache.cached(Instant::now()).map(|value| value.1), Some(2));
        assert_eq!(profile.metadata.device_id, "transport-device");
        let playback = result
            .resolution
            .playback
            .as_ref()
            .ok_or("Passport E2E omitted playback")?;
        assert!(playback.all_streams_protected());
        let selection = result
            .resolution
            .selection
            .as_ref()
            .ok_or("Passport E2E omitted selection")?;
        assert_eq!(
            selection.derive_content_key()?.hex(),
            "0123456789abcdef0123456789abcdef"
        );

        let sent = requests
            .lock()
            .map_err(|_| std::io::Error::other("Passport HTTP log"))?;
        assert_eq!(sent.len(), 7);
        assert_eq!(sent[0].0.method, "POST");
        assert!(sent[0].0.url.contains("/service/2/device_register/"));
        assert!(sent[0].0.headers.iter().any(|(key, _)| key == "X-Gorgon"));
        assert!(sent[0].0.headers.iter().any(|(key, _)| key == "X-SS-STUB"));
        assert_eq!(sent[1].0.method, "GET");
        assert!(sent[1].0.url.contains("/service/2/app_alert_check/"));
        assert!(sent[1].0.body.is_none());
        assert_eq!(sent[0].1.request_timeout_ms, 15_000);
        assert_eq!(sent[1].1.request_timeout_ms, 4_000);
        assert_eq!(sent[2].0.method, "GET");
        assert!(
            sent[2]
                .0
                .url
                .contains("/reading/bookapi/video_tab/video_model/v1/")
        );
        assert_eq!(sent[3].0.method, "POST");
        assert!(sent[3].0.url.contains("/service/2/device_register/"));
        assert_eq!(sent[4].0.method, "GET");
        assert!(sent[4].0.url.contains("/service/2/app_alert_check/"));
        assert_eq!(sent[4].1.request_timeout_ms, 4_000);
        assert_eq!(sent[5].0.method, "GET");
        assert!(
            sent[5]
                .0
                .url
                .contains("api5-normal-sinfonlineb.fqnovel.com")
        );
        assert!(
            sent[5]
                .0
                .url
                .contains("/reading/bookapi/video_tab/video_model/v1/")
        );
        assert_eq!(sent[6].0.method, "GET");
        assert!(
            sent[6]
                .0
                .url
                .contains("api5-normal-sinfonlinea.fqnovel.com")
        );
        assert!(
            sent[6]
                .0
                .url
                .contains("/reading/bookapi/video_tab/video_model/v1/")
        );
        assert!(
            result
                .resolution
                .diagnostics
                .attempts
                .iter()
                .any(|attempt| {
                    attempt.route == Some(PlaybackRoute::VideoTab)
                        && attempt.attempt == 1
                        && attempt.stage == "response"
                        && attempt.failure == Some(crate::PlaybackFailureKind::RouteUnavailable)
                        && attempt.http_status == 404
                })
        );
        assert!(
            result
                .resolution
                .diagnostics
                .attempts
                .iter()
                .any(|attempt| {
                    attempt.route == Some(PlaybackRoute::VideoTab)
                        && attempt.attempt == 2
                        && attempt.stage == "parsed"
                        && attempt.failure.is_none()
                        && attempt.http_status == 200
                })
        );

        let signed = signing_inputs
            .lock()
            .map_err(|_| std::io::Error::other("Passport signing log"))?;
        // Registration refreshes identity once; both VideoTab origin attempts
        // must share that same refreshed identity rather than rotate again.
        assert_eq!(signed.len(), 3);
        assert_ne!(signed[0].profile.device_id, profile.metadata.device_id);
        assert_ne!(signed[0].profile.device_id, signed[1].profile.device_id);
        assert_ne!(signed[0].profile.cdid, profile.metadata.cdid);
        assert_eq!(signed[1].profile.device_id, signed[2].profile.device_id);
        assert_eq!(signed[1].profile.cdid, signed[2].profile.cdid);
        Ok(())
    }

    #[test]
    fn m4e_fallback_chain() -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let signing_inputs = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let primary_model = serde_json::json!({
            "video_id": "video-primary-bytevc2-only",
            "media_type": "video",
            "video_duration": 61,
            "video_list": [{
                "main_url": "https://media.invalid/bytevc2-only.mp4",
                "video_meta": {
                    "definition": "2160p",
                    "codec_type": "bytevc2",
                    "vwidth": 2160,
                    "vheight": 3840,
                    "bitrate": 9000000
                }
            }]
        })
        .to_string();
        let fallback_model = serde_json::json!({
            "video_id": "video-fallback-h264",
            "media_type": "video",
            "video_duration": 61,
            "video_list": [{
                "main_url": "https://media.invalid/fallback.mp4",
                "video_meta": {
                    "definition": "720p",
                    "quality": "normal",
                    "codec_type": "h264",
                    "vwidth": 720,
                    "vheight": 1280,
                    "bitrate": 800000
                }
            }]
        })
        .to_string();
        let primary_response = serde_json::json!({
            "code": 0,
            "data": {
                "fallback_api": "https://play.fqnovel.com/fallback?signature=fixture",
                "video_model": primary_model
            }
        })
        .to_string()
        .into_bytes();
        let fallback_response = serde_json::json!({
            "code": 0,
            "data": {
                "video_model": fallback_model
            }
        })
        .to_string()
        .into_bytes();
        let responses = Arc::new(Mutex::new(VecDeque::from([
            (404, Vec::new()),
            (404, Vec::new()),
            (200, primary_response),
            (200, fallback_response),
        ])));
        let transport = V103PlaybackTransport::new(
            Arc::new(ScriptedRoundTripper {
                responses,
                requests: Arc::clone(&requests),
            }),
            V103Signer::new(TestBackend {
                inputs: Arc::clone(&signing_inputs),
                rewrite_path: false,
            }),
        );
        let protocol = crate::V103PlaybackProtocol::new();
        let budget = RequestBudget::new(16)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget)
            .with_max_response_bytes(64 * 1024);
        let result = resolver.resolve(
            &profile,
            "episode-m4-fallback",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );

        assert!(
            result.failure.is_none(),
            "resolver failure: {:?}",
            result.failure
        );
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::SingleV5)
        );
        assert!(result.resolution.diagnostics.fallback_used);
        assert_eq!(result.resolution.diagnostics.requests, 4);

        let playback = result
            .resolution
            .playback
            .as_ref()
            .ok_or_else(|| std::io::Error::other("resolver omitted fallback playback"))?;
        assert_eq!(playback.streams.len(), 1);
        assert_eq!(
            playback.streams[0].url,
            "https://media.invalid/fallback.mp4"
        );
        assert_eq!(playback.streams[0].codec, "h264");
        assert_eq!(playback.streams[0].definition, "720p");

        let selection = result
            .resolution
            .selection
            .as_ref()
            .ok_or_else(|| std::io::Error::other("resolver omitted fallback selection"))?;
        assert!(selection.key_material().is_none());
        assert!(selection.derive_content_key().is_err());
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

        let sent = requests
            .lock()
            .map_err(|_| std::io::Error::other("scripted HTTP lock"))?;
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[0].0.method, "GET");
        assert_eq!(sent[1].0.method, "GET");
        assert_eq!(sent[2].0.method, "POST");
        assert_eq!(sent[3].0.method, "GET");
        assert!(sent[3].0.url.contains("signature=fixture"));
        assert!(sent[3].0.url.contains("codec_type=1"));
        assert!(sent[3].0.url.contains("force_codec=h264"));
        assert!(sent[3].0.body.is_none());

        let signed = signing_inputs
            .lock()
            .map_err(|_| std::io::Error::other("scripted signing lock"))?;
        assert_eq!(signed.len(), 3);
        Ok(())
    }

    #[test]
    fn v103_terminal_http_statuses_do_not_downgrade_routes()
    -> Result<(), Box<dyn std::error::Error>> {
        for (status, expected_kind) in [
            (401, crate::PlaybackFailureKind::Authentication),
            (403, crate::PlaybackFailureKind::Authentication),
            (429, crate::PlaybackFailureKind::RateLimited),
            (500, crate::PlaybackFailureKind::Server),
            (503, crate::PlaybackFailureKind::Server),
        ] {
            let signing_inputs = Arc::new(Mutex::new(Vec::new()));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let responses = Arc::new(Mutex::new(VecDeque::from([(status, Vec::new())])));
            let transport = V103PlaybackTransport::new(
                Arc::new(ScriptedRoundTripper {
                    responses,
                    requests: Arc::clone(&requests),
                }),
                V103Signer::new(TestBackend {
                    inputs: Arc::clone(&signing_inputs),
                    rewrite_path: false,
                }),
            );
            let protocol = crate::V103PlaybackProtocol::new();
            let budget = RequestBudget::new(16)?;
            let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
            let result = resolver.resolve(
                &profile(),
                "episode-m4-terminal",
                &PlaybackOptions::default(),
                1_800_000_000_000,
                &CancellationToken::new(),
            );

            assert!(
                result.failure.is_some(),
                "HTTP status {status} unexpectedly resolved playback"
            );
            assert_eq!(result.resolution.diagnostics.requests, 1);
            assert_eq!(
                result.resolution.diagnostics.selected_route, None,
                "HTTP status {status} selected a route"
            );
            assert!(!result.resolution.diagnostics.fallback_used);
            let attempt = result
                .resolution
                .diagnostics
                .attempts
                .first()
                .ok_or_else(|| std::io::Error::other("missing terminal route diagnostic"))?;
            assert_eq!(attempt.route, Some(PlaybackRoute::VideoTab));
            assert_eq!(attempt.failure, Some(expected_kind));

            let sent = requests
                .lock()
                .map_err(|_| std::io::Error::other("terminal HTTP lock"))?;
            assert_eq!(sent.len(), 1, "HTTP status {status} triggered a downgrade");
            assert_eq!(sent[0].0.method, "GET");
            let signed = signing_inputs
                .lock()
                .map_err(|_| std::io::Error::other("terminal signing lock"))?;
            assert_eq!(signed.len(), 1);
        }
        Ok(())
    }
}
