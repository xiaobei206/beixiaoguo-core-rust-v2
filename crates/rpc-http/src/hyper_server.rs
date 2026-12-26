//! Hyper 1.x HTTP/1.1 keep-alive loopback service.
//!
//! The response body is streamed through a bounded channel. When a client drops
//! the response body, the blocking reader stops as soon as its next send fails.
//! This replaces the old socket/worker listener while retaining the existing
//! seekable MediaSource API; upstream Range coalescing is a separate concern.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use core_runtime::{
    OperationContext, OperationLease, PrefetchEnqueue, PrefetchRequest, Runtime, RuntimeError,
};
use http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use super::{
    ByteRange, MediaByteStream, MediaSource, RangeError, RpcError, RpcServer, RpcServerOptions,
    authorize_host_and_origin, constant_time_eq, encode_hex, has_valid_capability,
    parse_single_range, safe_content_type, valid_media_id,
};

type ResponseBody = UnsyncBoxBody<Bytes, io::Error>;
const MAX_HYPER_CONNECTIONS: usize = 64;
const IDLE_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(30);

struct ConnectionInFlightGuard(Arc<AtomicUsize>);

impl ConnectionInFlightGuard {
    fn enter(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ConnectionInFlightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// An I/O adapter that fails a connection when an individual socket write stalls.
struct WriteTimeoutIo<T> {
    inner: T,
    timeout: Duration,
    pending_write_deadline: Option<tokio::time::Instant>,
    timer: Pin<Box<tokio::time::Sleep>>,
    idle_read_timeout: Duration,
    pending_idle_read_deadline: Option<tokio::time::Instant>,
    idle_read_timer: Pin<Box<tokio::time::Sleep>>,
    in_flight: Arc<AtomicUsize>,
}

impl<T> WriteTimeoutIo<T> {
    fn new(inner: T, timeout: Duration) -> Self {
        Self {
            inner,
            timeout,
            pending_write_deadline: None,
            timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
            idle_read_timeout: IDLE_KEEP_ALIVE_TIMEOUT,
            pending_idle_read_deadline: None,
            idle_read_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
            in_flight: Arc::new(AtomicUsize::new(1)),
        }
    }

    fn arm_and_poll_write_timer(&mut self, cx: &mut Context<'_>) -> bool {
        if self.pending_write_deadline.is_none() {
            let Some(deadline) = tokio::time::Instant::now().checked_add(self.timeout) else {
                // An unrepresentable timeout is invalid; fail this stalled write closed.
                return true;
            };
            self.timer.as_mut().reset(deadline);
            self.pending_write_deadline = Some(deadline);
        }
        self.timer.as_mut().poll(cx).is_ready()
    }

    fn end_write(&mut self) {
        self.pending_write_deadline = None;
    }

    fn with_idle_read_timeout(mut self, timeout: Duration, in_flight: Arc<AtomicUsize>) -> Self {
        self.idle_read_timeout = timeout;
        self.in_flight = in_flight;
        self
    }

    fn arm_and_poll_idle_read_timer(&mut self, cx: &mut Context<'_>) -> bool {
        if self.pending_idle_read_deadline.is_none() {
            let Some(deadline) = tokio::time::Instant::now().checked_add(self.idle_read_timeout)
            else {
                return true;
            };
            self.idle_read_timer.as_mut().reset(deadline);
            self.pending_idle_read_deadline = Some(deadline);
        }
        self.idle_read_timer.as_mut().poll(cx).is_ready()
    }

    fn end_idle_read(&mut self) {
        self.pending_idle_read_deadline = None;
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncRead for WriteTimeoutIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_read(cx, buffer) {
            Poll::Ready(result) => {
                this.end_idle_read();
                Poll::Ready(result)
            }
            Poll::Pending => {
                if this.in_flight.load(Ordering::Acquire) == 0 {
                    if this.arm_and_poll_idle_read_timer(cx) {
                        this.end_idle_read();
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "idle keep-alive connection timed out",
                        )));
                    }
                } else {
                    this.end_idle_read();
                }
                Poll::Pending
            }
        }
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WriteTimeoutIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_write(cx, buffer) {
            Poll::Ready(result) => {
                this.end_write();
                Poll::Ready(result)
            }
            Poll::Pending if this.arm_and_poll_write_timer(cx) => {
                this.end_write();
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "media response write timed out",
                )))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_flush(cx) {
            Poll::Ready(result) => {
                this.end_write();
                Poll::Ready(result)
            }
            Poll::Pending if this.arm_and_poll_write_timer(cx) => {
                this.end_write();
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "media response flush timed out",
                )))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_shutdown(cx) {
            Poll::Ready(result) => {
                this.end_write();
                Poll::Ready(result)
            }
            Poll::Pending if this.arm_and_poll_write_timer(cx) => {
                this.end_write();
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "media response shutdown timed out",
                )))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Dropping a response body promptly cancels its operation and releases its lease.
