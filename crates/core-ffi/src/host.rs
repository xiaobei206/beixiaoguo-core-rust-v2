//! Host-injected low-level HTTP and signing adapters for the mobile FFI.
//!
//! The host callback contract exchanges raw HTTP requests/responses and signing inputs;
//! callbacks must not manufacture final catalog/playback operation results. The host owns
//! the opaque context for the full client lifetime and must make callbacks thread-safe.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use core_model::{CoreError, DeviceProfile, ErrorCode};
use core_runtime::ManagedRoundTripper;
use core_runtime::protocol::{
    CancellationToken, HttpRequest, HttpResponse, RegistrationEnvelopeEncoder, RoundTripper,
    Signature, SignatureBackend, SigningFamily, SigningInput, TransportLimits,
    V103BuiltinSignatureBackend, V103RegistrationEnvelopeEncoder,
};
use serde::{Deserialize, Serialize};

pub(crate) const HOST_CALLBACKS_ABI_VERSION: u32 = 1;
const MAX_CALLBACK_OUTPUT_BYTES: usize = 12 * 1024 * 1024;
const MAX_SIGNING_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_CALLBACK_INPUT_BYTES: usize = 3 * 1024 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const MAX_HEADER_NAME_BYTES: usize = 128;
const MAX_HEADER_VALUE_BYTES: usize = 16 * 1024;

/// Return codes for host callbacks: 0 success, 1 unavailable, 2 timeout,
/// 3 cancelled, 4 size limit, 5 redirect rejected, all other values transport/signing error.
pub type BxgHostJsonCallback = unsafe extern "C" fn(
    context: *mut c_void,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_capacity: usize,
    output_len: *mut usize,
) -> i32;

/// Optional notification callbacks use the same opaque context.
pub type BxgHostVoidCallback = unsafe extern "C" fn(context: *mut c_void);

/// Versioned callback table. Every pointer in this table is copied during client creation.
/// The host must keep `context` valid and thread-safe until its `close` callback returns.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BxgHostCallbacks {
    pub abi_version: u32,
    pub struct_size: usize,
    pub context: *mut c_void,
    pub exchange: Option<BxgHostJsonCallback>,
    pub sign: Option<BxgHostJsonCallback>,
    /// Optional implementation for registration/heartbeat envelope encoding and X-SS-STUB.
    pub registration_encode: Option<BxgHostJsonCallback>,
    pub cancel_all: Option<BxgHostVoidCallback>,
    pub close: Option<BxgHostVoidCallback>,
}

/// Safe copied view of the caller-owned callback table. The unsafe Send/Sync contract is
/// justified only by the C ABI requirement that the context and callbacks are thread-safe.
pub struct CallbackHost {
    context: *mut c_void,
    exchange: Option<BxgHostJsonCallback>,
    sign: Option<BxgHostJsonCallback>,
    registration_encode: Option<BxgHostJsonCallback>,
    cancel_all: Option<BxgHostVoidCallback>,
    notifications: Sender<LifecycleNotification>,
    lifecycle: Arc<CallbackLifecycleShared>,
}

#[derive(Default)]
struct CallbackLifecycle {
    closing: bool,
    active_callbacks: usize,
    cancel_pending: bool,
    close_queued: bool,
    close_finished: bool,
}

struct CallbackLifecycleShared {
    state: Mutex<CallbackLifecycle>,
    changed: Condvar,
}

enum LifecycleNotification {
    CancelAll,
    Close,
}

// The host ABI requires its opaque context to be thread-safe for callbacks from
// native workers. This wrapper permits transferring that pointer to the single
// lifecycle-notification worker; ownership remains with the host until Close runs.
#[derive(Clone, Copy)]
struct CallbackContext(*mut c_void);

// Access through a method so the worker closure captures this Send wrapper as a
// whole, rather than capturing its raw-pointer field independently.
impl CallbackContext {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

unsafe impl Send for CallbackContext {}

struct CallbackLease<'a> {
    host: &'a CallbackHost,
}

impl Drop for CallbackLease<'_> {
    fn drop(&mut self) {
        self.host.finish_callback();
    }
}

unsafe impl Send for CallbackHost {}
unsafe impl Sync for CallbackHost {}

