//! Explicit opt-in loopback HTTP RPC and streaming byte-range service.
//!
//! The listener never binds a non-loopback address. It creates no worker until
//! serve_until is called, caps concurrent connections through Runtime leases,
//! and streams caller-owned Read+Seek sources without writing media to disk.

#![forbid(unsafe_code)]

mod hyper_server;

use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use bytes::Bytes;
use core_runtime::{OperationContext, Runtime, RuntimeError, RuntimeStats};
use futures_util::Stream;
use serde_json::{Value, json};

const DEFAULT_MAX_HEADER_BYTES: usize = 16 * 1024;
const DEFAULT_MAX_BODY_BYTES: usize = 64 * 1024;
const DEFAULT_IO_CHUNK_BYTES: usize = 64 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_IO_CHUNK_BYTES: usize = 256 * 1024;
const MAX_HEADER_COUNT: usize = 64;
const CONNECTION_WORKER_COUNT: usize = 4;
const MAX_CONNECTION_WORKER_COUNT: usize = 32;
const CONNECTION_QUEUE_CAPACITY: usize = 16;

pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

pub struct MediaHandle {
    pub reader: Box<dyn ReadSeek + Send>,
    pub length: u64,
    pub content_type: String,
}

/// A byte-preserving native streaming response body.
pub type MediaByteStream = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send + 'static>>;

pub struct AsyncMediaHandle {
    pub stream: MediaByteStream,
    pub content_type: String,
}

pub type MediaStreamFuture =
    Pin<Box<dyn Future<Output = Result<Option<AsyncMediaHandle>, RpcError>> + Send + 'static>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaMetadata {
    pub length: u64,
    pub content_type: String,
}

/// The host owns URL resolution and media access. Implementations should return
/// a seekable CENC reader or another bounded source, not a whole-file media Vec.
/// Metadata can be resolved without opening a byte stream; the default keeps
/// existing implementations source-compatible, while range-backed sources can
/// override it to avoid building indexes or opening decoder state for HEAD.
pub trait MediaSource: Send + Sync {
    fn metadata(
        &self,
        media_id: &str,
        context: &OperationContext,
    ) -> Result<MediaMetadata, RpcError> {
        let media = self.open(media_id, context)?;
        Ok(MediaMetadata {
            length: media.length,
            content_type: media.content_type,
        })
    }

    /// Receives the owning request context so blocking source adapters can
    /// cooperatively stop before opening or fetching a media resource.
    fn open(&self, media_id: &str, context: &OperationContext) -> Result<MediaHandle, RpcError>;