struct CancelOnDropStream {
    inner: MediaByteStream,
    context: OperationContext,
    _lease: OperationLease,
    _in_flight: ConnectionInFlightGuard,
}

impl futures_util::Stream for CancelOnDropStream {
    type Item = Result<Frame<Bytes>, io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => Poll::Ready(Some(Ok(Frame::data(bytes)))),
            Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for CancelOnDropStream {
    fn drop(&mut self) {
        self.context.cancellation_token().cancel();
    }
}

impl RpcServer {
    /// Run the Hyper HTTP/1.1 server until the supplied stop flag becomes true.
    pub fn serve_until_hyper(
        &self,
        runtime: Runtime,
        media_source: Arc<dyn MediaSource>,
        mut stop: tokio::sync::oneshot::Receiver<()>,
    ) -> Result<(), RpcError> {
        let standard_listener = self.listener.try_clone()?;
        standard_listener.set_nonblocking(true)?;
        let bind_address = standard_listener.local_addr()?;
        let tokio_runtime = core_runtime::native_http::shared_runtime()
            .map_err(|_| RpcError::Io(io::Error::other("shared Tokio runtime unavailable")))?;
        let options = self.options.clone();
        let capability = self.capability;

        tokio_runtime.block_on(async move {
            let listener =
                tokio::net::TcpListener::from_std(standard_listener).map_err(RpcError::Io)?;
            let max_connections = options.worker_count.saturating_mul(4).clamp(1, MAX_HYPER_CONNECTIONS);
            let connection_slots = Arc::new(Semaphore::new(max_connections));
            let mut connections = JoinSet::new();
            let mut accept_error = None;
            loop {
                tokio::select! {
                    _ = &mut stop => {
                        break;
                    }
                    accepted = listener.accept() => match accepted {
                        Ok((socket, _peer)) => {
                            let Ok(connection_permit) = Arc::clone(&connection_slots).try_acquire_owned() else {
                                drop(socket);
                                continue;
                            };
                            let source = Arc::clone(&media_source);
                            let connection_runtime = runtime.clone();
                            let connection_options = options.clone();
                            let header_read_timeout = connection_options.read_timeout;
                            let max_header_bytes = connection_options.max_header_bytes;
                            let connection_write_timeout = connection_options.write_timeout;
                            connections.spawn(async move {
                                let _connection_permit = connection_permit;
                                let conn_in_flight = Arc::new(AtomicUsize::new(0));
                                let service_in_flight = Arc::clone(&conn_in_flight);
                                let service = service_fn(move |request| {
                                    let source = Arc::clone(&source);
                                    let runtime = connection_runtime.clone();
                                    let options = connection_options.clone();
                                    let in_flight_guard =
                                        ConnectionInFlightGuard::enter(Arc::clone(&service_in_flight));
                                    async move {
                                        let lease = match runtime.begin_operation() {
                                            Ok(lease) => lease,
                                            Err(_) => {
                                                return Ok::<_, Infallible>(error_response(
                                                    StatusCode::SERVICE_UNAVAILABLE,
                                                    "runtime_unavailable",
                                                    request.method() == Method::HEAD,
                                                    &[],
                                                ));
                                            }
                                        };
                                        let response = handle_request(
                                            request,
                                            lease,
                                            in_flight_guard,
                                            source,
                                            runtime,
                                            options,
                                            capability,
                                            bind_address,
                                        )
                                        .await;
                                        Ok::<_, Infallible>(response)
                                    }
                                });
                                let _ = http1::Builder::new()
                                    .timer(TokioTimer::new())
                                    .keep_alive(true)
                                    .max_buf_size(max_header_bytes.max(8 * 1024))
                                    .header_read_timeout(header_read_timeout)
                                    .serve_connection(
                                        TokioIo::new(
                                            WriteTimeoutIo::new(socket, connection_write_timeout)
                                                .with_idle_read_timeout(
                                                    IDLE_KEEP_ALIVE_TIMEOUT,
                                                    conn_in_flight,
                                                ),
                                        ),
                                        service,
                                    )
                                    .await;
                            });
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            accept_error = Some(error);
                            break;
                        }
                    },
                    joined = connections.join_next(), if !connections.is_empty() => {
                        let _ = joined;
                    }
                }
            }
            runtime.cancel_all();
            connections.abort_all();
            while connections.join_next().await.is_some() {}
            if let Some(error) = accept_error {
                return Err(RpcError::Io(error));
            }
            Ok(())
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_request(
    request: Request<Incoming>,
    lease: OperationLease,
    in_flight: ConnectionInFlightGuard,
    source: Arc<dyn MediaSource>,
    runtime: Runtime,
    options: RpcServerOptions,
    capability: [u8; 32],
    bind_address: SocketAddr,
) -> Response<ResponseBody> {
    let context = lease.context();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    if request.uri().query().is_some()
        || path.contains("..")
        || path.contains('\\')
        || !(method == Method::GET || method == Method::HEAD || method == Method::POST)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            method == Method::HEAD,
            &[],
        );
    }

    let headers = match collect_headers(request.headers()) {
        Ok(headers) => headers,
        Err(()) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "bad_request",
                method == Method::HEAD,
                &[],
            );
        }
    };
    if !authorize_host_and_origin(&headers, bind_address) {
        return error_response(
            StatusCode::FORBIDDEN,
            "forbidden_host_or_origin",
            method == Method::HEAD,
            &[],
        );
    }

