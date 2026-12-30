//! Native Tokio + Reqwest transport for API exchanges and async media streams.
//!
//! API requests retain the synchronous RoundTripper contract. Media playback uses
//! a separate client with transparent decompression disabled and no whole-body timeout.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use core_model::{CoreError, ErrorCode};
use core_protocol::{CancellationToken, HttpRequest, HttpResponse, RoundTripper, TransportLimits};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;
use tokio::runtime::Runtime as TokioRuntime;

use crate::ManagedRoundTripper;

static SHARED_RUNTIME: OnceLock<Arc<TokioRuntime>> = OnceLock::new();

#[derive(Clone, Debug)]
pub struct NativeHttpConfig {
    pub connect_timeout: Duration,
    pub pool_idle_timeout: Duration,
    pub pool_max_idle_per_host: usize,
    pub tcp_keepalive: Duration,
    pub proxy_url: Option<String>,
}

impl Default for NativeHttpConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            pool_idle_timeout: Duration::from_secs(60),
            pool_max_idle_per_host: 32,
            tcp_keepalive: Duration::from_secs(30),
            proxy_url: None,
        }
    }
}

pub struct NativeHttpTransport {
    runtime: Arc<TokioRuntime>,
    config: NativeHttpConfig,
    client: RwLock<reqwest::Client>,
    media_client: RwLock<reqwest::Client>,
    closed: AtomicBool,
    close_token: CancellationToken,
}

impl NativeHttpTransport {
    pub fn new(config: NativeHttpConfig) -> Result<Self, CoreError> {
        let runtime = shared_runtime()?;
        let client = build_reqwest_client(&config, true, false)?;
        let media_client = build_reqwest_client(&config, false, true)?;
        Ok(Self {
            runtime,
            config,
            client: RwLock::new(client),
            media_client: RwLock::new(media_client),
            closed: AtomicBool::new(false),
            close_token: CancellationToken::default(),
        })
    }