    /// Optional native streaming path. The Arc receiver lets an owned async body
    /// outlive request dispatch; Ok(None) preserves the legacy seekable adapter.
    fn open_stream(
        self: Arc<Self>,
        _media_id: &str,
        _range: ByteRange,
        _context: &OperationContext,
    ) -> MediaStreamFuture {
        Box::pin(async { Ok(None) })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RpcServerOptions {
    pub max_header_bytes: usize,
    pub max_body_bytes: usize,
    pub io_chunk_bytes: usize,
    pub worker_count: usize,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
}

impl Default for RpcServerOptions {
    fn default() -> Self {
        Self {
            max_header_bytes: DEFAULT_MAX_HEADER_BYTES,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            io_chunk_bytes: DEFAULT_IO_CHUNK_BYTES,
            worker_count: CONNECTION_WORKER_COUNT,
            read_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(15),
        }
    }
}

impl RpcServerOptions {
    pub fn validate(&self) -> Result<(), RpcError> {
        if self.max_header_bytes < 256
            || self.max_header_bytes > MAX_HEADER_BYTES
            || self.max_body_bytes > MAX_BODY_BYTES
            || self.io_chunk_bytes == 0
            || self.io_chunk_bytes > MAX_IO_CHUNK_BYTES
            || self.worker_count == 0
            || self.worker_count > MAX_CONNECTION_WORKER_COUNT
            || self.read_timeout.is_zero()
            || self.write_timeout.is_zero()
        {
            return Err(RpcError::InvalidOptions);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum RpcError {
    Io(io::Error),
    InvalidAddress,
    InvalidOptions,
    InvalidRequest,
    CapabilityUnavailable,
    NotFound,
    Runtime(RuntimeError),
    WorkerPanicked,
    Cancelled,
}

impl Display for RpcError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("RPC I/O failed"),
            Self::InvalidAddress => formatter.write_str("RPC must bind to a loopback address"),
            Self::InvalidOptions => formatter.write_str("RPC server limits are invalid"),
            Self::InvalidRequest => formatter.write_str("RPC request is invalid"),
            Self::CapabilityUnavailable => formatter.write_str("RPC capability generation failed"),
            Self::NotFound => formatter.write_str("media resource was not found"),
            Self::Runtime(error) => write!(formatter, "runtime rejected RPC operation: {error}"),
            Self::WorkerPanicked => formatter.write_str("RPC connection worker panicked"),
            Self::Cancelled => formatter.write_str("RPC request was cancelled"),
        }
    }
}

impl Error for RpcError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Runtime(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for RpcError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    pub start: u64,
    pub end_inclusive: u64,
}

impl ByteRange {
    pub fn length(self) -> u64 {
        self.end_inclusive
            .saturating_sub(self.start)
            .saturating_add(1)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RangeError {
    Malformed,
    Unsatisfiable,
}

/// Parses one RFC 9110 byte-range. Multiple ranges are rejected rather than
/// buffered or coalesced. None means that no Range header was supplied.
pub fn parse_single_range(
    header: Option<&str>,
    size: u64,
) -> Result<Option<ByteRange>, RangeError> {
    let Some(header) = header else {
        return Ok(None);
    };
    let header = header.trim();
    let (unit, value) = header.split_once('=').ok_or(RangeError::Malformed)?;
    if !unit.eq_ignore_ascii_case("bytes") || value.is_empty() || value.contains(',') {
        return Err(RangeError::Malformed);
    }
    let (first, last) = value.split_once('-').ok_or(RangeError::Malformed)?;
    if first.is_empty() {
        let suffix = last.parse::<u64>().map_err(|_| RangeError::Malformed)?;
        if suffix == 0 || size == 0 {
            return Err(RangeError::Unsatisfiable);
        }
        return Ok(Some(ByteRange {
            start: size.saturating_sub(suffix),
            end_inclusive: size - 1,
        }));
    }
    let start = first.parse::<u64>().map_err(|_| RangeError::Malformed)?;
    if size == 0 || start >= size {
        return Err(RangeError::Unsatisfiable);
    }
    let end = if last.is_empty() {
        size - 1
    } else {
        let parsed = last.parse::<u64>().map_err(|_| RangeError::Malformed)?;
        if parsed < start {
            return Err(RangeError::Unsatisfiable);
        }
        parsed.min(size - 1)
    };
    Ok(Some(ByteRange {
        start,
        end_inclusive: end,
    }))
}

pub struct RpcServer {
    listener: TcpListener,
    options: RpcServerOptions,
    capability: [u8; 32],
}

impl RpcServer {
    /// Binds only to an IPv4/IPv6 loopback address. Use an explicit host action
    /// to start serving; bind itself does not spawn a thread or accept requests.
    pub fn bind(address: SocketAddr, options: RpcServerOptions) -> Result<Self, RpcError> {
        options.validate()?;
        if !address.ip().is_loopback() {
            return Err(RpcError::InvalidAddress);
        }
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let mut capability = [0_u8; 32];
        getrandom::getrandom(&mut capability).map_err(|_| RpcError::CapabilityUnavailable)?;
        Ok(Self {
            listener,
            options,
            capability,
        })
    }

    /// Native-host bootstrap handoff. Keep this bearer capability in native
    /// host memory only; never log it, persist it, or expose it to web content.
    pub fn capability_for_native_host(&self) -> String {
        encode_hex(&self.capability)
    }

    pub fn local_addr(&self) -> Result<SocketAddr, RpcError> {
        Ok(self.listener.local_addr()?)
    }

    /// Serves until stop is set. Each accepted connection must acquire a
    /// Runtime operation lease before a worker is spawned; live workers are
    /// therefore bounded by RuntimeLimits.max_concurrent_operations.
    pub fn serve_until(
        &self,
        runtime: Runtime,
        media_source: Arc<dyn MediaSource>,
        stop: &AtomicBool,
    ) -> Result<(), RpcError> {
        let listener = self.listener.try_clone()?;
        let bind_address = listener.local_addr()?;
        let capability = self.capability;
        type ConnectionTask = Box<dyn FnOnce() + Send + 'static>;
        let worker_count = self
            .options
            .worker_count
            .clamp(1, MAX_CONNECTION_WORKER_COUNT);
        let queue_capacity = worker_count
            .saturating_mul(4)
            .clamp(CONNECTION_QUEUE_CAPACITY, 128);
        let (task_sender, task_receiver) = sync_channel::<ConnectionTask>(queue_capacity);
        let task_receiver = Arc::new(Mutex::new(task_receiver));
        let mut pool_workers: Vec<JoinHandle<()>> = Vec::with_capacity(worker_count);
        let active_connections = Arc::new(Mutex::new(std::collections::HashMap::<
            u64,
            (OperationContext, TcpStream),
        >::new()));
        let next_connection_id = AtomicU64::new(1);
        let mut worker_failed = false;
        let mut accept_error: Option<io::Error> = None;

        for index in 0..worker_count {
            let receiver = Arc::clone(&task_receiver);
            let handle = thread::Builder::new()
                .name(format!("bxg-rpc-worker-{index}"))
                .spawn(move || {
                    loop {
                        let received = {
                            let guard = match receiver.lock() {
                                Ok(guard) => guard,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                            guard.recv()
                        };
                        match received {
                            Ok(task) => task(),
                            Err(_) => break,
                        }
                    }
                })?;
            pool_workers.push(handle);
        }

        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _peer)) => {
                    if stream.set_nonblocking(false).is_err() {
                        let _ = write_error(&mut stream, 500, "connection_setup_failed", None);
                        continue;
                    }
                    let shutdown_stream = match stream.try_clone() {
                        Ok(clone) => clone,
                        Err(_) => {
                            let _ = write_error(&mut stream, 500, "connection_setup_failed", None);
                            continue;
                        }
                    };
                    match runtime.begin_operation() {
                        Ok(lease) => {
                            let context = lease.context();
                            let worker_context = context.clone();
                            let options = self.options.clone();
                            let source = Arc::clone(&media_source);
                            let runtime_worker = runtime.clone();
                            let connection_id = next_connection_id.fetch_add(1, Ordering::Relaxed);
                            {
                                let mut active = match active_connections.lock() {
                                    Ok(active) => active,
                                    Err(poisoned) => poisoned.into_inner(),
                                };
                                active.insert(connection_id, (worker_context, shutdown_stream));
                            }
                            let active_for_task = Arc::clone(&active_connections);
                            let task: ConnectionTask = Box::new(move || {
                                let _lease = lease;
                                let _ = stream.set_read_timeout(Some(options.read_timeout));
                                let _ = stream.set_write_timeout(Some(options.write_timeout));
                                let _ = handle_connection(
                                    stream,
                                    context,
                                    source,
                                    options,
                                    runtime_worker,
                                    capability,
                                    bind_address,
                                );
                                let mut active = match active_for_task.lock() {
                                    Ok(active) => active,
                                    Err(poisoned) => poisoned.into_inner(),
                                };
                                active.remove(&connection_id);
                            });
                            if task_sender.send(task).is_err() {
                                let mut active = match active_connections.lock() {
                                    Ok(active) => active,
                                    Err(poisoned) => poisoned.into_inner(),
                                };
                                active.remove(&connection_id);
                            }
                        }
                        Err(RuntimeError::Saturated | RuntimeError::Closed) => {
                            let _ = write_error(&mut stream, 503, "runtime_unavailable", None);
                        }
                        Err(_) => {
                            let _ = write_error(&mut stream, 500, "runtime_error", None);
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    accept_error = Some(error);
                    break;
                }
            }
        }

        {
            let active = match active_connections.lock() {
                Ok(active) => active,
                Err(poisoned) => poisoned.into_inner(),
            };
            for (context, socket) in active.values() {
                context.cancel();
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
        drop(task_sender);
        for handle in pool_workers {
            if handle.join().is_err() {
                worker_failed = true;
            }
        }
        if worker_failed {
            return Err(RpcError::WorkerPanicked);
        }
        if let Some(error) = accept_error {
            return Err(RpcError::Io(error));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    path: String,
    headers: std::collections::HashMap<String, String>,
    body: Vec<u8>,
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        difference |= usize::from(
            left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0),
        );
    }
    difference == 0
}

fn allowed_host(value: &str, bind_address: SocketAddr) -> bool {
    value.eq_ignore_ascii_case("localhost")
        || value.eq_ignore_ascii_case(&format!("localhost:{}", bind_address.port()))
        || value.eq_ignore_ascii_case(&bind_address.to_string())
}

fn allowed_origin(value: &str, bind_address: SocketAddr) -> bool {
    value.eq_ignore_ascii_case(&format!("http://localhost:{}", bind_address.port()))
        || value.eq_ignore_ascii_case(&format!("http://{bind_address}"))
}

fn request_origin_is_allowed(
    headers: &std::collections::HashMap<String, String>,
    bind_address: SocketAddr,
) -> bool {
    match headers.get("origin") {
        Some(origin) => allowed_origin(origin, bind_address),
        None => ![
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "referer",
        ]
        .iter()
        .any(|name| headers.contains_key(*name)),
    }
}

fn has_valid_capability(
    headers: &std::collections::HashMap<String, String>,
    expected: &[u8; 32],
) -> bool {
    let Some(provided) = headers.get("x-bxg-capability") else {
        return false;
    };
    constant_time_eq(provided.as_bytes(), encode_hex(expected).as_bytes())
}

fn authorize_host_and_origin(
    headers: &std::collections::HashMap<String, String>,
    bind_address: SocketAddr,
) -> bool {
    headers
        .get("host")
        .is_some_and(|host| allowed_host(host, bind_address))
        && request_origin_is_allowed(headers, bind_address)
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn read_request(
    stream: &mut TcpStream,
    context: &OperationContext,
    options: &RpcServerOptions,
) -> Result<HttpRequest, RpcError> {
    let mut bytes = Vec::with_capacity(options.max_header_bytes.min(4096));
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        if context.is_cancelled() {
            return Err(RpcError::Cancelled);
        }
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(RpcError::InvalidRequest);
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_header_end(&bytes) {
            let end = position.saturating_add(4);
            if end > options.max_header_bytes {
                return Err(RpcError::InvalidRequest);
            }
            break end;
        }
        if bytes.len() > options.max_header_bytes {
            return Err(RpcError::InvalidRequest);
        }
    };

    let header_text =
        std::str::from_utf8(&bytes[..header_end]).map_err(|_| RpcError::InvalidRequest)?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().ok_or(RpcError::InvalidRequest)?;
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts.next().ok_or(RpcError::InvalidRequest)?;
    let path = request_parts.next().ok_or(RpcError::InvalidRequest)?;
    let version = request_parts.next().ok_or(RpcError::InvalidRequest)?;
    if request_parts.next().is_some()
        || !matches!(version, "HTTP/1.0" | "HTTP/1.1")
        || !matches!(method, "GET" | "HEAD" | "POST")
        || !path.starts_with('/')
        || path.contains('?')
        || path.contains('#')
        || path.contains('\\')
        || path.contains("..")
    {
        return Err(RpcError::InvalidRequest);
    }

    let mut headers = std::collections::HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if headers.len() >= MAX_HEADER_COUNT {
            return Err(RpcError::InvalidRequest);
        }
        let (name, value) = line.split_once(':').ok_or(RpcError::InvalidRequest)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || value
                .chars()
                .any(|character| character.is_control() && character != '\t')
        {
            return Err(RpcError::InvalidRequest);
        }
        let key = name.to_ascii_lowercase();
        if headers.insert(key, value.trim().to_owned()).is_some() {
            return Err(RpcError::InvalidRequest);
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err(RpcError::InvalidRequest);
    }
    let content_length = match headers.get("content-length") {
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| RpcError::InvalidRequest)?,
        None => 0,
    };
    if content_length > options.max_body_bytes || (method == "HEAD" && content_length != 0) {
        return Err(RpcError::InvalidRequest);
    }
    let mut body = bytes[header_end..].to_vec();
    if body.len() > content_length {
        return Err(RpcError::InvalidRequest);
    }
    while body.len() < content_length {
        if context.is_cancelled() {
            return Err(RpcError::Cancelled);
        }
        let remaining = content_length - body.len();
        let size = remaining.min(chunk.len());
        let read = stream.read(&mut chunk[..size])?;
        if read == 0 {
            return Err(RpcError::InvalidRequest);
        }
        body.extend_from_slice(&chunk[..read]);
    }

    Ok(HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        headers,
        body,
    })
}

fn handle_connection(
    mut stream: TcpStream,
    context: OperationContext,
    source: Arc<dyn MediaSource>,
    options: RpcServerOptions,
    runtime: Runtime,
    capability: [u8; 32],
    bind_address: SocketAddr,
) -> Result<(), RpcError> {
    let request = match read_request(&mut stream, &context, &options) {
        Ok(request) => request,
        Err(RpcError::Cancelled) => return Ok(()),
        Err(_) => {
            write_error(&mut stream, 400, "bad_request", None)?;
            return Ok(());
        }
    };
    if context.is_cancelled() {
        return Ok(());
    }

    if !authorize_host_and_origin(&request.headers, bind_address) {
        write_error_for_method(
            &mut stream,
            &request.method,
            403,
            "forbidden_host_or_origin",
            None,
        )?;
        return Ok(());
    }
    if matches!(request.method.as_str(), "GET" | "HEAD") && request.path == "/healthz" {
        let value = json!({"ok": true});
        return if request.method == "HEAD" {
            write_json_head(&mut stream, 200, value)
        } else {
            write_json(&mut stream, 200, value)
        };
    }
    if !has_valid_capability(&request.headers, &capability) {
        write_error_for_method(
            &mut stream,
            &request.method,
            401,
            "capability_required",
            None,
        )?;
        return Ok(());
    }
    if request.method == "POST" && request.path == "/v1/rpc" {
        let is_json = request
            .headers
            .get("content-type")
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
        if !is_json {
            write_error(&mut stream, 415, "application_json_required", None)?;
            return Ok(());
        }
        return handle_control_rpc(&mut stream, &request, &runtime);
    }
    if matches!(request.method.as_str(), "GET" | "HEAD") && request.path.starts_with("/v1/media/") {
        let media_id = &request.path["/v1/media/".len()..];
        if !valid_media_id(media_id) {
            write_error_for_method(&mut stream, &request.method, 400, "invalid_media_id", None)?;
            return Ok(());
        }
        return serve_media(&mut stream, media_id, &request, &context, &source, &options);
    }
    write_error_for_method(&mut stream, &request.method, 404, "not_found", None)?;
    Ok(())
}

fn handle_control_rpc(
    stream: &mut TcpStream,
    request: &HttpRequest,
    runtime: &Runtime,
) -> Result<(), RpcError> {
    let value: Value = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(_) => {
            write_error(stream, 400, "invalid_json", None)?;
            return Ok(());
        }
    };
    let method = match value.get("method").and_then(Value::as_str) {
        Some(method) => method,
        None => {
            write_error(stream, 400, "missing_rpc_method", None)?;
            return Ok(());
        }
    };
    handle_runtime_rpc(stream, method, &value, runtime)
}

fn handle_runtime_rpc(
    stream: &mut TcpStream,
    method: &str,
    value: &Value,
    runtime: &Runtime,
) -> Result<(), RpcError> {
    match method {
        "runtime.stats" => write_runtime_stats(stream, runtime.stats()),
        "prefetch.enqueue" => {
            let key = match value.get("key").and_then(Value::as_str) {
                Some(key) => key,
                None => return write_error(stream, 400, "missing_prefetch_key", None),
            };
            let estimated_bytes = match value.get("estimated_bytes").and_then(Value::as_u64) {
                Some(bytes) => bytes,
                None => return write_error(stream, 400, "invalid_prefetch_size", None),
            };
            let priority = match value
                .get("priority")
                .and_then(Value::as_i64)
                .and_then(|number| i32::try_from(number).ok())
            {
                Some(priority) => priority,
                None => return write_error(stream, 400, "invalid_prefetch_priority", None),
            };
            let result = runtime.enqueue_prefetch(core_runtime::PrefetchRequest {
                key: key.to_owned(),
                estimated_bytes,
                priority,
            });
            match result {
                Ok(core_runtime::PrefetchEnqueue::Queued) => {
                    write_json(stream, 202, json!({"queued": true}))
                }
                Ok(core_runtime::PrefetchEnqueue::AlreadyOutstanding) => {
                    write_json(stream, 200, json!({"queued": false, "duplicate": true}))
                }
                Err(RuntimeError::PrefetchQueueFull) => {
                    write_error(stream, 429, "prefetch_queue_full", None)
                }
                Err(RuntimeError::Closed) => write_error(stream, 503, "runtime_closed", None),
                Err(_) => write_error(stream, 400, "invalid_prefetch_request", None),
            }
        }
        "prefetch.complete" => {
            let key = match value.get("key").and_then(Value::as_str) {
                Some(key) => key,
                None => return write_error(stream, 400, "missing_prefetch_key", None),
            };
            let completed = runtime.complete_prefetch(key);
            write_json(stream, 200, json!({"completed": completed}))
        }
        _ => write_error(stream, 501, "unsupported_rpc_method", None),
    }
}

fn write_runtime_stats(stream: &mut TcpStream, stats: RuntimeStats) -> Result<(), RpcError> {
    write_json(
        stream,
        200,
        json!({
            "closed": stats.closed,
            "active_operations": stats.active_operations,
            "max_concurrent_operations": stats.max_concurrent_operations,
            "cache": {
                "entries": stats.cache.entries,
                "bytes": stats.cache.bytes
            },
            "prefetch": {
                "queued": stats.prefetch.queued,
                "in_flight": stats.prefetch.in_flight,
                "reserved_bytes": stats.prefetch.reserved_bytes
            }
        }),
    )
}

fn serve_media(
    stream: &mut TcpStream,
    media_id: &str,
    request: &HttpRequest,
    context: &OperationContext,
    source: &Arc<dyn MediaSource>,
    options: &RpcServerOptions,
) -> Result<(), RpcError> {
    if context.is_cancelled() {
        return Ok(());
    }
    let is_head = request.method == "HEAD";
    let (length, content_type, mut reader) = if is_head {
        let metadata = match source.metadata(media_id, context) {
            Ok(metadata) => metadata,
            Err(RpcError::Cancelled) => return Ok(()),
            Err(RpcError::NotFound) => {
                write_error_for_method(stream, &request.method, 404, "media_not_found", None)?;
                return Ok(());
            }
            Err(_) => {
                write_error_for_method(stream, &request.method, 502, "media_unavailable", None)?;
                return Ok(());
            }
        };
        (metadata.length, metadata.content_type, None)
    } else {
        let media = match source.open(media_id, context) {
            Ok(media) => media,
            Err(RpcError::Cancelled) => return Ok(()),
            Err(RpcError::NotFound) => {
                write_error_for_method(stream, &request.method, 404, "media_not_found", None)?;
                return Ok(());
            }
            Err(_) => {
                write_error_for_method(stream, &request.method, 502, "media_unavailable", None)?;
                return Ok(());
            }
        };
        (media.length, media.content_type, Some(media.reader))
    };
    let requested =
        match parse_single_range(request.headers.get("range").map(String::as_str), length) {
            Ok(range) => range,
            Err(RangeError::Malformed) => {
                write_error_for_method(stream, &request.method, 400, "malformed_range", None)?;
                return Ok(());
            }
            Err(RangeError::Unsatisfiable) => {
                write_error_for_method(
                    stream,
                    &request.method,
                    416,
                    "range_not_satisfiable",
                    Some(format!(
                        "Accept-Ranges: bytes\r\nContent-Range: bytes */{length}\r\n"
                    )),
                )?;
                return Ok(());
            }
        };
    let selected = requested.unwrap_or(if length == 0 {
        ByteRange {
            start: 0,
            end_inclusive: 0,
        }
    } else {
        ByteRange {
            start: 0,
            end_inclusive: length - 1,
        }
    });
    let content_length = if length == 0 { 0 } else { selected.length() };
    if !is_head {
        reader
            .as_mut()
            .ok_or(RpcError::InvalidRequest)?
            .seek(SeekFrom::Start(selected.start))
            .map_err(RpcError::Io)?;
    }
    let status = if requested.is_some() { 206 } else { 200 };
    let content_type = safe_content_type(&content_type);
    let mut extra_headers = String::from("Accept-Ranges: bytes\r\n");
    if let Some(range) = requested {
        extra_headers.push_str(&format!(
            "Content-Range: bytes {}-{}/{}\r\n",
            range.start, range.end_inclusive, length
        ));
    }
    write_response_head(
        stream,
        status,
        &content_type,
        content_length,
        Some(&extra_headers),
    )?;
    if is_head {
        return Ok(());
    }
    let mut reader = reader.ok_or(RpcError::InvalidRequest)?;
    let mut remaining = content_length;
    let mut buffer = vec![0u8; options.io_chunk_bytes.min(MAX_IO_CHUNK_BYTES)];
    while remaining > 0 {
        if context.is_cancelled() {
            return Ok(());
        }
        let wanted = usize::try_from(remaining.min(buffer.len() as u64))
            .map_err(|_| RpcError::InvalidRequest)?;
        let read = reader.read(&mut buffer[..wanted])?;
        if read == 0 {
            return Err(RpcError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "media source ended before declared length",
            )));
        }
        stream.write_all(&buffer[..read])?;
        remaining = remaining.saturating_sub(read as u64);
    }
    Ok(())
}