    if (method == Method::GET || method == Method::HEAD) && path == "/healthz" {
        return json_response(StatusCode::OK, json!({"ok": true}), method == Method::HEAD);
    }

    let is_media = path.starts_with("/v1/media/");
    let has_path_token = is_media
        && path
            .strip_prefix("/v1/media/")
            .is_some_and(|tail| tail.contains('/'));
    let valid_capability = if has_path_token {
        media_path_capability(&path, &capability).is_some()
    } else {
        has_valid_capability(&headers, &capability)
    };
    if !valid_capability {
        return error_response(
            StatusCode::UNAUTHORIZED,
            "capability_required",
            method == Method::HEAD,
            &[],
        );
    }

    if method == Method::POST && path == "/v1/rpc" {
        if headers.contains_key("transfer-encoding") {
            return error_response(StatusCode::BAD_REQUEST, "bad_request", false, &[]);
        }
        let is_json = headers
            .get("content-type")
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
        if !is_json {
            return error_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "application_json_required",
                false,
                &[],
            );
        }
        if headers
            .get("content-length")
            .and_then(|value| value.parse::<usize>().ok())
            .is_some_and(|length| length > options.max_body_bytes)
        {
            return error_response(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", false, &[]);
        }
        let body = match tokio::time::timeout(
            options.read_timeout,
            Limited::new(request.into_body(), options.max_body_bytes).collect(),
        )
        .await
        {
            Ok(Ok(collected)) => collected.to_bytes(),
            Ok(Err(error)) if error.is::<http_body_util::LengthLimitError>() => {
                return error_response(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", false, &[]);
            }
            Ok(Err(_)) => {
                return error_response(StatusCode::BAD_REQUEST, "body_read_failed", false, &[]);
            }
            Err(_) => {
                return error_response(
                    StatusCode::REQUEST_TIMEOUT,
                    "body_read_timeout",
                    false,
                    &[],
                );
            }
        };
        return handle_rpc(&runtime, &body);
    }

    if (method == Method::GET || method == Method::HEAD) && is_media {
        let Some(media_id) = media_path_id(&path) else {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_media_id",
                method == Method::HEAD,
                &[],
            );
        };
        if !valid_media_id(media_id) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_media_id",
                method == Method::HEAD,
                &[],
            );
        }
        return serve_media(
            &method,
            media_id.to_owned(),
            headers,
            context,
            lease,
            in_flight,
            source,
            options,
        )
        .await;
    }

    error_response(
        StatusCode::NOT_FOUND,
        "not_found",
        method == Method::HEAD,
        &[],
    )
}