    pub fn client(&self) -> Result<reqwest::Client, CoreError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(ErrorCode::Canceled, "native_http.closed"));
        }
        let guard = match self.client.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        Ok(guard.clone())
    }

    /// Media client for byte-exact range streaming (no transparent decompression).
    pub fn media_client(&self) -> Result<reqwest::Client, CoreError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(ErrorCode::Canceled, "native_http.closed"));
        }
        let guard = match self.media_client.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        Ok(guard.clone())
    }

    pub fn close_token(&self) -> CancellationToken {
        self.close_token.clone()
    }

    /// Rebuild both pools so subsequent API and media requests use fresh connections.
    pub fn reset_pool(&self) -> Result<(), CoreError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(ErrorCode::Canceled, "native_http.closed"));
        }
        let fresh_api = build_reqwest_client(&self.config, true, false)?;
        let fresh_media = build_reqwest_client(&self.config, false, true)?;
        let mut api_guard = match self.client.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut media_guard = match self.media_client.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(ErrorCode::Canceled, "native_http.closed"));
        }
        *api_guard = fresh_api;
        *media_guard = fresh_media;
        Ok(())
    }

    /// Runs bounded byte-exact metadata/index requests using the shared media client.
    /// Transparent decompression stays disabled, just like the async body stream.
    pub fn round_trip_media(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
        deadline: Instant,
        limits: TransportLimits,
    ) -> Result<HttpResponse, CoreError> {
        self.round_trip_with_client(
            self.media_client()?,
            request,
            cancel,
            deadline,
            limits,
            false,
        )
    }

    fn round_trip_with_client(
        &self,
        client: reqwest::Client,
        request: &HttpRequest,
        cancel: &CancellationToken,
        deadline: Instant,
        limits: TransportLimits,
        auto_decompress: bool,
    ) -> Result<HttpResponse, CoreError> {
        if cancel.is_cancelled() || self.closed.load(Ordering::Acquire) {
            return Err(CoreError::new(ErrorCode::Canceled, "native_http.execute"));
        }

        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|_| CoreError::new(ErrorCode::InvalidArgument, "native_http.method"))?;
        let is_head = method == reqwest::Method::HEAD;

        let mut headers = HeaderMap::with_capacity(request.headers.len());
        for (name, value) in &request.headers {
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                CoreError::new(ErrorCode::InvalidArgument, "native_http.header_name")
            })?;
            let header_value = HeaderValue::from_str(value).map_err(|_| {
                CoreError::new(ErrorCode::InvalidArgument, "native_http.header_value")
            })?;
            headers.append(header_name, header_value);
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(CoreError::new(ErrorCode::Timeout, "native_http.deadline"));
        }
        let timeout = remaining.min(Duration::from_millis(limits.request_timeout_ms));
        let url = request.url.clone();
        let body_bytes = request.body.clone();
        let max_body = limits.max_response_body_bytes;
        let retry_config = self.config.clone();
        let request_cancel = cancel.clone();
        let close_cancel = self.close_token.clone();

        self.run_sync(async move {
            // Only retry body-less GET/HEAD operations: they are idempotent and can
            // safely be replayed when a connection fails before response headers.
            let can_retry_read = (method == reqwest::Method::GET || method == reqwest::Method::HEAD)
                && body_bytes.is_none();
            let mut builder = client
                .request(method.clone(), &url)
                .headers(headers.clone())
                .timeout(timeout);
            if let Some(body) = body_bytes.clone() {
                builder = builder.body(body);
            }
            let response = tokio::select! {
                result = builder.send() => match result {
                    Ok(response) => response,
                    Err(error) if can_retry_read && !error.is_timeout() && !error.is_builder() => {
                        // A fresh HTTP/1.1 pool avoids reusing a stale HTTP/2/keep-alive
                        // connection on the fallback attempt. Preserve API decompression
                        // settings and keep the retry inside the original deadline.
                        let retry_timeout = deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(limits.request_timeout_ms));
                        if retry_timeout.is_zero() {
                            return Err(map_reqwest_error(error, "send"));
                        }
                        let retry_client = build_reqwest_client(&retry_config, auto_decompress, true)?;
                        let retry_builder = retry_client
                            .request(method.clone(), &url)
                            .headers(headers.clone())
                            .timeout(retry_timeout);
                        tokio::select! {
                            retry = retry_builder.send() => {
                                retry.map_err(|retry_error| map_reqwest_error(retry_error, "retry_send"))?
                            }
                            _ = wait_cancelled(&request_cancel) => {
                                return Err(CoreError::new(ErrorCode::Canceled, "native_http.retry_send"));
                            }
                            _ = wait_cancelled(&close_cancel) => {
                                return Err(CoreError::new(ErrorCode::Canceled, "native_http.close_retry"));
                            }
                        }
                    }
                    Err(error) => return Err(map_reqwest_error(error, "send")),
                },
                _ = wait_cancelled(&request_cancel) => {
                    return Err(CoreError::new(ErrorCode::Canceled, "native_http.send"));
                }
                _ = wait_cancelled(&close_cancel) => {
                    return Err(CoreError::new(ErrorCode::Canceled, "native_http.close"));
                }
            };

            let status = response.status().as_u16();
            let mut response_headers = Vec::with_capacity(response.headers().len());
            for (name, value) in response.headers() {
                if let Ok(value_text) = value.to_str() {
                    response_headers.push((name.as_str().to_owned(), value_text.to_owned()));
                }
            }

            if !is_head
                && response
                    .content_length()
                    .is_some_and(|len| len > max_body as u64)
            {
                return Err(CoreError::new(
                    ErrorCode::ResponseTooLarge,
                    "native_http.body_limit",
                ));
            }
            let initial_capacity = if is_head {
                0
            } else {
                response
                    .content_length()
                    .and_then(|len| usize::try_from(len).ok())
                    .map_or(0, |len| len.min(max_body).min(512 * 1024))
            };
            let mut body = Vec::with_capacity(initial_capacity);
            let mut stream = response.bytes_stream();
            loop {
                tokio::select! {
                    next = stream.next() => match next {
                        Some(Ok(chunk)) => {
                            if body.len().saturating_add(chunk.len()) > max_body {
                                return Err(CoreError::new(
                                    ErrorCode::ResponseTooLarge,
                                    "native_http.body_limit",
                                ));
                            }
                            body.extend_from_slice(&chunk);
                        }
                        Some(Err(error)) => return Err(map_reqwest_error(error, "body")),
                        None => break,
                    },
                    _ = wait_cancelled(&request_cancel) => {
                        return Err(CoreError::new(ErrorCode::Canceled, "native_http.body"));
                    }
                    _ = wait_cancelled(&close_cancel) => {
                        return Err(CoreError::new(ErrorCode::Canceled, "native_http.close_body"));
                    }
                }
            }

            Ok(HttpResponse {
                status,
                final_url: url,
                headers: response_headers,
                body,
            })
        })?
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn run_sync<F>(&self, future: F) -> Result<F::Output, CoreError>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                Ok(tokio::task::block_in_place(|| {
                    self.runtime.block_on(future)
                }))
            }
            Ok(_) => {
                // A CurrentThread host cannot call block_in_place. Drive the future on
                // the shared runtime and wait for its result without panicking.
                let (sender, receiver) = std::sync::mpsc::sync_channel(1);
                self.runtime.spawn(async move {
                    let _ = sender.send(future.await);
                });
                receiver
                    .recv()
                    .map_err(|_| CoreError::new(ErrorCode::Canceled, "native_http.runtime_stopped"))
            }
            Err(_) => Ok(self.runtime.block_on(future)),
        }
    }
}