fn valid_media_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn safe_content_type(value: &str) -> String {
    if value.len() > 1024 {
        return "application/octet-stream".to_owned();
    }
    let media_type = value.split(';').next().unwrap_or("").trim();
    if let Some((ty, subty)) = media_type.split_once('/') {
        let ty = ty.trim();
        let subty = subty.trim();
        let valid_token = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
        };
        if !subty.contains('/')
            && ty.len() + 1 + subty.len() <= 128
            && valid_token(ty)
            && valid_token(subty)
        {
            return format!("{}/{}", ty.to_ascii_lowercase(), subty.to_ascii_lowercase());
        }
    }
    "application/octet-stream".to_owned()
}

fn write_json(stream: &mut TcpStream, status: u16, value: Value) -> Result<(), RpcError> {
    write_json_with_body(stream, status, value, true)
}

fn write_json_head(stream: &mut TcpStream, status: u16, value: Value) -> Result<(), RpcError> {
    write_json_with_body(stream, status, value, false)
}

fn write_json_with_body(
    stream: &mut TcpStream,
    status: u16,
    value: Value,
    send_body: bool,
) -> Result<(), RpcError> {
    let body = serde_json::to_vec(&value).map_err(|_| RpcError::InvalidRequest)?;
    write_response_head(stream, status, "application/json", body.len() as u64, None)?;
    if send_body {
        stream.write_all(&body)?;
    }
    Ok(())
}