fn collect_headers(headers: &HeaderMap<HeaderValue>) -> Result<HashMap<String, String>, ()> {
    const SINGLE_VALUE_HEADERS: &[&str] = &[
        "host",
        "origin",
        "range",
        "content-length",
        "transfer-encoding",
        "x-bxg-capability",
    ];
    let mut result = HashMap::with_capacity(headers.len());
    for (name, value) in headers.iter() {
        let value = value.to_str().map_err(|_| ())?;
        let key = name.as_str().to_ascii_lowercase();
        if result.contains_key(&key) {
            if SINGLE_VALUE_HEADERS.contains(&key.as_str()) {
                return Err(());
            }
            // These non-security-critical headers are not used by routing or
            // protocol validation. Ignore duplicate values rather than rejecting
            // otherwise valid requests from pooled media clients.
            continue;
        }
        result.insert(key, value.to_owned());
    }
    Ok(result)
}

fn media_path_capability(path: &str, expected: &[u8; 32]) -> Option<String> {
    let tail = path.strip_prefix("/v1/media/")?;
    let (token, media_id) = tail.split_once('/')?;
    if !valid_media_id(media_id) || token.len() != expected.len() * 2 {
        return None;
    }
    let expected_hex = encode_hex(expected);
    constant_time_eq(token.as_bytes(), expected_hex.as_bytes()).then(|| media_id.to_owned())
}

fn media_path_id(path: &str) -> Option<&str> {
    let tail = path.strip_prefix("/v1/media/")?;
    if let Some((_token, media_id)) = tail.split_once('/') {
        Some(media_id)
    } else {
        Some(tail)
    }
}