pub fn shared_runtime() -> Result<Arc<tokio::runtime::Runtime>, CoreError> {
    if let Some(runtime) = SHARED_RUNTIME.get() {
        return Ok(Arc::clone(runtime));
    }

    let worker_threads = std::thread::available_parallelism()
        .map(|count| count.get().clamp(4, 8))
        .unwrap_or(4);
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(worker_threads)
            .enable_all()
            .thread_name("bxg-tokio")
            .build()
            .map_err(|_| CoreError::new(ErrorCode::Transport, "native_http.runtime"))?,
    );

    match SHARED_RUNTIME.set(Arc::clone(&runtime)) {
        Ok(()) => Ok(runtime),
        Err(_) => SHARED_RUNTIME
            .get()
            .cloned()
            .ok_or_else(|| CoreError::new(ErrorCode::Transport, "native_http.runtime_race")),
    }
}

fn build_reqwest_client(
    config: &NativeHttpConfig,
    auto_decompress: bool,
    force_http1: bool,
) -> Result<reqwest::Client, CoreError> {
    let mut builder = reqwest::Client::builder()
        .redirect(Policy::none())
        .connect_timeout(config.connect_timeout)
        .pool_idle_timeout(config.pool_idle_timeout)
        // Reuse completed HTTP/1.1 Range/metadata connections while keeping
        // abandoned media-body cancellation scoped to its single connection.
        .pool_max_idle_per_host(if auto_decompress {
            config.pool_max_idle_per_host
        } else {
            config.pool_max_idle_per_host.min(16)
        })
        .tcp_nodelay(true)
        .tcp_keepalive(config.tcp_keepalive)
        .http2_adaptive_window(true)
        .gzip(auto_decompress);

    if force_http1 {
        // Keep media on HTTP/1.1 so a cancelled Range transaction only
        // abandons its own socket rather than sharing a multiplexed connection.
        // The same switch is used for one fresh retry after a read transport failure.
        builder = builder.http1_only();
    }

    if let Some(proxy_url) = config
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let proxy = reqwest::Proxy::all(proxy_url)
            .map_err(|_| CoreError::new(ErrorCode::InvalidArgument, "native_http.proxy_url"))?;
        builder = builder.proxy(proxy);
    } else {
        // Let Android VPN, system routes and the active network decide egress;
        // do not silently pick up desktop HTTP_PROXY environment variables.
        builder = builder.no_proxy();
    }

    builder
        .build()
        .map_err(|_| CoreError::new(ErrorCode::Transport, "native_http.build"))
}

impl RoundTripper for NativeHttpTransport {
    fn round_trip(
        &self,
        request: &HttpRequest,
        cancel: &CancellationToken,
        deadline: Instant,
        limits: TransportLimits,
    ) -> Result<HttpResponse, CoreError> {
        self.round_trip_with_client(self.client()?, request, cancel, deadline, limits, true)
    }
}
impl ManagedRoundTripper for NativeHttpTransport {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.close_token.cancel();
    }
}

async fn wait_cancelled(token: &CancellationToken) {
    token.cancelled().await;
}