impl CallbackHost {
    pub fn new(callbacks: BxgHostCallbacks) -> Result<Arc<Self>, CoreError> {
        if callbacks.abi_version != HOST_CALLBACKS_ABI_VERSION
            || callbacks.struct_size < std::mem::size_of::<BxgHostCallbacks>()
            || callbacks.exchange.is_none()
        {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "ffi.host_callbacks",
            ));
        }

        let lifecycle = Arc::new(CallbackLifecycleShared {
            state: Mutex::new(CallbackLifecycle::default()),
            changed: Condvar::new(),
        });
        let worker_lifecycle = Arc::clone(&lifecycle);
        let (notifications, receiver) = mpsc::channel();
        let context = CallbackContext(callbacks.context);
        let cancel_callback = callbacks.cancel_all;
        let close_callback = callbacks.close;

        let worker = std::thread::Builder::new()
            .name("bxg-host-lifecycle".to_owned())
            .spawn(move || {
                while let Ok(notification) = receiver.recv() {
                    match notification {
                        LifecycleNotification::CancelAll => {
                            if let Some(callback) = cancel_callback {
                                // SAFETY: callback context ownership stays with Core
                                // until the ordered Close notification completes.
                                unsafe { callback(context.as_ptr()) };
                            }
                            let mut state = lock_callback_lifecycle(&worker_lifecycle);
                            state.cancel_pending = false;
                        }
                        LifecycleNotification::Close => {
                            if let Some(callback) = close_callback {
                                // SAFETY: Close is queued once, after all admitted JSON
                                // callbacks and earlier lifecycle notifications complete.
                                unsafe { callback(context.as_ptr()) };
                            }
                            let mut state = lock_callback_lifecycle(&worker_lifecycle);
                            state.close_finished = true;
                            worker_lifecycle.changed.notify_all();
                            break;
                        }
                    }
                }
            });

        if worker.is_err() {
            // Worker creation failed before ownership could be serviced asynchronously.
            // Release transferred host context rather than silently leaking it.
            if let Some(callback) = callbacks.close {
                // SAFETY: construction was accepted structurally and ownership transferred.
                unsafe { callback(callbacks.context) };
            }
            return Err(CoreError::new(
                ErrorCode::ConcurrencyLimit,
                "ffi.host_lifecycle_worker",
            ));
        }

        Ok(Arc::new(Self {
            context: callbacks.context,
            exchange: callbacks.exchange,
            sign: callbacks.sign,
            registration_encode: callbacks.registration_encode,
            cancel_all: callbacks.cancel_all,
            notifications,
            lifecycle,
        }))
    }

    fn call(
        &self,
        callback: Option<BxgHostJsonCallback>,
        input: &str,
        output_capacity: usize,
        operation: &'static str,
    ) -> Result<String, CoreError> {
        if input.len() > MAX_CALLBACK_INPUT_BYTES
            || output_capacity == 0
            || output_capacity > MAX_CALLBACK_OUTPUT_BYTES
        {
            return Err(CoreError::new(ErrorCode::ResponseTooLarge, operation));
        }
        let callback = callback.ok_or_else(|| {
            CoreError::new(
                if operation == "host.sign" {
                    ErrorCode::SignerUnavailable
                } else {
                    ErrorCode::ProtocolUnavailable
                },
                operation,
            )
        })?;
        let _lease = self.enter_callback(operation)?;
        let mut output = vec![0_u8; output_capacity];
        let mut output_len = 0_usize;
        let code = unsafe {
            callback(
                self.context,
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
                output.len(),
                &mut output_len,
            )
        };
        if code != 0 {
            if code == 1 && operation == "host.registration_encode" {
                return Err(CoreError::new(
                    ErrorCode::ProtocolUnavailable,
                    "host.registration_encode.unavailable",
                ));
            }
            if code == 1 && operation == "host.sign" {
                return Err(CoreError::new(
                    ErrorCode::SignerUnavailable,
                    "host.sign.unavailable",
                ));
            }
            return Err(callback_error(code, operation));
        }
        if output_len > output.len() {
            return Err(CoreError::new(ErrorCode::ResponseTooLarge, operation));
        }
        output.truncate(output_len);
        String::from_utf8(output).map_err(|_| CoreError::new(ErrorCode::Protocol, operation))
    }

    pub fn exchange(&self, input: &str, output_capacity: usize) -> Result<String, CoreError> {
        self.call(self.exchange, input, output_capacity, "host.exchange")
    }

    pub fn sign(&self, input: &str) -> Result<String, CoreError> {
        self.call(self.sign, input, MAX_SIGNING_OUTPUT_BYTES, "host.sign")
    }

    pub fn encode_registration(&self, input: &str) -> Result<String, CoreError> {
        self.call(
            self.registration_encode,
            input,
            2 * 1024 * 1024,
            "host.registration_encode",
        )
    }

    fn enter_callback(&self, operation: &'static str) -> Result<CallbackLease<'_>, CoreError> {
        let mut lifecycle = lock_callback_lifecycle(&self.lifecycle);
        if lifecycle.closing {
            return Err(CoreError::new(ErrorCode::Canceled, operation));
        }
        lifecycle.active_callbacks = lifecycle
            .active_callbacks
            .checked_add(1)
            .ok_or_else(|| CoreError::new(ErrorCode::ConcurrencyLimit, operation))?;
        Ok(CallbackLease { host: self })
    }

    fn finish_callback(&self) {
        let queue_close = {
            let mut lifecycle = lock_callback_lifecycle(&self.lifecycle);
            lifecycle.active_callbacks = lifecycle.active_callbacks.saturating_sub(1);
            if lifecycle.closing && lifecycle.active_callbacks == 0 && !lifecycle.close_queued {
                lifecycle.close_queued = true;
                true
            } else {
                false
            }
        };
        if queue_close {
            let _ = self.notifications.send(LifecycleNotification::Close);
        }
    }

    pub fn cancel_all(&self) {
        let mut lifecycle = lock_callback_lifecycle(&self.lifecycle);
        if lifecycle.closing || self.cancel_all.is_none() || lifecycle.cancel_pending {
            return;
        }
        lifecycle.cancel_pending = true;
        if self
            .notifications
            .send(LifecycleNotification::CancelAll)
            .is_err()
        {
            lifecycle.cancel_pending = false;
        }
    }

    pub fn close(&self) {
        let queue_close = {
            let mut lifecycle = lock_callback_lifecycle(&self.lifecycle);
            if lifecycle.closing {
                false
            } else {
                lifecycle.closing = true;
                if lifecycle.active_callbacks == 0 && !lifecycle.close_queued {
                    lifecycle.close_queued = true;
                    true
                } else {
                    false
                }
            }
        };
        if queue_close {
            let _ = self.notifications.send(LifecycleNotification::Close);
        }
    }

    /// Waits only for the remaining caller-provided budget; callback code runs on
    /// the lifecycle worker and may legitimately finish after this returns false.
    pub fn wait_for_close(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock_callback_lifecycle(&self.lifecycle);
        loop {
            if state.close_finished {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match self.lifecycle.changed.wait_timeout(state, remaining) {
                Ok((next, result)) => {
                    state = next;
                    if result.timed_out() && !state.close_finished {
                        return false;
                    }
                }
                Err(poisoned) => {
                    let (next, _) = poisoned.into_inner();
                    state = next;
                }
            }
        }
    }
}

impl Drop for CallbackHost {
    fn drop(&mut self) {
        self.close();
    }
}

fn lock_callback_lifecycle(shared: &CallbackLifecycleShared) -> MutexGuard<'_, CallbackLifecycle> {
    match shared.state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn callback_error(code: i32, operation: &'static str) -> CoreError {
    let error = match code {
        1 => ErrorCode::ProtocolUnavailable,
        2 => ErrorCode::Timeout,
        3 => ErrorCode::Canceled,
        4 => ErrorCode::ResponseTooLarge,
        5 => ErrorCode::RedirectRejected,
        _ if operation == "host.sign" => ErrorCode::SignerUnavailable,
        _ => ErrorCode::Transport,
    };
    CoreError::new(error, operation)
}

#[derive(Clone)]
pub struct CallbackRoundTripper {
    host: Option<Arc<CallbackHost>>,
    native: Option<Arc<core_runtime::native_http::NativeHttpTransport>>,
    closed: Arc<AtomicBool>,
    timeout_ms: Arc<AtomicU64>,
}

impl CallbackRoundTripper {
    pub fn new(host: Option<Arc<CallbackHost>>, timeout_ms: Arc<AtomicU64>) -> Self {
        Self {
            host,
            native: None,
            closed: Arc::new(AtomicBool::new(false)),
            timeout_ms,
        }
    }

    /// Creates the production transport with Rust-owned HTTP networking.
    pub fn new_native(
        timeout_ms: Arc<AtomicU64>,
        config: core_runtime::native_http::NativeHttpConfig,
    ) -> Result<Self, CoreError> {
        let native = core_runtime::native_http::NativeHttpTransport::new(config)?;
        Ok(Self {
            host: None,
            native: Some(Arc::new(native)),
            closed: Arc::new(AtomicBool::new(false)),
            timeout_ms,
        })
    }

    pub fn reset_native_pool(&self) -> Result<(), CoreError> {
        match &self.native {
            Some(native) => native.reset_pool(),
            None => Ok(()),
        }
    }

    pub(crate) fn native_transport(
        &self,
    ) -> Option<&Arc<core_runtime::native_http::NativeHttpTransport>> {
        self.native.as_ref()
    }
}

#[derive(Serialize)]
struct HostRegistrationEncodeRequest<'a> {
    operation: &'static str,
    generated_at_unix_ms: i64,
    profile: &'a DeviceProfile,
}