fn write_error(
    stream: &mut TcpStream,
    status: u16,
    code: &str,
    extra_header: Option<String>,
) -> Result<(), RpcError> {
    write_error_with_body(stream, status, code, extra_header, true)
}

fn write_error_for_method(
    stream: &mut TcpStream,
    method: &str,
    status: u16,
    code: &str,
    extra_header: Option<String>,
) -> Result<(), RpcError> {
    write_error_with_body(stream, status, code, extra_header, method != "HEAD")
}

fn write_error_with_body(
    stream: &mut TcpStream,
    status: u16,
    code: &str,
    extra_header: Option<String>,
    send_body: bool,
) -> Result<(), RpcError> {
    let body = format!("{{\"error\":\"{code}\"}}");
    write_response_head(
        stream,
        status,
        "application/json",
        body.len() as u64,
        extra_header.as_deref(),
    )?;
    if send_body {
        stream.write_all(body.as_bytes())?;
    }
    Ok(())
}

fn write_response_head(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    content_length: u64,
    extra_header: Option<&str>,
) -> Result<(), RpcError> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\nConnection: close\r\n"
    )?;
    if let Some(header) = extra_header {
        stream.write_all(header.as_bytes())?;
    }
    stream.write_all(b"\r\n")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        ByteRange, MediaHandle, MediaSource, RangeError, RpcError, RpcServer, RpcServerOptions,
        parse_single_range,
    };
    use core_runtime::{Runtime, RuntimeLimits};
    use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
    use std::net::{Shutdown, SocketAddr, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};
    struct MemorySource;

    impl MediaSource for MemorySource {
        fn open(
            &self,
            media_id: &str,
            context: &core_runtime::OperationContext,
        ) -> Result<MediaHandle, RpcError> {
            if context.is_cancelled() {
                return Err(RpcError::Cancelled);
            }
            if media_id != "sample" {
                return Err(RpcError::NotFound);
            }
            Ok(MediaHandle {
                reader: Box::new(Cursor::new(b"abcdefghij".to_vec())),
                length: 10,
                content_type: "video/mp4".to_owned(),
            })
        }
    }

    struct LargeSource;

    struct RepeatingReader {
        position: u64,
        length: u64,
    }

    impl Read for RepeatingReader {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            let remaining = self.length.saturating_sub(self.position);
            let amount = usize::try_from(remaining.min(output.len() as u64))
                .map_err(|_| io::Error::other("range does not fit the host"))?;
            output[..amount].fill(b'x');
            self.position = self.position.saturating_add(amount as u64);
            Ok(amount)
        }
    }

    impl Seek for RepeatingReader {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            let next = match from {
                SeekFrom::Start(position) => i128::from(position),
                SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
                SeekFrom::End(offset) => i128::from(self.length) + i128::from(offset),
            };
            if next < 0 || next > i128::from(u64::MAX) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid seek"));
            }
            self.position = next as u64;
            Ok(self.position)
        }
    }

    impl MediaSource for LargeSource {
        fn open(
            &self,
            media_id: &str,
            context: &core_runtime::OperationContext,
        ) -> Result<MediaHandle, RpcError> {
            if context.is_cancelled() {
                return Err(RpcError::Cancelled);
            }
            if media_id != "large" {
                return Err(RpcError::NotFound);
            }
            let length = 64 * 1024 * 1024;
            Ok(MediaHandle {
                reader: Box::new(RepeatingReader {
                    position: 0,
                    length,
                }),
                length,
                content_type: "video/mp4".to_owned(),
            })
        }
    }

    fn fetch_range(
        address: SocketAddr,
        range: &'static str,
        capability: &str,
    ) -> io::Result<Vec<u8>> {
        let mut client = TcpStream::connect(address)?;
        write!(
            client,
            "GET /v1/media/sample HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {capability}\r\nRange: {range}\r\n\r\n"
        )?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        Ok(response)
    }

    #[test]
    fn parses_open_ended_suffix_and_clamped_ranges() {
        assert_eq!(
            parse_single_range(Some("bytes=2-5"), 10),
            Ok(Some(ByteRange {
                start: 2,
                end_inclusive: 5
            }))
        );
        assert_eq!(
            parse_single_range(Some("bytes=7-"), 10),
            Ok(Some(ByteRange {
                start: 7,
                end_inclusive: 9
            }))
        );
        assert_eq!(
            parse_single_range(Some("bytes=-4"), 10),
            Ok(Some(ByteRange {
                start: 6,
                end_inclusive: 9
            }))
        );
        assert_eq!(
            parse_single_range(Some("bytes=2-99"), 10),
            Ok(Some(ByteRange {
                start: 2,
                end_inclusive: 9
            }))
        );
    }

    #[test]
    fn rejects_multiple_malformed_and_unsatisfiable_ranges() {
        assert_eq!(
            parse_single_range(Some("bytes=0-1,4-5"), 10),
            Err(RangeError::Malformed)
        );
        assert_eq!(
            parse_single_range(Some("items=0-1"), 10),
            Err(RangeError::Malformed)
        );
        assert_eq!(
            parse_single_range(Some("bytes=10-"), 10),
            Err(RangeError::Unsatisfiable)
        );
        assert_eq!(
            parse_single_range(Some("bytes=-0"), 10),
            Err(RangeError::Unsatisfiable)
        );
        assert_eq!(
            parse_single_range(Some("bytes=0-1"), 0),
            Err(RangeError::Unsatisfiable)
        );
    }

    #[test]
    fn rejects_non_loopback_binding() -> Result<(), Box<dyn std::error::Error>> {
        let address = SocketAddr::from(([0, 0, 0, 0], 0));
        assert!(matches!(
            RpcServer::bind(address, RpcServerOptions::default()),
            Err(RpcError::InvalidAddress)
        ));
        Ok(())
    }

    #[test]
    fn serves_exact_partial_content_from_caller_owned_seekable_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RpcServerOptions::default(),
        )?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));

        let mut client = TcpStream::connect(address)?;
        let media_request = format!(
            "GET /v1/media/sample HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {capability}\r\nRange: bytes=2-5\r\n\r\n"
        );
        client.write_all(media_request.as_bytes())?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        let text = String::from_utf8(response)?;
        assert!(text.contains("HTTP/1.1 206 Partial Content"));
        assert!(text.contains("Accept-Ranges: bytes"));
        assert!(text.contains("Content-Range: bytes 2-5/10"));
        assert!(text.ends_with("cdef"));

        let mut head_client = TcpStream::connect(address)?;
        write!(
            head_client,
            "HEAD /v1/media/sample HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {capability}\r\nRange: bytes=2-5\r\n\r\n"
        )?;
        let mut head_response = Vec::new();
        head_client.read_to_end(&mut head_response)?;
        let head_text = String::from_utf8(head_response)?;
        assert!(head_text.contains("HTTP/1.1 206 Partial Content"));
        assert!(head_text.contains("Content-Length: 4"));
        assert!(head_text.contains("Content-Range: bytes 2-5/10"));
        assert!(head_text.ends_with("\r\n\r\n"));
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| std::io::Error::other("RPC accept loop panicked"))??;
        assert_eq!(runtime.active_operations(), 0);
        Ok(())
    }

    #[test]
    fn serves_bounded_runtime_stats_over_json_rpc() -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RpcServerOptions::default(),
        )?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));

        let body = br#"{"method":"runtime.stats"}"#;
        let mut client = TcpStream::connect(address)?;
        write!(
            client,
            "POST /v1/rpc HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            capability,
            body.len()
        )?;
        client.write_all(body)?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        let text = String::from_utf8(response)?;
        assert!(text.contains("HTTP/1.1 200 OK"));
        assert!(text.contains("\"max_concurrent_operations\":4"));
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| std::io::Error::other("RPC accept loop panicked"))??;
        Ok(())
    }

    #[test]
    fn serves_concurrent_range_requests_with_independent_readers()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RpcServerOptions::default(),
        )?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));

        let first_capability = capability.clone();
        let second_capability = capability.clone();
        let first = thread::spawn(move || fetch_range(address, "bytes=0-1", &first_capability));
        let second = thread::spawn(move || fetch_range(address, "bytes=8-9", &second_capability));
        let first_response = first
            .join()
            .map_err(|_| std::io::Error::other("first range client panicked"))??;
        let second_response = second
            .join()
            .map_err(|_| std::io::Error::other("second range client panicked"))??;
        assert!(first_response.ends_with(b"ab"));
        assert!(second_response.ends_with(b"ij"));
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| std::io::Error::other("RPC accept loop panicked"))??;
        assert_eq!(runtime.active_operations(), 0);
        Ok(())
    }

    #[test]
    fn server_shutdown_cancels_partial_request_and_releases_lease()
    -> Result<(), Box<dyn std::error::Error>> {
        let options = RpcServerOptions {
            read_timeout: Duration::from_secs(1),
            ..RpcServerOptions::default()
        };
        let server = RpcServer::bind(SocketAddr::from(([127, 0, 0, 1], 0)), options)?;
        let address = server.local_addr()?;
        let runtime_limits = RuntimeLimits {
            max_concurrent_operations: 1,
            ..RuntimeLimits::default()
        };
        let runtime = Runtime::new(runtime_limits, 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));

        let mut client = TcpStream::connect(address)?;
        client.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost")?;
        for _ in 0..100 {
            if runtime.active_operations() == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runtime.active_operations(), 1);
        // The admission path rejects before reading the request. Keep this
        // second connection empty so unread client bytes cannot turn the server's
        // complete 503 response into a platform-dependent TCP RST on close.
        let mut saturated = TcpStream::connect(address)?;
        let mut unavailable = Vec::new();
        let mut buffer = [0u8; 512];
        loop {
            match saturated.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => unavailable.extend_from_slice(&buffer[..count]),
                Err(error)
                    if error.kind() == io::ErrorKind::ConnectionReset
                        && unavailable.ends_with(b"{\"error\":\"runtime_unavailable\"}") =>
                {
                    // Linux may report RST when a server rejects a connection
                    // before consuming the already-sent request bytes. The
                    // complete 503 response must still have reached the peer.
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        let unavailable = String::from_utf8(unavailable)?;
        assert!(unavailable.contains("HTTP/1.1 503 Service Unavailable"));
        assert!(unavailable.ends_with("{\"error\":\"runtime_unavailable\"}"));
        let shutdown_started = Instant::now();
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| std::io::Error::other("RPC accept loop panicked"))??;
        assert!(shutdown_started.elapsed() < Duration::from_millis(500));
        assert_eq!(runtime.active_operations(), 0);
        drop(client);
        Ok(())
    }

    #[test]
    fn disconnected_media_client_releases_streaming_operation()
    -> Result<(), Box<dyn std::error::Error>> {
        let options = RpcServerOptions {
            io_chunk_bytes: 16 * 1024,
            write_timeout: Duration::from_millis(100),
            ..RpcServerOptions::default()
        };
        let server = RpcServer::bind(SocketAddr::from(([127, 0, 0, 1], 0)), options)?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(LargeSource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));

        let mut client = TcpStream::connect(address)?;
        let media_request = format!(
            "GET /v1/media/large HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {capability}\r\n\r\n"
        );
        client.write_all(media_request.as_bytes())?;
        for _ in 0..100 {
            if runtime.active_operations() == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runtime.active_operations(), 1);
        client.shutdown(Shutdown::Both)?;
        drop(client);
        for _ in 0..200 {
            if runtime.active_operations() == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| std::io::Error::other("RPC accept loop panicked"))??;
        assert_eq!(runtime.active_operations(), 0);
        Ok(())
    }

    #[test]
    fn returns_400_for_multiple_range_request() -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RpcServerOptions::default(),
        )?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));

        let mut client = TcpStream::connect(address)?;
        let media_request = format!(
            "GET /v1/media/sample HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {capability}\r\nRange: bytes=0-1,4-5\r\n\r\n"
        );
        client.write_all(media_request.as_bytes())?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        let text = String::from_utf8(response)?;
        assert!(text.contains("HTTP/1.1 400 Bad Request"));
        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| std::io::Error::other("RPC accept loop panicked"))??;
        Ok(())
    }

    #[test]
    fn returns_416_with_unsatisfied_range_size() -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RpcServerOptions::default(),
        )?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));

        let mut client = TcpStream::connect(address)?;
        let media_request = format!(
            "GET /v1/media/sample HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {capability}\r\nRange: bytes=20-30\r\n\r\n"
        );
        client.write_all(media_request.as_bytes())?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        let text = String::from_utf8(response)?;
        assert!(text.contains("HTTP/1.1 416 Range Not Satisfiable"));
        assert!(text.contains("Accept-Ranges: bytes"));
        assert!(text.contains("Content-Range: bytes */10"));
        stop.store(true, Ordering::Release);
        worker.join().map_err(|_| "RPC accept loop panicked")??;
        Ok(())
    }
    fn rpc_post(
        address: SocketAddr,
        host: &str,
        capability: Option<&str>,
        origin: Option<&str>,
        fetch_site: Option<&str>,
        content_type: &str,
        body: &[u8],
    ) -> io::Result<String> {
        let mut request = format!(
            "POST /v1/rpc HTTP/1.1\r\nHost: {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n",
            host,
            content_type,
            body.len()
        );
        if let Some(capability) = capability {
            request.push_str(&format!("X-BXG-Capability: {capability}\r\n"));
        }
        if let Some(origin) = origin {
            request.push_str(&format!("Origin: {origin}\r\n"));
        }
        if let Some(fetch_site) = fetch_site {
            request.push_str(&format!("Sec-Fetch-Site: {fetch_site}\r\n"));
        }
        request.push_str("\r\n");
        let mut client = TcpStream::connect(address)?;
        client.write_all(request.as_bytes())?;
        client.write_all(body)?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        String::from_utf8(response)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    #[test]
    fn head_range_errors_have_no_response_body() -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RpcServerOptions::default(),
        )?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));
        let mut client = TcpStream::connect(address)?;
        client.write_all(format!(
            "HEAD /v1/media/sample HTTP/1.1\r\nHost: localhost\r\nX-BXG-Capability: {capability}\r\nRange: bytes=20-30\r\n\r\n"
        ).as_bytes())?;
        let mut response = Vec::new();
        client.read_to_end(&mut response)?;
        let text = String::from_utf8(response)?;
        assert!(text.contains("HTTP/1.1 416 Range Not Satisfiable"));
        let body = text
            .split_once("\r\n\r\n")
            .map(|(_, body)| body)
            .unwrap_or("");
        assert!(
            body.is_empty(),
            "HEAD error unexpectedly had a body: {body:?}"
        );
        stop.store(true, Ordering::Release);
        worker.join().map_err(|_| "RPC accept loop panicked")??;
        Ok(())
    }

    #[test]
    fn rpc_requires_capability_trusted_origin_host_and_json_before_mutation()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = RpcServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RpcServerOptions::default(),
        )?;
        let address = server.local_addr()?;
        let capability = server.capability_for_native_host();
        let runtime = Runtime::new(RuntimeLimits::default(), 8)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let runtime_server = runtime.clone();
        let source: Arc<dyn MediaSource> = Arc::new(MemorySource);
        let worker =
            thread::spawn(move || server.serve_until(runtime_server, source, &stop_server));
        let body = br#"{"method":"prefetch.enqueue","key":"auth-regression","estimated_bytes":1,"priority":1}"#;

        let unauthenticated = rpc_post(
            address,
            "localhost",
            None,
            None,
            None,
            "application/json",
            body,
        )?;
        assert!(unauthenticated.contains("HTTP/1.1 401 Unauthorized"));
        assert_eq!(runtime.prefetch_stats().queued, 0);

        let foreign_origin = rpc_post(
            address,
            "localhost",
            Some(&capability),
            Some("http://evil.example"),
            None,
            "application/json",
            body,
        )?;
        assert!(foreign_origin.contains("HTTP/1.1 403 Forbidden"));
        assert_eq!(runtime.prefetch_stats().queued, 0);

        let missing_browser_origin = rpc_post(
            address,
            "localhost",
            Some(&capability),
            None,
            Some("cross-site"),
            "application/json",
            body,
        )?;
        assert!(missing_browser_origin.contains("HTTP/1.1 403 Forbidden"));
        assert_eq!(runtime.prefetch_stats().queued, 0);

        let forged_host = rpc_post(
            address,
            "evil.example",
            Some(&capability),
            None,
            None,
            "application/json",
            body,
        )?;
        assert!(forged_host.contains("HTTP/1.1 403 Forbidden"));
        assert_eq!(runtime.prefetch_stats().queued, 0);

        let wrong_content_type = rpc_post(
            address,
            "localhost",
            Some(&capability),
            None,
            None,
            "text/plain",
            body,
        )?;
        assert!(wrong_content_type.contains("HTTP/1.1 415 Unsupported Media Type"));
        assert_eq!(runtime.prefetch_stats().queued, 0);

        let unauthenticated_media = {
            let mut client = TcpStream::connect(address)?;
            client.write_all(b"GET /v1/media/sample HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
            let mut response = Vec::new();
            client.read_to_end(&mut response)?;
            String::from_utf8(response)?
        };
        assert!(unauthenticated_media.contains("HTTP/1.1 401 Unauthorized"));

        let authorized_native = rpc_post(
            address,
            "localhost",
            Some(&capability),
            None,
            None,
            "application/json; charset=utf-8",
            body,
        )?;
        assert!(authorized_native.contains("HTTP/1.1 202 Accepted"));
        assert_eq!(runtime.prefetch_stats().queued, 1);

        stop.store(true, Ordering::Release);
        worker
            .join()
            .map_err(|_| std::io::Error::other("RPC accept loop panicked"))??;
        assert_eq!(runtime.active_operations(), 0);
        Ok(())
    }
}