fn map_reqwest_error(error: reqwest::Error, stage: &str) -> CoreError {
    let category = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_request() {
        "request"
    } else {
        "transport"
    };
    let operation = format!("native_http.{stage}.{category}");
    if error.is_timeout() {
        CoreError::with_source(ErrorCode::Timeout, operation, error)
    } else {
        CoreError::with_source(ErrorCode::Transport, operation, error)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{NativeHttpConfig, NativeHttpTransport};
    use crate::ManagedRoundTripper;
    use core_protocol::{CancellationToken, HttpRequest, RoundTripper, TransportLimits};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    #[test]
    fn native_http_round_trips_through_a_local_http_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });

        let transport = NativeHttpTransport::new(NativeHttpConfig::default()).unwrap();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: format!("http://{address}/native-http-test"),
            headers: Vec::new(),
            body: None,
            signed: false,
        };
        let response = transport
            .round_trip(
                &request,
                &CancellationToken::default(),
                Instant::now() + Duration::from_secs(3),
                TransportLimits::default(),
            )
            .unwrap();

        assert_eq!(response.status, 200);
        assert_eq!(response.final_url, request.url);
        assert_eq!(response.body, b"ok");
        server.join().unwrap();
        transport.close();
        assert!(transport.is_closed());
    }

    #[test]
    fn native_media_round_trip_keeps_encoded_body_raw() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\nraw",
                )
                .unwrap();
        });

        let transport = NativeHttpTransport::new(NativeHttpConfig::default()).unwrap();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: format!("http://{address}/raw-media"),
            headers: vec![("Accept-Encoding".to_owned(), "identity".to_owned())],
            body: None,
            signed: false,
        };
        let response = transport
            .round_trip_media(
                &request,
                &CancellationToken::default(),
                Instant::now() + Duration::from_secs(3),
                TransportLimits::default(),
            )
            .unwrap();

        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"raw");
        assert!(response.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-encoding") && value.eq_ignore_ascii_case("gzip")
        }));
        server.join().unwrap();
        transport.close();
    }

    #[test]
    fn native_http_rejects_calls_after_close() {
        let transport = NativeHttpTransport::new(NativeHttpConfig::default()).unwrap();
        transport.close();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: "http://127.0.0.1:1/closed".to_owned(),
            headers: Vec::new(),
            body: None,
            signed: false,
        };
        let result = transport.round_trip(
            &request,
            &CancellationToken::default(),
            Instant::now() + Duration::from_secs(1),
            TransportLimits::default(),
        );
        assert!(result.is_err());
    }
    #[test]
    fn native_http_rejects_oversized_content_length_before_reading_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n");
        });

        let transport = NativeHttpTransport::new(NativeHttpConfig::default()).unwrap();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: format!("http://{address}/oversized"),
            headers: Vec::new(),
            body: None,
            signed: false,
        };
        let limits = TransportLimits {
            max_response_body_bytes: 64,
            ..TransportLimits::default()
        };
        let result = transport.round_trip(
            &request,
            &CancellationToken::default(),
            Instant::now() + Duration::from_secs(3),
            limits,
        );
        assert!(
            result.is_err_and(|error| { error.code() == core_model::ErrorCode::ResponseTooLarge })
        );
        server.join().unwrap();
        transport.close();
    }

    #[test]
    fn native_media_head_request_allows_large_declared_content_length() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 104857600\r\nContent-Type: video/mp4\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });

        let transport = NativeHttpTransport::new(NativeHttpConfig::default()).unwrap();
        let request = HttpRequest {
            method: "HEAD".to_owned(),
            url: format!("http://{address}/large.mp4"),
            headers: vec![("Accept-Encoding".to_owned(), "identity".to_owned())],
            body: None,
            signed: false,
        };
        let limits = TransportLimits {
            max_response_body_bytes: 4096,
            ..TransportLimits::default()
        };
        let response = transport.round_trip_media(
            &request,
            &CancellationToken::default(),
            Instant::now() + Duration::from_secs(3),
            limits,
        );
        assert!(response.is_ok());
        if let Ok(response) = response {
            assert_eq!(response.status, 200);
            assert!(response.body.is_empty());
        }
        server.join().unwrap();
        transport.close();
    }

    #[test]
    fn native_http_round_trip_is_safe_inside_current_thread_runtime() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });

        let transport = NativeHttpTransport::new(NativeHttpConfig::default()).unwrap();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: format!("http://{address}/current-thread"),
            headers: Vec::new(),
            body: None,
            signed: false,
        };
        let current_thread = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let response = current_thread.block_on(async {
            transport.round_trip(
                &request,
                &CancellationToken::default(),
                Instant::now() + Duration::from_secs(3),
                TransportLimits::default(),
            )
        });
        assert_eq!(response.unwrap().body, b"ok");
        server.join().unwrap();

        let _api_client = transport.client().unwrap();
        let _media_client = transport.media_client().unwrap();
        transport.reset_pool().unwrap();
        let _media_client_after_reset = transport.media_client().unwrap();
        transport.close();
    }

    #[test]
    fn native_http_retries_idempotent_read_after_connection_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            // Drop the first connection before sending response headers.
            let (mut first, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = first.read(&mut request).unwrap();
            drop(first);

            // The fresh HTTP/1.1 retry should arrive on another connection.
            let (mut second, _) = listener.accept().unwrap();
            let _ = second.read(&mut request).unwrap();
            second
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });

        let transport = NativeHttpTransport::new(NativeHttpConfig::default()).unwrap();
        let request = HttpRequest {
            method: "GET".to_owned(),
            url: format!("http://{address}/retry-after-close"),
            headers: Vec::new(),
            body: None,
            signed: false,
        };
        let response = transport
            .round_trip(
                &request,
                &CancellationToken::default(),
                Instant::now() + Duration::from_secs(5),
                TransportLimits::default(),
            )
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        server.join().unwrap();
        transport.close();
    }
}