#[derive(Serialize)]
struct HostRegistrationStubRequest<'a> {
    operation: &'static str,
    body_base64: &'a str,
}

#[derive(Deserialize)]
struct HostRegistrationEncodeResponse {
    #[serde(default)]
    body_base64: String,
}

#[derive(Deserialize)]
struct HostRegistrationStubResponse {
    x_ss_stub: String,
}

/// Uses the host registration encoder when one is configured, otherwise falls back to
/// Rust's built-in V103 registration/heartbeat encoder. The callback returns encoded
/// request material only; it must not manufacture final API results. Errors from a
/// configured callback are never masked by the built-in fallback.
#[derive(Clone)]
pub struct CallbackRegistrationEncoder {
    host: Option<Arc<CallbackHost>>,
}

impl CallbackRegistrationEncoder {
    pub fn new(host: impl Into<Option<Arc<CallbackHost>>>) -> Self {
        Self { host: host.into() }
    }

    fn encode_body(
        &self,
        operation: &'static str,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError> {
        let input = HostRegistrationEncodeRequest {
            operation,
            generated_at_unix_ms,
            profile,
        };
        let source = serde_json::to_string(&input)
            .map_err(|_| CoreError::new(ErrorCode::Protocol, "host.registration.serialize"))?;
        let host = self.host.as_ref().ok_or_else(|| {
            CoreError::new(ErrorCode::ProtocolUnavailable, "host.registration_encode")
        })?;
        let response = host.encode_registration(&ascii_json(&source))?;
        let parsed: HostRegistrationEncodeResponse =
            serde_json::from_str(&response).map_err(|_| {
                CoreError::new(ErrorCode::DeviceRegistration, "host.registration.response")
            })?;
        let body =
            base64_decode_bounded(&parsed.body_base64, 1024 * 1024, "host.registration.body")?;
        if body.is_empty() {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "host.registration.empty",
            ));
        }
        Ok(body)
    }
}

