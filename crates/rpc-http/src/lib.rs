//! Explicit opt-in loopback HTTP RPC and streaming byte-range service.
//!
//! The listener is served by Hyper's async implementation. It binds only to
//! loopback, starts only when serve_until_hyper is explicitly called, and streams
//! caller-owned sources without writing media to disk.

#![forbid(unsafe_code)]

mod hyper_server;

use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::future::Future;
use std::io::{self, Read, Seek};
use std::net::{SocketAddr, TcpListener};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use core_runtime::{OperationContext, RuntimeError};
use futures_util::Stream;

const DEFAULT_MAX_HEADER_BYTES: usize = 16 * 1024;
const DEFAULT_MAX_BODY_BYTES: usize = 64 * 1024;
const DEFAULT_IO_CHUNK_BYTES: usize = 64 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_IO_CHUNK_BYTES: usize = 256 * 1024;
const CONNECTION_WORKER_COUNT: usize = 4;
const MAX_CONNECTION_WORKER_COUNT: usize = 32;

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

    /// Non-blocking metadata fast path for sources with an in-memory cache.
    /// Returning `None` falls back to `metadata()` on the blocking pool.
    fn cached_metadata(&self, _media_id: &str) -> Option<MediaMetadata> {
        None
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
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{ByteRange, RangeError, RpcServerOptions, parse_single_range};

    #[test]
    fn single_range_parser_preserves_supported_byte_range_semantics() {
        assert_eq!(
            parse_single_range(Some("bytes=2-5"), 10).unwrap(),
            Some(ByteRange {
                start: 2,
                end_inclusive: 5,
            })
        );
        assert_eq!(
            parse_single_range(Some("bytes=-3"), 10).unwrap(),
            Some(ByteRange {
                start: 7,
                end_inclusive: 9,
            })
        );
        assert_eq!(
            parse_single_range(Some("bytes=7-"), 10).unwrap(),
            Some(ByteRange {
                start: 7,
                end_inclusive: 9,
            })
        );
    }

    #[test]
    fn single_range_parser_rejects_bad_and_unsatisfiable_ranges() {
        assert_eq!(
            parse_single_range(Some("bytes=0-1,4-5"), 10),
            Err(RangeError::Malformed)
        );
        assert_eq!(
            parse_single_range(Some("items=0-1"), 10),
            Err(RangeError::Malformed)
        );
        assert_eq!(
            parse_single_range(Some("bytes=10-12"), 10),
            Err(RangeError::Unsatisfiable)
        );
        assert_eq!(
            parse_single_range(Some("bytes=-0"), 10),
            Err(RangeError::Unsatisfiable)
        );
        assert_eq!(
            parse_single_range(Some("bytes=4-2"), 10),
            Err(RangeError::Unsatisfiable)
        );
    }

    #[test]
    fn default_server_options_are_valid_and_invalid_limits_are_rejected() {
        assert!(RpcServerOptions::default().validate().is_ok());
        let invalid = RpcServerOptions {
            worker_count: 0,
            ..RpcServerOptions::default()
        };
        assert!(invalid.validate().is_err());
    }
}