#[allow(clippy::too_many_arguments)]
async fn serve_media(
    method: &Method,
    media_id: String,
    headers: HashMap<String, String>,
    context: OperationContext,
    lease: OperationLease,
    in_flight: ConnectionInFlightGuard,
    source: Arc<dyn MediaSource>,
    options: RpcServerOptions,
) -> Response<ResponseBody> {
    let is_head = method == Method::HEAD;
    let requested_range = headers.get("range").cloned();
    let metadata = if let Some(metadata) = source.cached_metadata(&media_id) {
        metadata
    } else {
        let source_for_metadata = Arc::clone(&source);
        let context_for_metadata = context.clone();
        let media_id_for_metadata = media_id.clone();
        match tokio::task::spawn_blocking(move || {
            source_for_metadata.metadata(&media_id_for_metadata, &context_for_metadata)
        })
        .await
        {
            Ok(Ok(metadata)) => metadata,
            Ok(Err(RpcError::NotFound)) => {
                return error_response(StatusCode::NOT_FOUND, "media_not_found", is_head, &[]);
            }
            Ok(Err(RpcError::Cancelled)) => {
                return empty_response(StatusCode::SERVICE_UNAVAILABLE);
            }
            _ => {
                return error_response(StatusCode::BAD_GATEWAY, "media_unavailable", is_head, &[]);
            }
        }
    };
    let length = metadata.length;
    let content_type = metadata.content_type;

    let requested = match parse_single_range(requested_range.as_deref(), length) {
        Ok(range) => range,
        Err(RangeError::Malformed) => {
            return error_response(StatusCode::BAD_REQUEST, "malformed_range", is_head, &[]);
        }
        Err(RangeError::Unsatisfiable) => {
            return error_response(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "range_not_satisfiable",
                is_head,
                &[
                    ("accept-ranges", "bytes".to_owned()),
                    ("content-range", format!("bytes */{length}")),
                ],
            );
        }
    };
    let selected = requested.unwrap_or(ByteRange {
        start: 0,
        end_inclusive: length.saturating_sub(1),
    });
    let content_length = if length == 0 { 0 } else { selected.length() };
    let status = if requested.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let mut extra = vec![("accept-ranges", "bytes".to_owned())];
    if let Some(range) = requested {
        extra.push((
            "content-range",
            format!("bytes {}-{}/{}", range.start, range.end_inclusive, length),
        ));
    }
    let content_type = safe_content_type(&content_type);

    if is_head || content_length == 0 {
        return response_with_body(
            status,
            &content_type,
            content_length,
            &extra,
            full_body(Bytes::new()),
        );
    }

    // Prefer native async streaming; it never parks a blocking worker for body I/O.
    match Arc::clone(&source)
        .open_stream(&media_id, selected, &context)
        .await
    {
        Ok(Some(async_handle)) => {
            let final_content_type = safe_content_type(&async_handle.content_type);
            let guarded = CancelOnDropStream {
                inner: async_handle.stream,
                context,
                _lease: lease,
                _in_flight: in_flight,
            };
            return response_with_body(
                status,
                &final_content_type,
                content_length,
                &extra,
                StreamBody::new(guarded).boxed_unsync(),
            );
        }
        Ok(None) => {}
        Err(RpcError::NotFound) => {
            return error_response(StatusCode::NOT_FOUND, "media_not_found", false, &[]);
        }
        Err(RpcError::Cancelled) => return empty_response(StatusCode::SERVICE_UNAVAILABLE),
        Err(_) => return error_response(StatusCode::BAD_GATEWAY, "media_unavailable", false, &[]),
    }

    // Compatibility fallback for seekable test/host sources.
    let source_for_open = Arc::clone(&source);
    let context_for_open = context.clone();
    let media_id_for_open = media_id.clone();
    let media = match tokio::task::spawn_blocking(move || {
        source_for_open.open(&media_id_for_open, &context_for_open)
    })
    .await
    {
        Ok(Ok(media)) => media,
        Ok(Err(RpcError::NotFound)) => {
            return error_response(StatusCode::NOT_FOUND, "media_not_found", false, &[]);
        }
        Ok(Err(RpcError::Cancelled)) => return empty_response(StatusCode::SERVICE_UNAVAILABLE),
        _ => return error_response(StatusCode::BAD_GATEWAY, "media_unavailable", false, &[]),
    };
    let final_content_type = safe_content_type(&media.content_type);
    let reader = media.reader;
    let reader = match tokio::task::spawn_blocking(move || {
        let mut reader = reader;
        reader.seek(SeekFrom::Start(selected.start)).map(|_| reader)
    })
    .await
    {
        Ok(Ok(reader)) => reader,
        _ => return error_response(StatusCode::BAD_GATEWAY, "media_unavailable", false, &[]),
    };

    let (sender, receiver) = tokio::sync::mpsc::channel::<io::Result<Bytes>>(8);
    let chunk_bytes = options.io_chunk_bytes.clamp(1, 256 * 1024);
    let body_context = context.clone();
    tokio::task::spawn_blocking(move || {
        let mut reader = reader;
        let mut remaining = content_length;
        let mut buffer = vec![0_u8; chunk_bytes];
        while remaining > 0 {
            if body_context.is_cancelled() {
                return;
            }
            let wanted = remaining.min(buffer.len() as u64) as usize;
            let read = match reader.read(&mut buffer[..wanted]) {
                Ok(0) => {
                    let _ = sender.blocking_send(Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "media source ended before declared length",
                    )));
                    return;
                }
                Ok(read) => read,
                Err(error) => {
                    let _ = sender.blocking_send(Err(error));
                    return;
                }
            };
            if sender
                .blocking_send(Ok(Bytes::copy_from_slice(&buffer[..read])))
                .is_err()
            {
                return;
            }
            remaining = remaining.saturating_sub(read as u64);
        }
    });
    let stream: MediaByteStream = Box::pin(futures_util::stream::unfold(
        receiver,
        |mut receiver| async move { receiver.recv().await.map(|chunk| (chunk, receiver)) },
    ));
    let guarded = CancelOnDropStream {
        inner: stream,
        context,
        _lease: lease,
        _in_flight: in_flight,
    };
    response_with_body(
        status,
        &final_content_type,
        content_length,
        &extra,
        StreamBody::new(guarded).boxed_unsync(),
    )
}