impl RegistrationEnvelopeEncoder for CallbackRegistrationEncoder {
    fn encode_registration(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError> {
        if self
            .host
            .as_ref()
            .is_none_or(|host| host.registration_encode.is_none())
        {
            return V103RegistrationEnvelopeEncoder
                .encode_registration(profile, generated_at_unix_ms);
        }
        match self.encode_body("encode_registration", profile, generated_at_unix_ms) {
            Err(error) if error.op() == "host.registration_encode.unavailable" => {
                V103RegistrationEnvelopeEncoder.encode_registration(profile, generated_at_unix_ms)
            }
            result => result,
        }
    }

    fn encode_heartbeat(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError> {
        if self
            .host
            .as_ref()
            .is_none_or(|host| host.registration_encode.is_none())
        {
            return V103RegistrationEnvelopeEncoder.encode_heartbeat(profile, generated_at_unix_ms);
        }
        match self.encode_body("encode_heartbeat", profile, generated_at_unix_ms) {
            Err(error) if error.op() == "host.registration_encode.unavailable" => {
                V103RegistrationEnvelopeEncoder.encode_heartbeat(profile, generated_at_unix_ms)
            }
            result => result,
        }
    }

    fn x_ss_stub(&self, body: &[u8]) -> Result<String, CoreError> {
        if self
            .host
            .as_ref()
            .is_none_or(|host| host.registration_encode.is_none())
        {
            return V103RegistrationEnvelopeEncoder.x_ss_stub(body);
        }
        let body_base64 = base64_encode(body);
        let input = HostRegistrationStubRequest {
            operation: "x_ss_stub",
            body_base64: &body_base64,
        };
        let source = serde_json::to_string(&input)
            .map_err(|_| CoreError::new(ErrorCode::Protocol, "host.registration_stub.serialize"))?;
        let host = self.host.as_ref().ok_or_else(|| {
            CoreError::new(ErrorCode::ProtocolUnavailable, "host.registration_encode")
        })?;
        let response = match host.encode_registration(&ascii_json(&source)) {
            Err(error) if error.op() == "host.registration_encode.unavailable" => {
                return V103RegistrationEnvelopeEncoder.x_ss_stub(body);
            }
            result => result?,
        };
        let parsed: HostRegistrationStubResponse =
            serde_json::from_str(&response).map_err(|_| {
                CoreError::new(
                    ErrorCode::DeviceRegistration,
                    "host.registration_stub.response",
                )
            })?;
        if parsed.x_ss_stub.len() != 32
            || !parsed
                .x_ss_stub
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_lowercase())
        {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "host.registration_stub.invalid",
            ));
        }
        Ok(parsed.x_ss_stub)
    }
}

#[derive(Serialize)]
struct HostExchangeRequest<'a> {
    method: &'a str,
    url: &'a str,
    headers: &'a [(String, String)],
    body_base64: Option<String>,
    signed: bool,
    timeout_ms: u64,
    max_response_body_bytes: usize,
    max_request_body_bytes: usize,
    max_redirects: usize,
}

#[derive(Deserialize)]
struct HostExchangeResponse {
    status: u16,
    #[serde(default)]
    final_url: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    body_base64: String,
}

impl RoundTripper for CallbackRoundTripper {
    fn round_trip(
        &self,
        request: &HttpRequest,
        cancellation: &CancellationToken,
        deadline: Instant,
        limits: TransportLimits,
    ) -> Result<HttpResponse, CoreError> {
        if cancellation.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "host.exchange"));
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(ErrorCode::Canceled, "host.exchange.closed"));
        }
        if let Some(native) = &self.native {
            let configured_timeout = Duration::from_millis(self.timeout_ms.load(Ordering::Acquire));
            let configured_deadline = Instant::now()
                .checked_add(configured_timeout)
                .unwrap_or(deadline);
            return native.round_trip(
                request,
                cancellation,
                deadline.min(configured_deadline),
                limits,
            );
        }
        let host = self
            .host
            .as_ref()
            .ok_or_else(|| CoreError::new(ErrorCode::ProtocolUnavailable, "host.exchange"))?;
        if request.url.len() > 8192
            || request.headers.len() > MAX_HEADER_COUNT
            || request
                .body
                .as_ref()
                .is_some_and(|body| body.len() > limits.max_request_body_bytes)
        {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "host.exchange.request",
            ));
        }
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        let remaining_ms = u64::try_from(remaining_ms).unwrap_or(u64::MAX);
        let timeout_ms = limits
            .request_timeout_ms
            .min(remaining_ms)
            .min(self.timeout_ms.load(Ordering::Acquire));
        if timeout_ms == 0 {
            return Err(CoreError::new(ErrorCode::Timeout, "host.exchange"));
        }
        let request_json = HostExchangeRequest {
            method: &request.method,
            url: &request.url,
            headers: &request.headers,
            body_base64: request.body.as_ref().map(|body| base64_encode(body)),
            signed: request.signed,
            timeout_ms,
            max_response_body_bytes: limits.max_response_body_bytes,
            max_request_body_bytes: limits.max_request_body_bytes,
            max_redirects: 0,
        };
        let serialized = serde_json::to_string(&request_json)
            .map_err(|_| CoreError::new(ErrorCode::Protocol, "host.exchange.serialize"))?;
        let serialized = ascii_json(&serialized);
        let output_capacity = base64_encoded_len(limits.max_response_body_bytes)
            .saturating_add(512 * 1024)
            .clamp(64 * 1024, MAX_CALLBACK_OUTPUT_BYTES);
        let response_json = host.exchange(&serialized, output_capacity)?;
        let response: HostExchangeResponse = serde_json::from_str(&response_json)
            .map_err(|_| CoreError::new(ErrorCode::Protocol, "host.exchange.response"))?;
        if !(100..=599).contains(&response.status) {
            return Err(CoreError::new(ErrorCode::Protocol, "host.exchange.status"));
        }
        let final_url = if response.final_url.is_empty() {
            request.url.clone()
        } else {
            response.final_url
        };
        if final_url != request.url {
            return Err(CoreError::new(
                ErrorCode::RedirectRejected,
                "host.exchange.redirect",
            ));
        }
        validate_headers(&response.headers, "host.exchange.headers")?;
        let body = base64_decode_bounded(
            &response.body_base64,
            limits.max_response_body_bytes,
            "host.exchange.body",
        )?;
        if cancellation.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "host.exchange"));
        }
        Ok(HttpResponse {
            status: response.status,
            final_url,
            headers: response.headers,
            body,
        })
    }
}