fn handle_rpc(runtime: &Runtime, body: &[u8]) -> Response<ResponseBody> {
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "invalid_json", false, &[]),
    };
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        return error_response(StatusCode::BAD_REQUEST, "missing_rpc_method", false, &[]);
    };
    match method {
        "runtime.stats" => {
            let stats = runtime.stats();
            json_response(
                StatusCode::OK,
                json!({
                    "closed": stats.closed,
                    "active_operations": stats.active_operations,
                    "max_concurrent_operations": stats.max_concurrent_operations,
                    "cache": { "entries": stats.cache.entries, "bytes": stats.cache.bytes },
                    "prefetch": {
                        "queued": stats.prefetch.queued,
                        "in_flight": stats.prefetch.in_flight,
                        "reserved_bytes": stats.prefetch.reserved_bytes
                    }
                }),
                false,
            )
        }
        "prefetch.enqueue" => {
            let Some(key) = value.get("key").and_then(Value::as_str) else {
                return error_response(StatusCode::BAD_REQUEST, "missing_prefetch_key", false, &[]);
            };
            let Some(estimated_bytes) = value.get("estimated_bytes").and_then(Value::as_u64) else {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_prefetch_size",
                    false,
                    &[],
                );
            };
            let Some(priority) = value
                .get("priority")
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
            else {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_prefetch_priority",
                    false,
                    &[],
                );
            };
            match runtime.enqueue_prefetch(PrefetchRequest {
                key: key.to_owned(),
                estimated_bytes,
                priority,
            }) {
                Ok(PrefetchEnqueue::Queued) => {
                    json_response(StatusCode::ACCEPTED, json!({"queued": true}), false)
                }
                Ok(PrefetchEnqueue::AlreadyOutstanding) => json_response(
                    StatusCode::OK,
                    json!({"queued": false, "duplicate": true}),
                    false,
                ),
                Err(RuntimeError::PrefetchQueueFull) => error_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    "prefetch_queue_full",
                    false,
                    &[],
                ),
                Err(RuntimeError::Closed) => error_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "runtime_closed",
                    false,
                    &[],
                ),
                Err(_) => error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_prefetch_request",
                    false,
                    &[],
                ),
            }
        }
        "prefetch.complete" => {
            let Some(key) = value.get("key").and_then(Value::as_str) else {
                return error_response(StatusCode::BAD_REQUEST, "missing_prefetch_key", false, &[]);
            };
            json_response(
                StatusCode::OK,
                json!({"completed": runtime.complete_prefetch(key)}),
                false,
            )
        }
        _ => error_response(
            StatusCode::NOT_IMPLEMENTED,
            "unsupported_rpc_method",
            false,
            &[],
        ),
    }
}

fn json_response(status: StatusCode, value: Value, head_only: bool) -> Response<ResponseBody> {
    let bytes =
        serde_json::to_vec(&value).unwrap_or_else(|_| b"{\"error\":\"internal_error\"}".to_vec());
    let length = bytes.len() as u64;
    let body = if head_only {
        full_body(Bytes::new())
    } else {
        full_body(Bytes::from(bytes))
    };
    response_with_body(status, "application/json", length, &[], body)
}

fn error_response(
    status: StatusCode,
    code: &str,
    head_only: bool,
    extra: &[(&str, String)],
) -> Response<ResponseBody> {
    let bytes = format!("{{\"error\":\"{code}\"}}").into_bytes();
    let length = bytes.len() as u64;
    let body = if head_only {
        full_body(Bytes::new())
    } else {
        full_body(Bytes::from(bytes))
    };
    response_with_body(status, "application/json", length, extra, body)
}

fn empty_response(status: StatusCode) -> Response<ResponseBody> {
    response_with_body(
        status,
        "application/octet-stream",
        0,
        &[],
        full_body(Bytes::new()),
    )
}

fn full_body(bytes: Bytes) -> ResponseBody {
    Full::new(bytes)
        .map_err(|never| match never {})
        .boxed_unsync()
}