impl ManagedRoundTripper for CallbackRoundTripper {
    fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            if let Some(native) = &self.native {
                native.close();
            }
            if let Some(host) = &self.host {
                host.close();
            }
        }
    }
}

#[derive(Clone)]
pub struct CallbackSignatureBackend {
    host: Option<Arc<CallbackHost>>,
    builtin: Arc<V103BuiltinSignatureBackend>,
}

impl CallbackSignatureBackend {
    pub fn with_builtin(
        host: Option<Arc<CallbackHost>>,
        builtin: Arc<V103BuiltinSignatureBackend>,
    ) -> Self {
        Self { host, builtin }
    }
}

#[derive(Serialize)]
struct HostSigningRequest<'a> {
    method: &'a str,
    url: &'a str,
    body_is_nil: bool,
    body_base64: Option<String>,
    profile: &'a DeviceProfile,
    family: &'static str,
}

#[derive(Deserialize)]
struct HostSigningResponse {
    url: String,
    headers: Vec<(String, String)>,
}

impl SignatureBackend for CallbackSignatureBackend {
    fn sign(
        &self,
        input: &SigningInput,
        cancel: &CancellationToken,
    ) -> Result<Signature, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "host.sign"));
        }
        let Some(host) = self.host.as_ref() else {
            return self.builtin.sign(input, cancel);
        };
        if host.sign.is_none() {
            return self.builtin.sign(input, cancel);
        }
        let family = match input.family {
            SigningFamily::Legacy => "legacy",
            SigningFamily::MobileSignV3 => "mobile_sign_v3",
            SigningFamily::PlaybackV5 => "playback_v5",
        };
        let request = HostSigningRequest {
            method: &input.method,
            url: &input.url,
            body_is_nil: input.body.is_none(),
            body_base64: input.body.as_ref().map(|body| base64_encode(body)),
            profile: &input.profile,
            family,
        };
        let serialized = serde_json::to_string(&request)
            .map_err(|_| CoreError::new(ErrorCode::Protocol, "host.sign.serialize"))?;
        let serialized = ascii_json(&serialized);
        let response_json = match host.sign(&serialized) {
            Ok(response) => response,
            Err(error) if error.op() == "host.sign.unavailable" => {
                return self.builtin.sign(input, cancel);
            }
            Err(error) => return Err(error),
        };
        let response: HostSigningResponse = serde_json::from_str(&response_json)
            .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "host.sign.response"))?;
        if response.url.is_empty()
            || response.url.len() > 8192
            || response.headers.len() > MAX_HEADER_COUNT
        {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "host.sign.result",
            ));
        }
        validate_headers(&response.headers, "host.sign.headers")?;
        if cancel.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "host.sign"));
        }
        Ok(Signature {
            url: response.url,
            headers: response.headers,
        })
    }
}

fn validate_headers(
    headers: &[(String, String)],
    operation: &'static str,
) -> Result<(), CoreError> {
    if headers.len() > MAX_HEADER_COUNT
        || headers.iter().any(|(name, value)| {
            name.is_empty()
                || name.len() > MAX_HEADER_NAME_BYTES
                || value.len() > MAX_HEADER_VALUE_BYTES
                || name.chars().any(char::is_control)
                || value.chars().any(char::is_control)
                || name.contains(':')
        })
    {
        return Err(CoreError::new(ErrorCode::Protocol, operation));
    }
    Ok(())
}