fn response_with_body(
    status: StatusCode,
    content_type: &str,
    content_length: u64,
    extra: &[(&str, String)],
    body: ResponseBody,
) -> Response<ResponseBody> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    if let Ok(value) = HeaderValue::from_str(content_type) {
        response.headers_mut().insert(CONTENT_TYPE, value);
    }
    if let Ok(value) = HeaderValue::from_str(&content_length.to_string()) {
        response.headers_mut().insert(CONTENT_LENGTH, value);
    }
    for (name, value) in extra {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Cursor, Read, Write};
    use std::net::TcpStream;
    use std::thread;
    use std::time::Duration;

    struct SmallSource;

    impl MediaSource for SmallSource {
        fn open(
            &self,
            media_id: &str,
            context: &OperationContext,
        ) -> Result<super::super::MediaHandle, RpcError> {
            if context.is_cancelled() {
                return Err(RpcError::Cancelled);
            }
            if media_id != "clip" {
                return Err(RpcError::NotFound);
            }
            Ok(super::super::MediaHandle {
                reader: Box::new(Cursor::new(b"abcdefghij".to_vec())),
                length: 10,
                content_type: "video/mp4".to_owned(),
            })
        }

        fn metadata(
            &self,
            media_id: &str,
            context: &OperationContext,
        ) -> Result<super::super::MediaMetadata, RpcError> {
            if context.is_cancelled() {
                return Err(RpcError::Cancelled);
            }
            if media_id != "clip" {
                return Err(RpcError::NotFound);
            }
            Ok(super::super::MediaMetadata {
                length: 10,
                content_type: "video/mp4".to_owned(),
            })
        }
    }

    fn read_response_head(stream: &mut BufReader<TcpStream>) -> io::Result<String> {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            stream.read_line(&mut line)?;
            if line.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "response ended before headers",
                ));
            }
            head.push_str(&line);
            if line == "\r\n" {
                return Ok(head);
            }
        }
    }

    #[test]
    fn duplicate_non_security_headers_are_tolerated_but_single_value_headers_are_rejected() {
        let mut headers = HeaderMap::new();
        headers.append("accept", HeaderValue::from_static("video/*"));
        headers.append("accept", HeaderValue::from_static("*/*"));
        assert!(collect_headers(&headers).is_ok());

        let mut conflicting_range = HeaderMap::new();
        conflicting_range.append("range", HeaderValue::from_static("bytes=0-9"));
        conflicting_range.append("range", HeaderValue::from_static("bytes=10-19"));
        assert!(collect_headers(&conflicting_range).is_err());
    }

    #[test]
    fn path_token_media_url_authorizes_without_a_custom_header()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind("127.0.0.1:0".parse()?, RpcServerOptions::default())?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(core_runtime::RuntimeLimits::default(), 8)?;
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let worker = thread::spawn(move || {
            let source: Arc<dyn MediaSource> = Arc::new(SmallSource);
            server.serve_until_hyper(runtime, source, stop_rx)
        });

        let mut client = TcpStream::connect(address)?;
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        write!(
            client,
            "GET /v1/media/{capability}/clip HTTP/1.1\r\nHost: localhost:{}\r\nRange: bytes=2-5\r\nConnection: close\r\n\r\n",
            address.port()
        )?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        let response = String::from_utf8(response)?;
        assert!(response.contains("HTTP/1.1 206 Partial Content"));
        assert!(
            response
                .to_ascii_lowercase()
                .contains("content-range: bytes 2-5/10")
        );
        assert!(response.ends_with("cdef"));

        let mut rejected = TcpStream::connect(address)?;
        rejected.set_read_timeout(Some(Duration::from_secs(2)))?;
        write!(
            rejected,
            "GET /v1/media/{}/clip HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n",
            "00".repeat(32),
            address.port()
        )?;
        let mut denied = Vec::new();
        rejected.read_to_end(&mut denied)?;
        assert!(String::from_utf8(denied)?.contains("HTTP/1.1 401 Unauthorized"));

        let _ = stop_tx.send(());
        worker
            .join()
            .map_err(|_| io::Error::other("Hyper path-token worker panicked"))??;
        Ok(())
    }

    #[test]
    fn hyper_reuses_keep_alive_connection_for_head_and_multiple_ranges()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind("127.0.0.1:0".parse()?, RpcServerOptions::default())?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(
            core_runtime::RuntimeLimits {
                max_concurrent_operations: 4,
                ..Default::default()
            },
            8,
        )?;
        let runtime_for_assert = runtime.clone();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let worker = thread::spawn(move || {
            let source: Arc<dyn MediaSource> = Arc::new(SmallSource);
            server.serve_until_hyper(runtime, source, stop_rx)
        });

        let socket = TcpStream::connect(address)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut client = BufReader::new(socket);
        write!(
            client.get_mut(),
            "HEAD /v1/media/clip HTTP/1.1\r\nHost: localhost:{}\r\nX-BXG-Capability: {}\r\nRange: bytes=2-5\r\n\r\n",
            address.port(),
            capability
        )?;
        client.get_mut().flush()?;
        let head = read_response_head(&mut client)?;
        assert!(head.contains("HTTP/1.1 206 Partial Content"));
        let normalized_head = head.to_ascii_lowercase();
        assert!(normalized_head.contains("content-length: 4"));
        assert!(normalized_head.contains("content-range: bytes 2-5/10"));

        for (range, expected) in [
            ("bytes=0-1", b"ab".as_slice()),
            ("bytes=8-9", b"ij".as_slice()),
        ] {
            write!(
                client.get_mut(),
                "GET /v1/media/clip HTTP/1.1\r\nHost: localhost:{}\r\nX-BXG-Capability: {}\r\nRange: {}\r\n\r\n",
                address.port(),
                capability,
                range
            )?;
            client.get_mut().flush()?;
            let response = read_response_head(&mut client)?;
            assert!(response.contains("HTTP/1.1 206 Partial Content"));
            let length = response
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .ok_or_else(|| io::Error::other("missing response length"))?;
            assert_eq!(length, expected.len());
            let mut body = vec![0_u8; length];
            client.read_exact(&mut body)?;
            assert_eq!(body, expected);
        }

        let _ = stop_tx.send(());
        worker
            .join()
            .map_err(|_| io::Error::other("Hyper worker panicked"))??;
        assert_eq!(runtime_for_assert.active_operations(), 0);
        Ok(())
    }
    #[test]
    fn dropping_media_body_cancels_operation_and_releases_runtime_lease() {
        let runtime = Runtime::new(
            core_runtime::RuntimeLimits {
                max_concurrent_operations: 1,
                ..Default::default()
            },
            8,
        )
        .unwrap();
        let lease = runtime.begin_operation().unwrap();
        let context = lease.context();
        let stream: MediaByteStream = Box::pin(futures_util::stream::pending());
        let body = CancelOnDropStream {
            inner: stream,
            context: context.clone(),
            _lease: lease,
            _in_flight: ConnectionInFlightGuard::enter(Arc::new(AtomicUsize::new(0))),
        };

        assert_eq!(runtime.active_operations(), 1);
        drop(body);
        assert!(context.is_cancelled());
        assert_eq!(runtime.active_operations(), 0);
        assert!(runtime.begin_operation().is_ok());
    }
}

#[cfg(test)]
mod write_timeout_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    #[tokio::test]
    async fn stalled_socket_write_is_cancelled_at_the_configured_deadline() {
        let (writer, _reader) = duplex(16);
        let mut writer = WriteTimeoutIo::new(writer, Duration::from_millis(20));
        let result = writer.write_all(&vec![0u8; 1024]).await;
        assert!(
            matches!(result, Err(ref error) if error.kind() == io::ErrorKind::TimedOut),
            "a reader that never drains the socket must time out; got {result:?}"
        );
    }

    #[tokio::test]
    async fn idle_read_times_out_when_no_request_is_in_flight() {
        let (socket, _peer) = duplex(16);
        let mut adapter = WriteTimeoutIo::new(socket, Duration::from_secs(1))
            .with_idle_read_timeout(Duration::from_millis(20), Arc::new(AtomicUsize::new(0)));
        let mut buffer = [0_u8; 1];
        let result = adapter.read(&mut buffer).await;
        assert!(
            matches!(result, Err(ref error) if error.kind() == io::ErrorKind::TimedOut),
            "idle keep-alive read must close after its deadline; got {result:?}"
        );
    }

    #[tokio::test]
    async fn overflowing_write_timeout_fails_closed_without_panicking() {
        let (writer, _reader) = duplex(16);
        let mut writer = WriteTimeoutIo::new(writer, Duration::MAX);
        let result = writer.write_all(&vec![0u8; 1024]).await;
        assert!(
            matches!(result, Err(ref error) if error.kind() == io::ErrorKind::TimedOut),
            "unrepresentable timeout must fail closed; got {result:?}"
        );
    }
}