fn ascii_json(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    for ch in source.chars() {
        if ch.is_ascii() {
            output.push(ch);
        } else {
            let mut encoded = [0_u16; 2];
            for unit in ch.encode_utf16(&mut encoded).iter() {
                output.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    output
}

fn base64_encoded_len(length: usize) -> usize {
    (length.saturating_add(2) / 3).saturating_mul(4)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(base64_encoded_len(input.len()));
    for chunk in input.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        output.push(TABLE[usize::from(a >> 2)] as char);
        output.push(TABLE[usize::from(((a & 0x03) << 4) | (b >> 4))] as char);
        output.push(if chunk.len() > 1 {
            TABLE[usize::from(((b & 0x0f) << 2) | (c >> 6))] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[usize::from(c & 0x3f)] as char
        } else {
            '='
        });
    }
    output
}

fn base64_decode_bounded(
    input: &str,
    maximum: usize,
    operation: &'static str,
) -> Result<Vec<u8>, CoreError> {
    if input.len() % 4 != 0 || input.len() > base64_encoded_len(maximum).saturating_add(4) {
        return Err(CoreError::new(ErrorCode::ResponseTooLarge, operation));
    }
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let mut output = Vec::with_capacity(input.len() / 4 * 3);
    let chunks = input.as_bytes().chunks_exact(4);
    let count = input.len() / 4;
    for (index, chunk) in chunks.enumerate() {
        let final_chunk = index + 1 == count;
        let a =
            base64_value(chunk[0]).ok_or_else(|| CoreError::new(ErrorCode::Protocol, operation))?;
        let b =
            base64_value(chunk[1]).ok_or_else(|| CoreError::new(ErrorCode::Protocol, operation))?;
        let (c, d, padding) = match (chunk[2], chunk[3]) {
            (b'=', b'=') if final_chunk => (0, 0, 2),
            (byte, b'=') if final_chunk => (
                base64_value(byte).ok_or_else(|| CoreError::new(ErrorCode::Protocol, operation))?,
                0,
                1,
            ),
            (byte_c, byte_d) => (
                base64_value(byte_c)
                    .ok_or_else(|| CoreError::new(ErrorCode::Protocol, operation))?,
                base64_value(byte_d)
                    .ok_or_else(|| CoreError::new(ErrorCode::Protocol, operation))?,
                0,
            ),
        };
        if !final_chunk && (chunk[2] == b'=' || chunk[3] == b'=') {
            return Err(CoreError::new(ErrorCode::Protocol, operation));
        }
        let combined =
            (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        output.push((combined >> 16) as u8);
        if padding < 2 {
            output.push((combined >> 8) as u8);
        }
        if padding == 0 {
            output.push(combined as u8);
        }
        if output.len() > maximum {
            return Err(CoreError::new(ErrorCode::ResponseTooLarge, operation));
        }
    }
    Ok(output)
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{ascii_json, base64_decode_bounded, base64_encode};

    #[test]
    fn base64_round_trips_binary_payloads() -> Result<(), Box<dyn std::error::Error>> {
        for payload in [
            Vec::new(),
            vec![0],
            vec![0, 255],
            vec![1, 2, 3],
            b"synthetic-body".to_vec(),
        ] {
            let encoded = base64_encode(&payload);
            assert_eq!(base64_decode_bounded(&encoded, 1024, "test")?, payload);
        }
        Ok(())
    }

    #[test]
    fn base64_rejects_padding_and_resource_violations() {
        assert!(base64_decode_bounded("a===", 1024, "test").is_err());
        assert!(base64_decode_bounded("AA==", 0, "test").is_err());
    }

    #[test]
    fn callback_input_is_ascii_without_changing_json_semantics()
    -> Result<(), Box<dyn std::error::Error>> {
        let encoded = ascii_json(r#"{"title":"红果 免费"}"#);
        assert!(encoded.is_ascii());
        let round_trip: serde_json::Value = serde_json::from_str(&encoded)?;
        assert_eq!(round_trip["title"].as_str(), Some("红果 免费"));
        Ok(())
    }
}

#[cfg(test)]
mod callback_ownership_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    unsafe extern "C" fn unused_json_callback(
        _context: *mut c_void,
        _input: *const u8,
        _input_len: usize,
        _output: *mut u8,
        _output_capacity: usize,
        _output_len: *mut usize,
    ) -> i32 {
        1
    }

    unsafe extern "C" fn count_close(context: *mut c_void) {
        if !context.is_null() {
            // SAFETY: the test keeps this AtomicUsize alive until the host is dropped.
            let count = unsafe { &*(context as *const AtomicUsize) };
            count.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn close_callback_runs_once_for_explicit_close_and_final_drop() -> Result<(), CoreError> {
        let close_count = AtomicUsize::new(0);
        let callbacks = BxgHostCallbacks {
            abi_version: HOST_CALLBACKS_ABI_VERSION,
            struct_size: std::mem::size_of::<BxgHostCallbacks>(),
            context: &close_count as *const AtomicUsize as *mut c_void,
            exchange: Some(unused_json_callback),
            sign: Some(unused_json_callback),
            registration_encode: None,
            cancel_all: None,
            close: Some(count_close),
        };
        let host = CallbackHost::new(callbacks)?;
        host.close();
        assert!(host.wait_for_close(Duration::from_secs(1)));
        drop(host);
        assert_eq!(close_count.load(Ordering::SeqCst), 1);
        Ok(())
    }
}

#[cfg(test)]
mod callback_lifecycle_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    unsafe extern "C" fn unavailable_json_callback(
        _context: *mut c_void,
        _input: *const u8,
        _input_len: usize,
        _output: *mut u8,
        _output_capacity: usize,
        _output_len: *mut usize,
    ) -> i32 {
        1
    }

    struct BlockingContext {
        entered: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
        close_count: AtomicUsize,
        cancel_count: AtomicUsize,
        cancel_finished: std::sync::mpsc::Sender<()>,
    }

    unsafe extern "C" fn blocking_exchange(
        context: *mut c_void,
        _input: *const u8,
        _input_len: usize,
        output: *mut u8,
        output_capacity: usize,
        output_len: *mut usize,
    ) -> i32 {
        if context.is_null() || output.is_null() || output_len.is_null() || output_capacity < 2 {
            return 4;
        }
        // SAFETY: the test owns BlockingContext until the host is dropped.
        let state = unsafe { &*(context as *const BlockingContext) };
        if state.entered.send(()).is_err() {
            return 3;
        }
        let released = match state.release.lock() {
            Ok(receiver) => receiver.recv().is_ok(),
            Err(poisoned) => poisoned.into_inner().recv().is_ok(),
        };
        if !released {
            return 3;
        }
        // SAFETY: the callback caller provided an output buffer of at least two bytes.
        unsafe {
            *output = b'{';
            *output.add(1) = b'}';
            *output_len = 2;
        }
        0
    }

    unsafe extern "C" fn count_blocking_cancel(context: *mut c_void) {
        if !context.is_null() {
            // SAFETY: the test owns BlockingContext until the host is dropped.
            let state = unsafe { &*(context as *const BlockingContext) };
            state.cancel_count.fetch_add(1, Ordering::SeqCst);
            let _ = state.cancel_finished.send(());
        }
    }

    unsafe extern "C" fn count_blocking_close(context: *mut c_void) {
        if !context.is_null() {
            // SAFETY: the test owns BlockingContext until the host is dropped.
            let state = unsafe { &*(context as *const BlockingContext) };
            state.close_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn cancel_remains_admissible_and_close_defers_context_release_until_callback_drains()
    -> Result<(), Box<dyn std::error::Error>> {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (cancel_finished_tx, cancel_finished_rx) = std::sync::mpsc::channel();
        let context = Box::new(BlockingContext {
            entered: entered_tx,
            release: Mutex::new(release_rx),
            close_count: AtomicUsize::new(0),
            cancel_count: AtomicUsize::new(0),
            cancel_finished: cancel_finished_tx,
        });
        let context_pointer = (&*context as *const BlockingContext) as *mut c_void;
        let callbacks = BxgHostCallbacks {
            abi_version: HOST_CALLBACKS_ABI_VERSION,
            struct_size: std::mem::size_of::<BxgHostCallbacks>(),
            context: context_pointer,
            exchange: Some(blocking_exchange),
            sign: Some(unavailable_json_callback),
            registration_encode: None,
            cancel_all: Some(count_blocking_cancel),
            close: Some(count_blocking_close),
        };
        let host = CallbackHost::new(callbacks)?;
        let worker_host = Arc::clone(&host);
        let worker = std::thread::spawn(move || worker_host.exchange("{}", 2));
        entered_rx.recv()?;

        // A concurrent Cancel reaches its callback without waiting for the blocked exchange.
        host.cancel_all();
        cancel_finished_rx.recv_timeout(Duration::from_secs(1))?;
        assert_eq!(context.cancel_count.load(Ordering::SeqCst), 1);

        // Closing stops new callback admission but must not release the active context yet.
        host.close();
        assert_eq!(context.cancel_count.load(Ordering::SeqCst), 1);
        assert_eq!(context.close_count.load(Ordering::SeqCst), 0);
        assert!(host.exchange("{}", 2).is_err());

        release_tx.send(())?;
        assert_eq!(
            worker
                .join()
                .map_err(|_| std::io::Error::other("callback worker panicked"))??,
            "{}"
        );
        assert!(host.wait_for_close(Duration::from_secs(1)));
        assert_eq!(context.close_count.load(Ordering::SeqCst), 1);
        drop(host);
        assert_eq!(context.close_count.load(Ordering::SeqCst), 1);
        Ok(())
    }
}

#[cfg(test)]
mod registration_encoder_fallback_tests {
    use super::*;
    use core_runtime::protocol::V103RegistrationEnvelopeEncoder;
    use serde_json::{Value, json};
    use std::ptr;

    const SYNTHETIC_STUB: &str = "0123456789ABCDEF0123456789ABCDEF";

    unsafe extern "C" fn unavailable_json(
        _context: *mut c_void,
        _input: *const u8,
        _input_len: usize,
        _output: *mut u8,
        _output_capacity: usize,
        _output_len: *mut usize,
    ) -> i32 {
        1
    }

    unsafe extern "C" fn failing_registration_json(
        _context: *mut c_void,
        _input: *const u8,
        _input_len: usize,
        _output: *mut u8,
        _output_capacity: usize,
        _output_len: *mut usize,
    ) -> i32 {
        6
    }

    unsafe extern "C" fn registration_encoder_callback(
        _context: *mut c_void,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        output_capacity: usize,
        output_len: *mut usize,
    ) -> i32 {
        if input.is_null() || output.is_null() || output_len.is_null() {
            return 4;
        }
        // SAFETY: the callback contract supplies an input pointer valid for input_len bytes.
        let input = unsafe { std::slice::from_raw_parts(input, input_len) };
        let request: Value = match serde_json::from_slice(input) {
            Ok(value) => value,
            Err(_) => return 2,
        };
        let operation = match request.get("operation").and_then(Value::as_str) {
            Some(value) => value,
            None => return 2,
        };
        let response = match operation {
            "encode_registration" => json!({
                "body_base64": super::base64_encode(b"host-registration")
            }),
            "encode_heartbeat" => json!({
                "body_base64": super::base64_encode(b"host-heartbeat")
            }),
            "x_ss_stub" => json!({ "x_ss_stub": SYNTHETIC_STUB }),
            _ => return 1,
        };
        let encoded = match serde_json::to_vec(&response) {
            Ok(value) => value,
            Err(_) => return 2,
        };
        if encoded.len() > output_capacity {
            return 4;
        }
        // SAFETY: output is non-null and output_capacity was checked above.
        unsafe {
            ptr::copy_nonoverlapping(encoded.as_ptr(), output, encoded.len());
            *output_len = encoded.len();
        }
        0
    }

    fn test_profile(registered: bool) -> Result<DeviceProfile, serde_json::Error> {
        let (device_id, install_id) = if registered {
            ("7100000000000011", "7200000000000022")
        } else {
            ("", "")
        };
        serde_json::from_str(&format!(
            r#"{{"schema_version":1,"device":{{"brand":"Synthetic","model":"Model-X","os_version":"17","os_api":35,"build":"BUILD.123","resolution":"2400*1080","dpi":420,"channel":"demo"}},"cdid":"synthetic-cdid","openudid":"synthetic-openudid","clientudid":"synthetic-clientudid","oaid":"synthetic-oaid","req_id":"synthetic-request-id","device_id_str":"{device_id}","install_id_str":"{install_id}","created_at":"2026-12-06T06:00:00Z"}}"#
        ))
    }

    fn test_host(
        registration_encode: Option<BxgHostJsonCallback>,
    ) -> Result<Arc<CallbackHost>, CoreError> {
        CallbackHost::new(BxgHostCallbacks {
            abi_version: HOST_CALLBACKS_ABI_VERSION,
            struct_size: std::mem::size_of::<BxgHostCallbacks>(),
            context: ptr::null_mut(),
            exchange: Some(unavailable_json),
            sign: Some(unavailable_json),
            registration_encode,
            cancel_all: None,
            close: None,
        })
    }

    fn finish_host(host: &CallbackHost) {
        host.close();
        assert!(host.wait_for_close(Duration::from_secs(1)));
    }

    #[test]
    fn missing_registration_callback_uses_the_builtin_v103_encoder()
    -> Result<(), Box<dyn std::error::Error>> {
        let host = test_host(None)?;
        let encoder = CallbackRegistrationEncoder::new(Arc::clone(&host));
        let builtin = V103RegistrationEnvelopeEncoder;
        let timestamp = 1_796_292_672_345;
        let anonymous = test_profile(false)?;
        let registered = test_profile(true)?;

        let registration = encoder.encode_registration(&anonymous, timestamp)?;
        assert_eq!(
            registration,
            builtin.encode_registration(&anonymous, timestamp)?
        );
        let heartbeat = encoder.encode_heartbeat(&registered, timestamp)?;
        assert_eq!(heartbeat, builtin.encode_heartbeat(&registered, timestamp)?);
        assert_eq!(
            encoder.x_ss_stub(&registration)?,
            builtin.x_ss_stub(&registration)?
        );
        assert!(registration.starts_with(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]));
        assert!(heartbeat.starts_with(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]));

        finish_host(&host);

        // Mobile bridges can supply a callback that reports the standard unavailable
        // status when an optional override is not implemented.
        let host = test_host(Some(unavailable_json))?;
        let encoder = CallbackRegistrationEncoder::new(Arc::clone(&host));
        assert_eq!(
            encoder.encode_registration(&anonymous, timestamp)?,
            builtin.encode_registration(&anonymous, timestamp)?
        );
        assert_eq!(
            encoder.encode_heartbeat(&registered, timestamp)?,
            builtin.encode_heartbeat(&registered, timestamp)?
        );
        assert_eq!(
            encoder.x_ss_stub(&registration)?,
            builtin.x_ss_stub(&registration)?
        );
        finish_host(&host);
        Ok(())
    }

    #[test]
    fn configured_registration_callback_remains_authoritative()
    -> Result<(), Box<dyn std::error::Error>> {
        let host = test_host(Some(registration_encoder_callback))?;
        let encoder = CallbackRegistrationEncoder::new(Arc::clone(&host));
        let anonymous = test_profile(false)?;
        let registered = test_profile(true)?;

        assert_eq!(
            encoder.encode_registration(&anonymous, 1_796_292_672_345)?,
            b"host-registration"
        );
        assert_eq!(
            encoder.encode_heartbeat(&registered, 1_796_292_672_345)?,
            b"host-heartbeat"
        );
        assert_eq!(encoder.x_ss_stub(b"synthetic")?, SYNTHETIC_STUB);

        finish_host(&host);
        Ok(())
    }

    #[test]
    fn configured_registration_callback_errors_are_not_hidden_by_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let host = test_host(Some(failing_registration_json))?;
        let encoder = CallbackRegistrationEncoder::new(Arc::clone(&host));
        let anonymous = test_profile(false)?;

        assert!(
            encoder
                .encode_registration(&anonymous, 1_796_292_672_345)
                .is_err()
        );
        finish_host(&host);
        Ok(())
    }
}
