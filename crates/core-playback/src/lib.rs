//! Platform-neutral playback contracts and bounded V103 response parsing.
//!
//! Wrapped DRM material is opaque, stream-scoped and redacted from every
//! ordinary formatting/serialization path.

#![forbid(unsafe_code)]

pub mod identity;
pub mod passport_identity;
pub mod resolver;
pub mod v103;
pub mod v103_transport;
pub use identity::{
    CancellationToken, PlaybackIdentity, PlaybackIdentityCache, PlaybackIdentityError,
};
#[cfg(not(target_arch = "wasm32"))]
pub use passport_identity::SystemPassportEntropy;
pub use passport_identity::{PassportEntropy, PassportMiniReelIdentityProvider};
pub use resolver::{
    PlaybackIdentityProvider, PlaybackProfile, PlaybackProtocol, PlaybackRequest,
    PlaybackResolveFailure, PlaybackResolveResult, PlaybackResolver, PlaybackResponse,
    PlaybackTransport,
};
pub use v103::{
    V103_PLAYBACK_DEFAULT_API_ORIGIN, V103_PLAYBACK_DYNAMIC_PATH, V103_PLAYBACK_LEGACY_PATH,
    V103_PLAYBACK_VERSION_CODE, V103_PLAYBACK_VERSION_NAME, V103_PLAYBACK_VIDEO_TAB_PATH,
    V103DeviceMetadata, V103LegacySigner, V103PlaybackProfile, V103PlaybackProtocol,
};
pub use v103_transport::{V103PlaybackTransport, V103TransportConfig};

/// Derives the AES-128 content key from an opaque Spade key-material envelope.
/// The wrapper is validated and redacted before the derivation routine is called.
pub fn derive_spade_content_key(encoded: &str) -> Result<PlaybackDerivedKey, PlaybackError> {
    let material = PlaybackKeyMaterial::new(encoded)?;
    derive_spade(&material.encoded())
}

use std::fmt::{self, Debug, Display, Formatter};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::{Zeroize, Zeroizing};

const MAX_STREAMS: usize = 32;
const MAX_KEY_ENCODED: usize = 24 * 1024;
const MAX_KEY_DECODED: usize = 16 * 1024;
const FALLBACK_VARIANTS: [&str; 5] = [
    "codec_type=1&force_codec=h264",
    "codec_type=1",
    "codec_type=3",
    "codec_type=0&force_codec=h264",
    "",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackError {
    InvalidArgument,
    InvalidResponse,
    DeviceRejected,
    NoCompatibleStream,
    InvalidKeyMaterial,
    RequestBudgetExceeded,
    Canceled,
    Timeout,
    Transport,
    ResponseTooLarge,
    Signature,
    ConcurrencyLimit,
    RedirectRejected,
}

impl Display for PlaybackError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let code = match self {
            Self::InvalidArgument => "invalid_argument",
            Self::InvalidResponse => "invalid_response",
            Self::DeviceRejected => "device_rejected",
            Self::NoCompatibleStream => "no_compatible_stream",
            Self::InvalidKeyMaterial => "invalid_key_material",
            Self::RequestBudgetExceeded => "request_budget_exceeded",
            Self::Canceled => "canceled",
            Self::Timeout => "timeout",
            Self::Transport => "transport",
            Self::ResponseTooLarge => "response_too_large",
            Self::Signature => "signature",
            Self::ConcurrencyLimit => "concurrency_limit",
            Self::RedirectRejected => "redirect_rejected",
        };
        formatter.write_str(code)
    }
}

impl std::error::Error for PlaybackError {}

/// Preserves the route's partial candidate when a primary response is invalid.
/// The compatibility baseline may still expose a usable fallback_api even when
/// the primary video model cannot be parsed or selected.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackParseOutcome {
    pub candidate: Option<PlaybackCandidate>,
    pub error: Option<PlaybackError>,
}

impl PlaybackParseOutcome {
    pub fn success(candidate: PlaybackCandidate) -> Self {
        Self {
            candidate: Some(candidate),
            error: None,
        }
    }

    pub fn failure(error: PlaybackError, candidate: Option<PlaybackCandidate>) -> Self {
        Self {
            candidate,
            error: Some(error),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackRoute {
    VideoTab,
    SingleV5,
    DynamicV5,
    MultiV5,
    NoSceneMultiV5,
    Legacy,
}

impl PlaybackRoute {
    pub const ORDER: [Self; 6] = [
        Self::VideoTab,
        Self::SingleV5,
        Self::DynamicV5,
        Self::MultiV5,
        Self::NoSceneMultiV5,
        Self::Legacy,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VideoTab => "video_tab",
            Self::SingleV5 => "single_v5",
            Self::DynamicV5 => "dynamic_v5",
            Self::MultiV5 => "multi_v5",
            Self::NoSceneMultiV5 => "no_scene_multi_v5",
            Self::Legacy => "legacy",
        }
    }

    pub const fn max_attempts(self, default_origin_failover: bool, content_type: i32) -> u8 {
        match self {
            Self::VideoTab => {
                if default_origin_failover {
                    2
                } else {
                    1
                }
            }
            Self::SingleV5 => 3,
            Self::MultiV5 => 2,
            Self::DynamicV5 | Self::Legacy => 1,
            Self::NoSceneMultiV5 => {
                if content_type == 1 {
                    1
                } else {
                    0
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackSigningMode {
    Unspecified,
    V5,
    PreSigned,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackFailureKind {
    None,
    Canceled,
    Timeout,
    Authentication,
    Signature,
    RateLimited,
    Server,
    RouteUnavailable,
    EmptyResponse,
    InvalidResponse,
    NoCompatibleStream,
    DeviceRejected,
    DevicePrecondition,
    RequestBudget,
    ConcurrencyLimit,
    ResponseTooLarge,
    Transport,
    HttpStatus,
    Protocol,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaybackProtocolError {
    kind: PlaybackFailureKind,
}

impl PlaybackProtocolError {
    pub fn new(kind: PlaybackFailureKind) -> Self {
        let accepted = matches!(
            kind,
            PlaybackFailureKind::Authentication
                | PlaybackFailureKind::DeviceRejected
                | PlaybackFailureKind::DevicePrecondition
                | PlaybackFailureKind::Signature
                | PlaybackFailureKind::RateLimited
                | PlaybackFailureKind::Server
                | PlaybackFailureKind::InvalidResponse
                | PlaybackFailureKind::EmptyResponse
                | PlaybackFailureKind::RouteUnavailable
                | PlaybackFailureKind::NoCompatibleStream
        );
        Self {
            kind: if accepted {
                kind
            } else {
                PlaybackFailureKind::Protocol
            },
        }
    }

    pub const fn kind(&self) -> PlaybackFailureKind {
        self.kind
    }
}

impl Display for PlaybackProtocolError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "playback protocol error: {:?}", self.kind)
    }
}

impl std::error::Error for PlaybackProtocolError {}

#[derive(Clone, Default, Eq, PartialEq)]
pub struct PlaybackKeyMaterial {
    encoded: String,
}

impl Drop for PlaybackKeyMaterial {
    fn drop(&mut self) {
        self.encoded.zeroize();
    }
}

impl PlaybackKeyMaterial {
    pub fn new(encoded: &str) -> Result<Self, PlaybackError> {
        let normalized = encoded.trim();
        if normalized.is_empty() || normalized.len() > MAX_KEY_ENCODED {
            return Err(PlaybackError::InvalidKeyMaterial);
        }
        let decoded = Zeroizing::new(decode_standard_base64(normalized)?);
        if decoded.len() < 4 || decoded.len() > MAX_KEY_DECODED {
            return Err(PlaybackError::InvalidKeyMaterial);
        }
        Ok(Self {
            encoded: normalized.to_owned(),
        })
    }

    pub fn is_zero(&self) -> bool {
        self.encoded.is_empty()
    }

    /// Explicitly sensitive escape hatch for a DRM adapter. Never log or persist it.
    pub fn encoded(&self) -> String {
        self.encoded.clone()
    }
}

impl Display for PlaybackKeyMaterial {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

impl Debug for PlaybackKeyMaterial {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("PlaybackKeyMaterial([REDACTED])")
    }
}

#[derive(Clone, Default, Eq, PartialEq)]
pub struct PlaybackDerivedKey {
    hex: String,
    version: String,
}

impl Drop for PlaybackDerivedKey {
    fn drop(&mut self) {
        self.hex.zeroize();
        self.version.zeroize();
    }
}

impl PlaybackDerivedKey {
    pub fn hex(&self) -> String {
        self.hex.clone()
    }

    pub fn version(&self) -> String {
        self.version.clone()
    }

    /// Length of the derived hexadecimal key without cloning secret key material.
    pub fn hex_len(&self) -> usize {
        self.hex.len()
    }

    /// Returns the derived AES-128 key in zeroizing binary storage.
    /// Callers must never log, serialize, or persist this value.
    pub fn aes128_key(&self) -> Result<Zeroizing<[u8; 16]>, PlaybackError> {
        let encoded = self.hex.as_bytes();
        if encoded.len() != 32 {
            return Err(PlaybackError::InvalidKeyMaterial);
        }
        let mut key = [0u8; 16];
        for (index, pair) in encoded.chunks_exact(2).enumerate() {
            let high = match pair[0] {
                b'0'..=b'9' => pair[0] - b'0',
                b'a'..=b'f' => pair[0] - b'a' + 10,
                b'A'..=b'F' => pair[0] - b'A' + 10,
                _ => return Err(PlaybackError::InvalidKeyMaterial),
            };
            let low = match pair[1] {
                b'0'..=b'9' => pair[1] - b'0',
                b'a'..=b'f' => pair[1] - b'a' + 10,
                b'A'..=b'F' => pair[1] - b'A' + 10,
                _ => return Err(PlaybackError::InvalidKeyMaterial),
            };
            key[index] = (high << 4) | low;
        }
        Ok(Zeroizing::new(key))
    }
}

impl Display for PlaybackDerivedKey {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("PlaybackDerivedKey([REDACTED])")
    }
}

impl Debug for PlaybackDerivedKey {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("PlaybackDerivedKey([REDACTED])")
    }
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct PlaybackStreamCandidate {
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub definition: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub quality: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub codec: String,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i32",
        deserialize_with = "deserialize_null_default"
    )]
    pub width: i32,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i32",
        deserialize_with = "deserialize_null_default"
    )]
    pub height: i32,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "deserialize_null_default"
    )]
    pub bitrate: i64,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "deserialize_null_default"
    )]
    pub size: i64,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub url: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub backup_url: String,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "deserialize_null_default"
    )]
    pub hls: bool,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "deserialize_null_default"
    )]
    pub dash: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub protected: bool,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub encryption: String,
    #[serde(skip)]
    key_material: PlaybackKeyMaterial,
}

impl PlaybackStreamCandidate {
    pub fn with_key_material(mut self, material: PlaybackKeyMaterial) -> Self {
        self.key_material = material;
        self
    }

    pub fn key_material(&self) -> Option<&PlaybackKeyMaterial> {
        if self.protected && !self.key_material.is_zero() {
            Some(&self.key_material)
        } else {
            None
        }
    }
}

impl Debug for PlaybackStreamCandidate {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlaybackStreamCandidate")
            .field("definition", &self.definition)
            .field("quality", &self.quality)
            .field("codec", &self.codec)
            .field("protected", &self.protected)
            .field("url", &"[REDACTED]")
            .field("key_material", &self.key_material)
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct PlaybackCandidate {
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub episode_id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub video_id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub media_type: String,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i32",
        deserialize_with = "deserialize_null_default"
    )]
    pub duration_seconds: i32,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "deserialize_null_default"
    )]
    pub expires_at: i64,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub audio_url: String,
    #[serde(skip)]
    pub fallback_api: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub streams: Vec<PlaybackStreamCandidate>,
}

impl Debug for PlaybackCandidate {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlaybackCandidate")
            .field("episode_id", &self.episode_id)
            .field("streams", &self.streams.len())
            .field("fallback_api", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct PlaybackStream {
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub definition: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub quality: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub codec: String,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i32",
        deserialize_with = "deserialize_null_default"
    )]
    pub width: i32,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i32",
        deserialize_with = "deserialize_null_default"
    )]
    pub height: i32,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "deserialize_null_default"
    )]
    pub bitrate: i64,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "deserialize_null_default"
    )]
    pub size: i64,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub url: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub backup_url: String,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "deserialize_null_default"
    )]
    pub hls: bool,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "deserialize_null_default"
    )]
    pub dash: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub protected: bool,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "deserialize_null_default"
    )]
    pub encryption: String,
    #[serde(skip)]
    key_material: PlaybackKeyMaterial,
}

impl Debug for PlaybackStream {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlaybackStream")
            .field("definition", &self.definition)
            .field("quality", &self.quality)
            .field("codec", &self.codec)
            .field("protected", &self.protected)
            .field("url", &"[REDACTED]")
            .field("key_material", &self.key_material)
            .finish()
    }
}

impl PlaybackStream {
    /// Length of the wrapped spade_a field, for non-secret diagnostics only.
    pub fn key_material_encoded_len(&self) -> usize {
        self.key_material.encoded.len()
    }

    /// Derives the key and returns a non-secret diagnostic code for the first
    /// failed stage. Never returns key text or wrapped material in the error.
    pub fn derive_content_key_diagnostic(&self) -> Result<PlaybackDerivedKey, &'static str> {
        if !self.protected {
            return Err("stream_not_protected");
        }
        if self.key_material.is_zero() {
            return Err("empty_spade_a");
        }
        derive_spade_diagnostic(self.key_material.encoded.as_str())
    }

    /// Compatibility API: callers that do not need diagnostics get a stable error enum.
    pub fn derive_content_key(&self) -> Result<PlaybackDerivedKey, PlaybackError> {
        self.derive_content_key_diagnostic()
            .map_err(|_| PlaybackError::InvalidKeyMaterial)
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Playback {
    pub episode_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub video_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub media_type: String,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub duration_seconds: i32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub audio_url: String,
    pub streams: Vec<PlaybackStream>,
}

impl Debug for Playback {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Playback")
            .field("episode_id", &self.episode_id)
            .field("streams", &self.streams.len())
            .field("protected", &self.contains_protected_streams())
            .finish()
    }
}

impl Playback {
    pub fn contains_protected_streams(&self) -> bool {
        self.streams.iter().any(|stream| stream.protected)
    }

    pub fn all_streams_protected(&self) -> bool {
        !self.streams.is_empty() && self.streams.iter().all(|stream| stream.protected)
    }

    pub fn select(&self, options: &PlaybackOptions) -> Result<PlaybackSelection, PlaybackError> {
        if self.streams.is_empty() {
            return Err(PlaybackError::NoCompatibleStream);
        }
        let mut usable: Vec<(usize, i32, i64, i32)> = self
            .streams
            .iter()
            .enumerate()
            .filter_map(|(index, stream)| {
                if !codec_supported(&stream.codec, &options.capabilities.supported_codecs) {
                    return None;
                }
                if !options.quality.is_empty()
                    && !stream.definition.eq_ignore_ascii_case(&options.quality)
                    && !stream.quality.eq_ignore_ascii_case(&options.quality)
                    && canonical_codec(&stream.codec) != canonical_codec(&options.quality)
                {
                    return None;
                }
                Some((
                    index,
                    height_rank(stream),
                    stream.bitrate,
                    codec_preference(&stream.codec, &options.capabilities.preferred_codecs),
                ))
            })
            .collect();
        usable.sort_by(|left, right| {
            right
                .1
                .cmp(&left.1)
                .then_with(|| right.2.cmp(&left.2))
                .then_with(|| right.3.cmp(&left.3))
        });
        let index = usable
            .first()
            .map(|item| item.0)
            .ok_or(PlaybackError::NoCompatibleStream)?;
        let stream = self
            .streams
            .get(index)
            .cloned()
            .ok_or(PlaybackError::NoCompatibleStream)?;
        Ok(PlaybackSelection { stream })
    }
}

impl Debug for PlaybackSelection {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlaybackSelection")
            .field("stream", &self.stream)
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub struct PlaybackSelection {
    pub stream: PlaybackStream,
}

impl PlaybackSelection {
    pub fn key_material(&self) -> Option<PlaybackKeyMaterial> {
        if self.stream.protected && !self.stream.key_material.is_zero() {
            Some(self.stream.key_material.clone())
        } else {
            None
        }
    }

    pub fn derive_content_key(&self) -> Result<PlaybackDerivedKey, PlaybackError> {
        let material = self
            .key_material()
            .ok_or(PlaybackError::InvalidKeyMaterial)?;
        derive_spade(material.encoded.as_str())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlaybackOptions {
    pub quality: String,
    pub capabilities: PlaybackCapabilities,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlaybackCapabilities {
    pub supported_codecs: Vec<String>,
    pub preferred_codecs: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlaybackAttempt {
    pub route: Option<PlaybackRoute>,
    pub attempt: u8,
    pub stage: String,
    pub failure: Option<PlaybackFailureKind>,
    pub http_status: u16,
    pub fallback: bool,
    pub variant: u8,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlaybackDiagnostics {
    pub attempts: Vec<PlaybackAttempt>,
    pub requests: u32,
    pub request_budget: u32,
    pub fallback_used: bool,
    pub selected_route: Option<PlaybackRoute>,
    pub selected_definition: String,
    pub selected_codec: String,
    pub capabilities_known: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackResolution {
    pub playback: Option<Playback>,
    pub selection: Option<PlaybackSelection>,
    pub diagnostics: PlaybackDiagnostics,
}

#[derive(Debug)]
pub struct RequestBudget {
    limit: u32,
    used: AtomicU32,
}

impl RequestBudget {
    pub fn new(limit: u32) -> Result<Self, PlaybackError> {
        if limit == 0 {
            return Err(PlaybackError::InvalidArgument);
        }
        Ok(Self {
            limit,
            used: AtomicU32::new(0),
        })
    }

    pub fn consume(&self) -> Result<u32, PlaybackError> {
        let mut observed = self.used.load(Ordering::Relaxed);
        loop {
            if observed >= self.limit {
                return Err(PlaybackError::RequestBudgetExceeded);
            }
            match self.used.compare_exchange_weak(
                observed,
                observed + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(observed + 1),
                Err(actual) => observed = actual,
            }
        }
    }

    pub fn used(&self) -> u32 {
        self.used.load(Ordering::Acquire)
    }

    pub fn remaining(&self) -> u32 {
        self.limit.saturating_sub(self.used())
    }

    pub fn limit(&self) -> u32 {
        self.limit
    }
}

pub fn route_order() -> &'static [PlaybackRoute; 6] {
    &PlaybackRoute::ORDER
}

pub fn fallback_codec_variants() -> &'static [&'static str; 5] {
    &FALLBACK_VARIANTS
}

pub fn build_playback(
    candidate: PlaybackCandidate,
    requested_episode_id: &str,
    now_unix_seconds: i64,
) -> Result<Playback, PlaybackError> {
    if requested_episode_id.trim().is_empty()
        || requested_episode_id.len() > 128
        || has_control_chars(requested_episode_id)
    {
        return Err(PlaybackError::InvalidArgument);
    }
    if !candidate.episode_id.is_empty() && candidate.episode_id != requested_episode_id {
        return Err(PlaybackError::InvalidResponse);
    }
    if candidate.duration_seconds < 0
        || candidate.expires_at < 0
        || (candidate.expires_at > 0 && candidate.expires_at <= now_unix_seconds)
        || candidate.video_id.len() > 128
        || has_control_chars(&candidate.video_id)
        || candidate.media_type.len() > 32
        || has_control_chars(&candidate.media_type)
        || (!candidate.audio_url.is_empty() && !valid_media_url(&candidate.audio_url))
        || candidate.streams.is_empty()
        || candidate.streams.len() > MAX_STREAMS
    {
        return Err(PlaybackError::InvalidResponse);
    }

    let mut streams = Vec::with_capacity(candidate.streams.len());
    for input in candidate.streams {
        if input.definition.len() > 32
            || input.quality.len() > 32
            || input.codec.len() > 64
            || input.encryption.len() > 64
            || has_control_chars(&input.definition)
            || has_control_chars(&input.quality)
            || has_control_chars(&input.codec)
            || has_control_chars(&input.encryption)
            || input.width < 0
            || input.height < 0
            || input.bitrate < 0
            || input.size < 0
            || (input.definition.is_empty()
                && input.quality.is_empty()
                && input.height == 0
                && input.width == 0)
            || !valid_media_url(&input.url)
            || (!input.backup_url.is_empty() && !valid_media_url(&input.backup_url))
        {
            return Err(PlaybackError::InvalidResponse);
        }
        if input.protected {
            if input.encryption.is_empty() || input.key_material.is_zero() {
                return Err(PlaybackError::InvalidResponse);
            }
        } else if !input.key_material.is_zero() || !input.encryption.is_empty() {
            return Err(PlaybackError::InvalidResponse);
        }
        streams.push(PlaybackStream {
            definition: input.definition,
            quality: input.quality,
            codec: input.codec,
            width: input.width,
            height: input.height,
            bitrate: input.bitrate,
            size: input.size,
            url: input.url,
            backup_url: input.backup_url,
            hls: input.hls,
            dash: input.dash,
            protected: input.protected,
            encryption: input.encryption,
            key_material: input.key_material,
        });
    }

    Ok(Playback {
        episode_id: requested_episode_id.to_owned(),
        video_id: candidate.video_id,
        media_type: candidate.media_type,
        duration_seconds: candidate.duration_seconds,
        expires_at: candidate.expires_at,
        audio_url: candidate.audio_url,
        streams,
    })
}

/// Parses a V103 playback response without discarding a separately usable
/// fallback_api when the primary model fails.
pub fn parse_v103_playback_response_outcome(body: &[u8], episode_id: &str) -> PlaybackParseOutcome {
    match parse_v103_playback_response(body, episode_id) {
        Ok(candidate) => PlaybackParseOutcome::success(candidate),
        Err(error) => {
            let candidate = extract_v103_fallback_candidate(body, episode_id);
            PlaybackParseOutcome::failure(error, candidate)
        }
    }
}

fn extract_v103_fallback_candidate(body: &[u8], episode_id: &str) -> Option<PlaybackCandidate> {
    if body.is_empty() || body.len() > 4 * 1024 * 1024 {
        return None;
    }
    let envelope: Value = serde_json::from_slice(body).ok()?;
    let envelope_object = envelope.as_object()?;
    if let Some(code) = envelope_object.get("code") {
        let code_text = if let Some(text) = code.as_str() {
            text.to_owned()
        } else {
            code.as_i64()?.to_string()
        };
        if !code_text.is_empty() && code_text != "0" {
            return None;
        }
    }
    let data = envelope_object.get("data")?.as_object()?;
    let entry = select_episode_entry(data, episode_id).ok()?;
    let mut fallback_api = entry
        .get("fallback_api")
        .map(|value| fallback_api_value(value, 0))
        .unwrap_or_default();
    if fallback_api.is_empty() {
        if let Some(model_value) = entry.get("video_model") {
            if let Ok(parsed_model) = parse_object_payload(model_value) {
                if let Some(model) = parsed_model.as_object() {
                    fallback_api = model
                        .get("fallback_api")
                        .map(|value| fallback_api_value(value, 0))
                        .unwrap_or_default();
                }
            }
        }
    }
    if fallback_api.is_empty() {
        return None;
    }
    Some(PlaybackCandidate {
        fallback_api,
        ..PlaybackCandidate::default()
    })
}

fn fallback_api_value(value: &Value, depth: u8) -> String {
    if depth > 4 {
        return String::new();
    }
    if let Some(raw) = value.as_str() {
        let trimmed = raw.trim();
        if trimmed.starts_with("https://") && trimmed.len() <= 4096 {
            return trimmed.to_owned();
        }
        if trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"') {
            if let Ok(nested) = serde_json::from_str::<Value>(trimmed) {
                return fallback_api_value(&nested, depth + 1);
            }
        }
        return String::new();
    }
    if let Some(object) = value.as_object() {
        return object
            .get("fallback_api")
            .map(|nested| fallback_api_value(nested, depth + 1))
            .unwrap_or_default();
    }
    if let Some(items) = value.as_array() {
        for item in items {
            let candidate = fallback_api_value(item, depth + 1);
            if !candidate.is_empty() {
                return candidate;
            }
        }
    }
    String::new()
}

pub fn parse_v103_playback_response(
    body: &[u8],
    episode_id: &str,
) -> Result<PlaybackCandidate, PlaybackError> {
    if body.is_empty() || body.len() > 4 * 1024 * 1024 {
        return Err(PlaybackError::InvalidResponse);
    }
    if episode_id.trim().is_empty() || episode_id.len() > 128 || has_control_chars(episode_id) {
        return Err(PlaybackError::InvalidArgument);
    }
    let envelope: Value =
        serde_json::from_slice(body).map_err(|_| PlaybackError::InvalidResponse)?;
    let envelope_object = envelope.as_object().ok_or(PlaybackError::InvalidResponse)?;
    if let Some(code) = envelope_object.get("code") {
        let code_text = if let Some(text) = code.as_str() {
            text.to_owned()
        } else if let Some(number) = code.as_i64() {
            number.to_string()
        } else {
            return Err(PlaybackError::InvalidResponse);
        };
        if !code_text.is_empty() && code_text != "0" {
            return Err(if code_text == "110001" {
                PlaybackError::DeviceRejected
            } else {
                PlaybackError::InvalidResponse
            });
        }
    }
    let data = envelope_object
        .get("data")
        .ok_or(PlaybackError::InvalidResponse)?;
    let data_object = data.as_object().ok_or(PlaybackError::InvalidResponse)?;
    let entry = select_episode_entry(data_object, episode_id)?;
    let fallback_api = entry
        .get("fallback_api")
        .map(|value| fallback_api_value(value, 0))
        .unwrap_or_default();
    let parsed_model = if let Some(model_value) = entry.get("video_model") {
        parse_object_payload(model_value)?
    } else if entry.contains_key("video_list") || entry.contains_key("dynamic_video") {
        Value::Object(entry.clone())
    } else {
        return Err(PlaybackError::InvalidResponse);
    };
    let model = parsed_model
        .as_object()
        .ok_or(PlaybackError::InvalidResponse)?;
    let fallback_api = if !fallback_api.is_empty() {
        fallback_api
    } else {
        model
            .get("fallback_api")
            .map(|value| fallback_api_value(value, 0))
            .unwrap_or_default()
    };
    let video_id = flex_string_field(model, "video_id");
    let media_type = flex_string_field(model, "media_type");
    let duration_seconds = match model.get("video_duration") {
        None | Some(Value::Null) => 0,
        Some(value) => {
            let number = if let Some(number) = value.as_f64() {
                number
            } else if let Some(text) = value.as_str() {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    0.0
                } else {
                    trimmed
                        .parse::<f64>()
                        .map_err(|_| PlaybackError::InvalidResponse)?
                }
            } else {
                return Err(PlaybackError::InvalidResponse);
            };
            if !number.is_finite() || number < 0.0 || number > f64::from(i32::MAX) {
                return Err(PlaybackError::InvalidResponse);
            }
            number.round() as i32
        }
    };
    let expires_at = parse_expiry(model.get("url_expire").or_else(|| model.get("expire_time")))?;

    let mut items = parse_representation_list(model.get("video_list"), "")?;
    let mut audio_url = String::new();
    if items.is_empty() {
        if let Some(dynamic_value) = model.get("dynamic_video") {
            let parsed_dynamic = parse_object_payload(dynamic_value)?;
            let dynamic = parsed_dynamic
                .as_object()
                .ok_or(PlaybackError::InvalidResponse)?;
            items = parse_representation_list(dynamic.get("dynamic_video_list"), "dash")?;
            let audio_items = parse_representation_list(dynamic.get("dynamic_audio_list"), "")?;
            if let Some(audio) = audio_items.first() {
                audio_url = first_valid_url(
                    audio,
                    &[
                        "main_url",
                        "backup_url",
                        "backup_url_1",
                        "backup_url_2",
                        "backup_url_3",
                        "BackupPlayUrl",
                        "backup_url_list",
                        "m3u8",
                    ],
                );
            }
        }
    }
    if items.is_empty() || items.len() > MAX_STREAMS {
        return Err(PlaybackError::InvalidResponse);
    }

    let mut streams = Vec::with_capacity(items.len());
    let mut first_parse_error = None;
    for item in items {
        match parse_stream(item) {
            Ok(stream) => {
                if !stream.url.is_empty() {
                    streams.push(stream);
                }
            }
            Err(error) => {
                if first_parse_error.is_none() {
                    first_parse_error = Some(error);
                }
            }
        }
    }
    if streams.is_empty() {
        return Err(first_parse_error.unwrap_or(PlaybackError::InvalidResponse));
    }
    let has_non_special_codec = streams
        .iter()
        .any(|stream| !matches!(canonical_codec(&stream.codec).as_str(), "bytevc2" | "vvc"));
    if !has_non_special_codec {
        return Err(PlaybackError::NoCompatibleStream);
    }
    streams.retain(|stream| !matches!(canonical_codec(&stream.codec).as_str(), "bytevc2" | "vvc"));

    Ok(PlaybackCandidate {
        episode_id: episode_id.to_owned(),
        video_id,
        media_type,
        duration_seconds,
        expires_at,
        audio_url,
        fallback_api,
        streams,
    })
}

fn select_episode_entry(
    data: &serde_json::Map<String, Value>,
    episode_id: &str,
) -> Result<serde_json::Map<String, Value>, PlaybackError> {
    if data.contains_key("video_model") {
        return Ok(data.clone());
    }
    if data.contains_key("video_list") || data.contains_key("dynamic_video") {
        return Ok(data.clone());
    }
    for key in ["1", "1004", "video_model_data"] {
        let Some(group_value) = data.get(key) else {
            continue;
        };
        let Ok(parsed_group) = parse_object_payload(group_value) else {
            continue;
        };
        let Some(group) = parsed_group.as_object() else {
            continue;
        };
        if let Some(row) = group.get(episode_id) {
            if let Ok(parsed_row) = parse_object_payload(row) {
                if let Some(row_object) = parsed_row.as_object() {
                    return Ok(row_object.clone());
                }
            }
        }
        if group.contains_key("video_model") {
            return Ok(group.clone());
        }
    }
    if let Some(row) = data.get(episode_id) {
        let parsed = parse_object_payload(row)?;
        return parsed
            .as_object()
            .cloned()
            .ok_or(PlaybackError::InvalidResponse);
    }
    Err(PlaybackError::InvalidResponse)
}

fn parse_object_payload(value: &Value) -> Result<Value, PlaybackError> {
    let mut parsed = value.clone();
    for _ in 0..4 {
        let Some(encoded) = parsed.as_str() else {
            break;
        };
        parsed = serde_json::from_str(encoded).map_err(|_| PlaybackError::InvalidResponse)?;
    }
    if parsed.is_object() {
        Ok(parsed)
    } else {
        Err(PlaybackError::InvalidResponse)
    }
}

fn parse_representation_list(
    value: Option<&Value>,
    forced_vtype: &str,
) -> Result<Vec<Value>, PlaybackError> {
    parse_representation_list_depth(value, forced_vtype, 0)
}

fn parse_representation_list_depth(
    value: Option<&Value>,
    forced_vtype: &str,
    depth: u8,
) -> Result<Vec<Value>, PlaybackError> {
    if depth > 4 {
        return Err(PlaybackError::InvalidResponse);
    }
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    if let Some(encoded) = value.as_str() {
        if encoded.trim().is_empty() {
            return Ok(Vec::new());
        }
        let parsed: Value =
            serde_json::from_str(encoded).map_err(|_| PlaybackError::InvalidResponse)?;
        return parse_representation_list_depth(Some(&parsed), forced_vtype, depth + 1);
    }
    if let Some(items) = value.as_array() {
        if items.len() > MAX_STREAMS {
            return Err(PlaybackError::InvalidResponse);
        }
        let mut result = Vec::with_capacity(items.len());
        for item in items {
            let parsed = parse_object_payload(item)?;
            let normalized = parsed
                .as_object()
                .cloned()
                .ok_or(PlaybackError::InvalidResponse)?;
            result.push(apply_forced_vtype(Value::Object(normalized), forced_vtype)?);
        }
        return Ok(result);
    }
    if let Some(map) = value.as_object() {
        if map.len() > MAX_STREAMS {
            return Err(PlaybackError::InvalidResponse);
        }
        let mut result = Vec::with_capacity(map.len());
        for (key, item) in map {
            let parsed = parse_object_payload(item)?;
            let mut normalized = parsed
                .as_object()
                .cloned()
                .ok_or(PlaybackError::InvalidResponse)?;
            let mut meta_definition_empty = true;
            if let Some(meta_value) = normalized.get("video_meta") {
                if let Ok(parsed_meta) = parse_object_payload(meta_value) {
                    if let Some(meta_object) = parsed_meta.as_object() {
                        meta_definition_empty =
                            flex_string_field(meta_object, "definition").is_empty();
                    }
                }
            }
            if flex_string_field(&normalized, "definition").is_empty() && meta_definition_empty {
                normalized.insert("definition".to_owned(), Value::String(key.clone()));
            }
            result.push(apply_forced_vtype(Value::Object(normalized), forced_vtype)?);
        }
        return Ok(result);
    }
    Err(PlaybackError::InvalidResponse)
}

fn apply_forced_vtype(mut item: Value, forced_vtype: &str) -> Result<Value, PlaybackError> {
    if forced_vtype.is_empty() {
        return Ok(item);
    }
    let object = item.as_object_mut().ok_or(PlaybackError::InvalidResponse)?;
    let direct_vtype = flex_string_field(object, "vtype");
    let nested_vtype = object
        .get("video_meta")
        .and_then(|value| parse_object_payload(value).ok())
        .and_then(|value| value.as_object().cloned())
        .map(|meta| flex_string_field(&meta, "vtype"))
        .unwrap_or_default();
    if direct_vtype.is_empty() && nested_vtype.is_empty() {
        object.insert("vtype".to_owned(), Value::String(forced_vtype.to_owned()));
    }
    Ok(item)
}

fn flex_string_field(object: &serde_json::Map<String, Value>, name: &str) -> String {
    match object.get(name) {
        Some(Value::String(value)) => value.trim().to_owned(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        _ => String::new(),
    }
}

fn flex_i64_value(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64().or_else(|| {
            number.as_f64().and_then(|number| {
                if number.is_finite() && number >= i64::MIN as f64 && number < i64::MAX as f64 {
                    Some(number as i64)
                } else {
                    None
                }
            })
        }),
        Value::String(text) => {
            let trimmed = text.trim();
            trimmed.parse::<i64>().ok().or_else(|| {
                trimmed.parse::<f64>().ok().and_then(|number| {
                    if number.is_finite() && number >= i64::MIN as f64 && number < i64::MAX as f64 {
                        Some(number as i64)
                    } else {
                        None
                    }
                })
            })
        }
        _ => None,
    }
}

fn flex_i64_field(object: &serde_json::Map<String, Value>, name: &str) -> Option<i64> {
    if name.is_empty() {
        None
    } else {
        flex_i64_value(object.get(name))
    }
}

fn parse_stream(item: Value) -> Result<PlaybackStreamCandidate, PlaybackError> {
    let object = item.as_object().ok_or(PlaybackError::InvalidResponse)?;
    let meta_value = object
        .get("video_meta")
        .and_then(|value| parse_object_payload(value).ok());
    let meta = meta_value.as_ref().and_then(Value::as_object);
    let pick_string = |name: &str, meta_name: &str, alternate: &str| -> String {
        meta.map(|entry| flex_string_field(entry, meta_name))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| {
                let direct = flex_string_field(object, name);
                if !direct.is_empty() {
                    direct
                } else {
                    flex_string_field(object, alternate)
                }
            })
    };
    let pick_i64 = |name: &str, meta_name: &str, alternate: &str| -> i64 {
        meta.and_then(|entry| {
            flex_i64_field(entry, meta_name).or_else(|| flex_i64_field(entry, alternate))
        })
        .or_else(|| flex_i64_field(object, name))
        .or_else(|| flex_i64_field(object, alternate))
        .unwrap_or(0)
    };
    let vtype = {
        let from_meta = meta
            .map(|entry| flex_string_field(entry, "vtype"))
            .unwrap_or_default();
        if !from_meta.is_empty() {
            from_meta
        } else {
            flex_string_field(object, "vtype")
        }
    };
    let url_candidates = playback_url_candidates(
        &item,
        &[
            "main_url",
            "backup_url",
            "backup_url_1",
            "backup_url_2",
            "backup_url_3",
            "BackupPlayUrl",
            "backup_url_list",
            "m3u8",
        ],
    );
    let mut decoded_urls = Vec::with_capacity(url_candidates.len());
    for candidate in url_candidates {
        if let Some(decoded) = decode_media_url(&candidate) {
            if !decoded_urls.contains(&decoded) {
                decoded_urls.push(decoded);
            }
        }
    }
    let url = decoded_urls.first().cloned().unwrap_or_default();
    let backup_url = decoded_urls.get(1).cloned().unwrap_or_default();

    let encrypt_info = object.get("encrypt_info");
    let parsed_encrypt_info = encrypt_info.and_then(|value| parse_object_payload(value).ok());
    let info_object = parsed_encrypt_info.as_ref().and_then(Value::as_object);
    let mut encryption = info_object
        .map(|info| string_field(info, "encryption_method"))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| string_field(object, "encryption_method"))
        .to_owned();
    let wrapped = info_object
        .map(|info| string_field(info, "spade_a"))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| string_field(object, "spade_a"))
        .to_owned();
    if encryption.is_empty() && !wrapped.is_empty() {
        encryption = "spade".to_owned();
    }
    let encrypt_info_marker = match encrypt_info {
        None | Some(Value::Null) => false,
        _ if info_object.is_some() => false,
        Some(Value::String(value)) => !value.trim().is_empty(),
        Some(Value::Array(values)) => !values.is_empty(),
        Some(Value::Object(_)) => false,
        Some(_) => true,
    };
    let nested_kid = info_object
        .map(|info| !string_field(info, "kid").is_empty())
        .unwrap_or(false);
    let protected = info_object
        .map(|info| truthy(info.get("encrypt")))
        .unwrap_or(false)
        || !wrapped.is_empty()
        || !encryption.is_empty()
        || nested_kid
        || encrypt_info_marker
        || truthy(object.get("encrypt"))
        || !string_field(object, "kid").is_empty();
    let key_material = if protected {
        if encryption.is_empty() || wrapped.is_empty() {
            return Err(PlaybackError::InvalidResponse);
        }
        PlaybackKeyMaterial::new(&wrapped)?
    } else {
        PlaybackKeyMaterial::default()
    };
    let direct_vtype = flex_string_field(object, "vtype");
    let dash = vtype.eq_ignore_ascii_case("dash") || direct_vtype.eq_ignore_ascii_case("dash");
    let hls = truthy(object.get("hls")) || !playback_url_candidates(&item, &["m3u8"]).is_empty();
    let codec = pick_string("codec_type", "codec_type", "");
    let definition = pick_string("definition", "definition", "");
    let quality = pick_string("quality", "quality", "quality_desc");
    let candidate = PlaybackStreamCandidate {
        definition,
        quality,
        codec,
        width: i32::try_from(pick_i64("vwidth", "vwidth", "width"))
            .map_err(|_| PlaybackError::InvalidResponse)?,
        height: i32::try_from(pick_i64("vheight", "vheight", "height"))
            .map_err(|_| PlaybackError::InvalidResponse)?,
        bitrate: pick_i64("bitrate", "bitrate", ""),
        size: pick_i64("size", "size", ""),
        url,
        backup_url,
        hls,
        dash,
        protected,
        encryption,
        key_material,
    };
    Ok(candidate)
}

fn first_valid_url(object: &Value, keys: &[&str]) -> String {
    playback_url_candidates(object, keys)
        .into_iter()
        .filter_map(|candidate| decode_media_url(&candidate))
        .next()
        .unwrap_or_default()
}

fn playback_url_candidates(object: &Value, keys: &[&str]) -> Vec<String> {
    let Some(fields) = object.as_object() else {
        return Vec::new();
    };
    let mut output = Vec::new();
    for key in keys {
        let mut values = Vec::new();
        collect_url_candidates(fields.get(*key), 0, &mut values);
        for value in values {
            if !output.contains(&value) {
                output.push(value);
                if output.len() >= 32 {
                    return output;
                }
            }
        }
    }
    output
}

fn collect_url_candidates(value: Option<&Value>, depth: u8, output: &mut Vec<String>) {
    if output.len() >= 32 || depth > 4 {
        return;
    }
    let Some(value) = value else {
        return;
    };
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return;
            }
            if trimmed.starts_with('[') || trimmed.starts_with('{') || trimmed.starts_with('"') {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    collect_url_candidates(Some(&parsed), depth + 1, output);
                    return;
                }
            }
            output.push(trimmed.to_owned());
        }
        Value::Array(items) => {
            for item in items.iter().take(32) {
                collect_url_candidates(Some(item), depth + 1, output);
                if output.len() >= 32 {
                    break;
                }
            }
        }
        Value::Object(fields) => {
            for name in ["url", "main_url", "url_list"] {
                let before = output.len();
                collect_url_candidates(fields.get(name), depth + 1, output);
                if output.len() > before {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn decode_media_url(candidate: &str) -> Option<String> {
    let candidate = candidate.trim();
    if valid_media_url(candidate) {
        return Some(candidate.to_owned());
    }
    // Bound both the encoded input and decoded output before accepting the URL.
    if candidate.is_empty() || candidate.len() > 16_384 || candidate.len() % 4 == 1 {
        return None;
    }
    let mut encoded = candidate.replace('-', "+").replace('_', "/");
    if encoded.len() > 10_924 {
        return None;
    }
    while encoded.len() % 4 != 0 {
        encoded.push('=');
    }
    let decoded = decode_standard_base64(&encoded).ok()?;
    if decoded.is_empty() || decoded.len() > 8192 {
        return None;
    }
    let decoded = std::str::from_utf8(&decoded).ok()?.trim();
    valid_media_url(decoded).then(|| decoded.to_owned())
}

fn valid_media_url(raw: &str) -> bool {
    if raw.is_empty()
        || raw.len() > 8192
        || raw.contains('#')
        || raw
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }
    let Some((scheme, remainder)) = raw.split_once("://") else {
        return false;
    };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let host = remainder.split(['/', '?']).next().unwrap_or_default();
    !host.is_empty() && !host.contains('@')
}

fn parse_expiry(value: Option<&Value>) -> Result<i64, PlaybackError> {
    let Some(value) = value else {
        return Ok(0);
    };
    if value.is_null() {
        return Ok(0);
    }
    if let Some(number) = value.as_i64() {
        if number < 0 {
            return Err(PlaybackError::InvalidResponse);
        }
        return Ok(number);
    }
    if let Some(text) = value.as_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(0);
        }
        let parsed = trimmed
            .parse::<i64>()
            .map_err(|_| PlaybackError::InvalidResponse)?;
        if parsed < 0 {
            return Err(PlaybackError::InvalidResponse);
        }
        return Ok(parsed);
    }
    Err(PlaybackError::InvalidResponse)
}

fn string_field<'a>(object: &'a serde_json::Map<String, Value>, name: &str) -> &'a str {
    object.get(name).and_then(Value::as_str).unwrap_or_default()
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_i64().map(|n| n != 0).unwrap_or(true),
        Some(Value::String(text)) => !matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "null"
        ),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(items)) => !items.is_empty(),
        Some(Value::Bool(true)) => true,
    }
}

fn canonical_codec(codec: &str) -> String {
    let value: String = codec
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|character| !matches!(character, '.' | '-' | '_' | ' '))
        .collect();
    if value.contains("h264") || value.starts_with("avc") {
        "h264".to_owned()
    } else if value.contains("h265")
        || value.contains("hevc")
        || value.contains("hvc1")
        || value.contains("bytevc1")
    {
        "hevc".to_owned()
    } else if value.contains("bytevc2") || value.contains("bvc2") {
        "bytevc2".to_owned()
    } else if value.contains("vvc") || value.contains("h266") {
        "vvc".to_owned()
    } else if value.contains("av01") || value == "av1" {
        "av1".to_owned()
    } else if value.contains("vp09") || value == "vp9" {
        "vp9".to_owned()
    } else {
        value
    }
}

fn codec_supported(codec: &str, supported: &[String]) -> bool {
    supported.is_empty()
        || (!canonical_codec(codec).is_empty()
            && supported
                .iter()
                .any(|item| canonical_codec(item) == canonical_codec(codec)))
}

fn codec_preference(codec: &str, preferred: &[String]) -> i32 {
    let canonical = canonical_codec(codec);
    preferred
        .iter()
        .position(|item| canonical_codec(item) == canonical)
        .map(|index| (preferred.len() - index) as i32)
        .unwrap_or(0)
}

fn height_rank(stream: &PlaybackStream) -> i32 {
    if stream.height > 0 {
        return stream.height;
    }
    let digits: String = stream
        .definition
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    digits.parse::<i32>().unwrap_or(0)
}

fn has_control_chars(value: &str) -> bool {
    value.chars().any(|character| character.is_control())
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

fn decode_standard_base64(input: &str) -> Result<Vec<u8>, PlaybackError> {
    // Match Go's encoding/base64.StdEncoding decoder used by openhongguo:
    // CR/LF are ignored and unused trailing pad bits are tolerated. The
    // upstream Spade parser also accepts standard Base64 without "=" padding.
    let mut normalized = Zeroizing::new(
        input
            .as_bytes()
            .iter()
            .copied()
            .filter(|byte| *byte != b'\r' && *byte != b'\n')
            .collect::<Vec<_>>(),
    );
    if normalized.is_empty() {
        return Err(PlaybackError::InvalidKeyMaterial);
    }
    if normalized.contains(&b'=') {
        // Never repair malformed padded input.
        if normalized.len() % 4 != 0 {
            return Err(PlaybackError::InvalidKeyMaterial);
        }
    } else {
        match normalized.len() % 4 {
            0 => {}
            2 => normalized.extend_from_slice(b"=="),
            3 => normalized.push(b'='),
            _ => return Err(PlaybackError::InvalidKeyMaterial),
        }
    }
    let bytes = normalized.as_slice();
    let mut output = Vec::with_capacity((bytes.len() / 4) * 3);
    let chunks = bytes.chunks_exact(4);
    let chunk_count = bytes.len() / 4;
    for (index, chunk) in chunks.enumerate() {
        let final_chunk = index + 1 == chunk_count;
        let a = base64_digit(chunk[0]).ok_or(PlaybackError::InvalidKeyMaterial)?;
        let b = base64_digit(chunk[1]).ok_or(PlaybackError::InvalidKeyMaterial)?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if c_pad && !d_pad || d_pad && !final_chunk {
            return Err(PlaybackError::InvalidKeyMaterial);
        }
        let c = if c_pad {
            0
        } else {
            base64_digit(chunk[2]).ok_or(PlaybackError::InvalidKeyMaterial)?
        };
        let d = if d_pad {
            0
        } else {
            base64_digit(chunk[3]).ok_or(PlaybackError::InvalidKeyMaterial)?
        };
        output.push((a << 2) | (b >> 4));
        if !c_pad {
            output.push((b << 4) | (c >> 2));
        }
        if !d_pad {
            output.push((c << 6) | d);
        }
    }
    Ok(output)
}

fn base64_digit(value: u8) -> Option<u8> {
    match value {
        b'A'..=b'Z' => Some(value - b'A'),
        b'a'..=b'z' => Some(value - b'a' + 26),
        b'0'..=b'9' => Some(value - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn derive_spade(encoded: &str) -> Result<PlaybackDerivedKey, PlaybackError> {
    derive_spade_diagnostic(encoded).map_err(|_| PlaybackError::InvalidKeyMaterial)
}

/// Behavior-compatible Spade derivation with bounded, non-secret failure labels.
/// The labels intentionally describe only the failing transformation stage.
fn derive_spade_diagnostic(encoded: &str) -> Result<PlaybackDerivedKey, &'static str> {
    let raw = Zeroizing::new(
        decode_standard_base64(encoded.trim()).map_err(|_| "spade_base64_decode_error")?,
    );
    if raw.len() < 4 {
        return Err("spade_decoded_too_short");
    }
    let marker = usize::from(raw[0] ^ raw[1] ^ raw[2]);
    let prefix_len = marker.checked_sub(0x30).ok_or("spade_marker_underflow")?;
    if prefix_len == 0 || prefix_len > raw.len() {
        return Err("spade_prefix_length_invalid");
    }
    // Match the Go expression `len(raw) - marker + 0x2f`: adding
    // before subtracting is required because marker may exceed raw.len().
    let output_len = raw
        .len()
        .checked_add(0x2f)
        .and_then(|length| length.checked_sub(marker))
        .ok_or("spade_output_length_overflow")?;
    if output_len < 2 || 1 + output_len > raw.len() {
        return Err("spade_output_length_invalid");
    }
    let tail = raw.len() - prefix_len;
    if tail < 2 || tail > raw.len() {
        return Err("spade_tail_window_invalid");
    }
    let marker_a = raw[tail - 2];
    let marker_b = raw[tail - 1];
    let mut tag = Zeroizing::new(Vec::with_capacity(prefix_len));
    for index in 0..prefix_len {
        let position = tail + index;
        let value = raw.get(position).ok_or("spade_tag_window_out_of_bounds")?;
        tag.push(marker_b ^ marker_a ^ value);
    }
    let mut buffer = Zeroizing::new(raw[1..1 + output_len].to_vec());
    let v2 = tag.starts_with(b"app_v2") || tag.starts_with(b"web_v2");
    scramble_key(&mut buffer[..], v2);

    let version_length = hex_nibble(*buffer.first().ok_or("spade_output_empty")?)
        .ok_or("spade_version_prefix_not_hex")? as usize;
    if version_length == 0 || version_length >= output_len {
        return Err("spade_version_length_invalid");
    }
    let key_length = output_len - version_length;
    let key_bytes = buffer.get(1..key_length).ok_or("spade_key_slice_invalid")?;
    if key_bytes.is_empty() {
        return Err("spade_key_hex_empty");
    }
    if key_bytes.len() % 2 != 0 {
        return Err("spade_key_hex_odd_length");
    }
    if key_bytes.iter().any(|byte| hex_nibble(*byte).is_none()) {
        return Err("spade_key_hex_non_hex");
    }
    let version_bytes = buffer
        .get(key_length..)
        .ok_or("spade_version_slice_invalid")?;
    let key = String::from_utf8(key_bytes.to_vec()).map_err(|_| "spade_key_hex_not_utf8")?;
    let version =
        String::from_utf8(version_bytes.to_vec()).map_err(|_| "spade_version_not_utf8")?;
    Ok(PlaybackDerivedKey {
        hex: key.to_ascii_lowercase(),
        version,
    })
}

fn scramble_key(buffer: &mut [u8], v2: bool) {
    if v2 {
        let mut index = 0;
        while index + 1 < buffer.len() {
            buffer.swap(index, index + 1);
            index += 2;
        }
    }
    let mut previous = 0x55_u8;
    let mut current = 0xfa_u8;
    for (index, value) in buffer.iter_mut().enumerate() {
        let original = *value;
        let term = 0_u8.wrapping_sub(0x15_u8.wrapping_add(index.count_ones() as u8));
        if index % 2 == 0 {
            *value = if v2 {
                (current ^ original)
                    .wrapping_sub(previous)
                    .wrapping_add(term)
            } else {
                term.wrapping_add(current ^ original)
            };
            current = original;
        } else {
            *value = if v2 {
                (previous ^ original)
                    .wrapping_sub(previous)
                    .wrapping_add(term)
            } else {
                term.wrapping_add(previous ^ original)
            };
            previous = original;
        }
    }
}

fn hex_nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PlaybackCapabilities, PlaybackError, PlaybackKeyMaterial, PlaybackOptions, PlaybackRoute,
        PlaybackStreamCandidate, RequestBudget, build_playback, fallback_codec_variants,
        parse_v103_playback_response, route_order,
    };
    use serde_json::Value;

    fn fixture_text() -> Result<String, Box<dyn std::error::Error>> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/m4/dynamic_dash_response.json");
        Ok(std::fs::read_to_string(path)?)
    }

    #[test]
    fn captured_video_model_v1_envelope_parses_embedded_model_json()
    -> Result<(), Box<dyn std::error::Error>> {
        // Mirrors the official video_model/v1 response shape: video_model is
        // a JSON string nested inside the outer JSON data object.
        let model = serde_json::json!({
            "status": 10,
            "message": "success",
            "version": 3,
            "video_id": "v0-captured-video-id",
            "enable_ssl": true,
            "video_duration": 101.934,
            "media_type": "video",
            "url_expire": "1900000000",
            "video_list": [
                {
                    "main_url": "https://media.example.invalid/360p.mp4",
                    "backup_url": "https://backup.example.invalid/360p.mp4",
                    "video_meta": {
                        "definition": "360p",
                        "quality": "normal",
                        "vtype": "mp4",
                        "vwidth": 640,
                        "vheight": 360,
                        "bitrate": 604032,
                        "codec_type": "h264",
                        "size": 7696432,
                        "fps": 60
                    },
                    "quality_type": 40
                },
                {
                    "main_url": "https://media.example.invalid/720p.mp4",
                    "backup_url": "https://backup.example.invalid/720p.mp4",
                    "video_meta": {
                        "definition": "720p",
                        "quality": "normal",
                        "vtype": "mp4",
                        "vwidth": 1280,
                        "vheight": 720,
                        "bitrate": 795537,
                        "codec_type": "bytevc1",
                        "size": 10143109,
                        "fps": 30
                    },
                    "quality_type": 10
                }
            ]
        });
        let response = serde_json::json!({
            "BaseResp": {"StatusCode": 0, "StatusMessage": "success"},
            "code": 0,
            "data": {
                "expire_time": 1900000000,
                "video_height": 360,
                "video_model": model.to_string(),
                "video_width": 640
            },
            "message": "请求成功"
        });

        let parsed =
            parse_v103_playback_response(&serde_json::to_vec(&response)?, "episode-captured-001")?;
        assert_eq!(parsed.video_id, "v0-captured-video-id");
        assert_eq!(parsed.duration_seconds, 102);
        assert_eq!(parsed.streams.len(), 2);
        assert_eq!(parsed.streams[0].definition, "360p");
        assert_eq!(parsed.streams[0].codec, "h264");
        assert_eq!(parsed.streams[1].definition, "720p");
        Ok(())
    }

    #[test]
    fn nested_video_model_fallback_survives_no_compatible_stream()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut body: Value = serde_json::from_str(&fixture_text()?)?;
        let fallback_api = "https://vod.invalid/playback?token=synthetic";
        body["data"]["1"]["video_model"]["fallback_api"] = Value::String(fallback_api.to_owned());
        body["data"]["1"]["video_model"]["dynamic_video"]["dynamic_video_list"][0]["video_meta"]
            ["codec_type"] = Value::String("bytevc2".to_owned());

        let outcome = super::parse_v103_playback_response_outcome(
            &serde_json::to_vec(&body)?,
            "video-m4-001",
        );
        assert_eq!(outcome.error, Some(PlaybackError::NoCompatibleStream));
        assert_eq!(
            outcome
                .candidate
                .as_ref()
                .map(|candidate| candidate.fallback_api.as_str()),
            Some(fallback_api)
        );
        Ok(())
    }

    #[test]
    fn parse_expiry_accepts_empty_and_trimmed_strings_but_rejects_negative()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            super::parse_expiry(Some(&Value::String(String::new()))),
            Ok(0)
        );
        assert_eq!(
            super::parse_expiry(Some(&Value::String(" 1800000000 ".to_owned()))),
            Ok(1_800_000_000)
        );
        assert_eq!(
            super::parse_expiry(Some(&Value::String("-1".to_owned()))),
            Err(PlaybackError::InvalidResponse)
        );
        Ok(())
    }

    #[test]
    fn media_url_rejects_ascii_control_characters() {
        assert!(!super::valid_media_url("https://media.invalid/v\0.mp4"));
        assert!(!super::valid_media_url("https://media.invalid/v\u{1}.mp4"));
        assert!(super::valid_media_url("https://media.invalid/v.mp4"));
    }

    #[test]
    fn route_order_and_fallback_ceiling_are_stable() {
        assert_eq!(
            route_order(),
            &[
                PlaybackRoute::VideoTab,
                PlaybackRoute::SingleV5,
                PlaybackRoute::DynamicV5,
                PlaybackRoute::MultiV5,
                PlaybackRoute::NoSceneMultiV5,
                PlaybackRoute::Legacy,
            ]
        );
        assert_eq!(fallback_codec_variants().len(), 5);
        assert_eq!(PlaybackRoute::NoSceneMultiV5.max_attempts(false, 2), 0);
        assert_eq!(PlaybackRoute::VideoTab.max_attempts(true, 1), 2);
    }

    #[test]
    fn dynamic_dash_fixture_derives_its_own_stream_key_and_redacts_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture_text()?;
        let candidate = parse_v103_playback_response(raw.as_bytes(), "episode-m4-001")?;
        assert_eq!(candidate.streams.len(), 1);
        assert!(candidate.streams[0].dash);
        assert!(candidate.streams[0].protected);
        assert!(candidate.streams[0].key_material().is_some());

        let playback = build_playback(candidate, "episode-m4-001", 1_800_000_000)?;
        let selection = playback.select(&PlaybackOptions::default())?;
        let derived = selection.derive_content_key()?;
        assert_eq!(derived.hex(), "0123456789abcdef0123456789abcdef");
        assert_eq!(derived.version(), "version-123456");
        let debug = format!("{playback:?}");
        let json = serde_json::to_string(&playback)?;
        assert!(!debug.contains("mb0T+lqz"));
        assert!(!json.contains("mb0T+lqz"));
        assert!(!debug.contains("0123456789abcdef0123456789abcdef"));
        assert!(!json.contains("0123456789abcdef0123456789abcdef"));
        Ok(())
    }

    #[test]
    fn openhongguo_live_spade_vector_derives_the_expected_aes128_key()
    -> Result<(), Box<dyn std::error::Error>> {
        // Live vector from xiaobei206/openhongguo/internal/drm/spade_test.go:
        // episode 7690261304497458201 of series 7690184933037329432.
        let vector = "nLwSxG6JI85zhT//c7AK4HauO+lzrg7TdZwO0XWrP+J0pDypqQ==";
        let derived = super::derive_spade_diagnostic(vector).map_err(|stage| {
            std::io::Error::other(format!("openhongguo Spade vector failed at stage: {stage}"))
        })?;
        assert_eq!(derived.hex(), "1be760855c48a8c86000eeb8c5bb1010");
        assert_eq!(derived.version(), "1");
        let key = derived.aes128_key()?;
        assert_eq!(
            &key[..],
            &[
                0x1b, 0xe7, 0x60, 0x85, 0x5c, 0x48, 0xa8, 0xc8, 0x60, 0x00, 0xee, 0xb8, 0xc5, 0xbb,
                0x10, 0x10
            ]
        );
        Ok(())
    }

    #[test]
    fn openhongguo_base64_decoder_matches_go_std_padding_and_newline_behavior()
    -> Result<(), Box<dyn std::error::Error>> {
        let canonical = "nLwSxG6JI85zhT//c7AK4HauO+lzrg7TdZwO0XWrP+J0pDypqQ==";
        let expected = super::decode_standard_base64(canonical)?;
        let alternate_padding = format!("{}R==", &canonical[..canonical.len() - 3]);
        let embedded_newline = format!("{}\n{}", &canonical[..12], &canonical[12..]);
        for (index, variant) in [alternate_padding, embedded_newline].iter().enumerate() {
            let decoded = super::decode_standard_base64(variant).map_err(|error| {
                std::io::Error::other(format!(
                    "Go-compatible Base64 variant {index} rejected: {error}"
                ))
            })?;
            assert_eq!(
                decoded, expected,
                "Base64 variant {index} changed decoded bytes"
            );
        }
        Ok(())
    }

    #[test]
    fn legacy_clear_metadata_does_not_mark_video_tab_rendition_protected()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture_text()?;
        let mut response: Value = serde_json::from_str(&raw)?;
        let representation = response
            .get_mut("data")
            .and_then(|data| data.get_mut("1"))
            .and_then(|episode| episode.get_mut("video_model"))
            .and_then(|model| model.get_mut("dynamic_video"))
            .and_then(|dynamic| dynamic.get_mut("dynamic_video_list"))
            .and_then(Value::as_array_mut)
            .and_then(|items| items.first_mut())
            .and_then(Value::as_object_mut)
            .ok_or("missing dynamic rendition fixture")?;
        representation.remove("encrypt_info");
        representation.insert(
            "gear_des_key".to_owned(),
            Value::String("legacy-clear-metadata".to_owned()),
        );
        representation.insert(
            "check_info".to_owned(),
            serde_json::json!({"available": true}),
        );

        let body = serde_json::to_vec(&response)?;
        let candidate = parse_v103_playback_response(&body, "episode-m4-001")?;
        assert_eq!(candidate.streams.len(), 1);
        assert!(!candidate.streams[0].protected);
        assert!(candidate.streams[0].key_material().is_none());
        Ok(())
    }

    #[test]
    fn per_stream_material_does_not_cross_between_clear_and_protected_streams()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture_text()?;
        let mut candidate = parse_v103_playback_response(raw.as_bytes(), "episode-m4-001")?;
        let mut clear = PlaybackStreamCandidate {
            definition: "1080p".to_owned(),
            quality: "1080P".to_owned(),
            codec: "h264".to_owned(),
            width: 1920,
            height: 1080,
            url: "https://media.invalid/clear.mp4".to_owned(),
            protected: false,
            ..PlaybackStreamCandidate::default()
        };
        candidate.streams.push(clear.clone());
        let playback = build_playback(candidate, "episode-m4-001", 1_800_000_000)?;
        let protected = playback.select(&PlaybackOptions {
            quality: "720p".to_owned(),
            capabilities: PlaybackCapabilities::default(),
        })?;
        assert!(protected.key_material().is_some());
        assert_eq!(
            protected.derive_content_key()?.hex(),
            "0123456789abcdef0123456789abcdef"
        );
        clear.protected = true;
        assert_eq!(clear.key_material(), None);
        let clear_model = build_playback(
            super::PlaybackCandidate {
                episode_id: "episode-clear".to_owned(),
                streams: vec![PlaybackStreamCandidate {
                    definition: "480p".to_owned(),
                    quality: "480P".to_owned(),
                    codec: "h264".to_owned(),
                    url: "https://media.invalid/clear.mp4".to_owned(),
                    protected: false,
                    ..PlaybackStreamCandidate::default()
                }],
                ..super::PlaybackCandidate::default()
            },
            "episode-clear",
            1_800_000_000,
        )?;
        let clear_selection = clear_model.select(&PlaybackOptions::default())?;
        assert!(clear_selection.key_material().is_none());
        assert_eq!(
            clear_selection.derive_content_key(),
            Err(PlaybackError::InvalidKeyMaterial)
        );
        Ok(())
    }

    #[test]
    fn invalid_material_and_invalid_representation_are_rejected() {
        for invalid in [
            "not base64!",
            "YQ==",
            "AAA",
            "A===",
            "AA=A",
            "AAAA====",
            "AB==",
            "AAB=",
        ] {
            assert!(
                PlaybackKeyMaterial::new(invalid).is_err(),
                "accepted {invalid:?}"
            );
        }
        assert!(PlaybackKeyMaterial::new(&"A".repeat(super::MAX_KEY_ENCODED + 4)).is_err());
        assert!(PlaybackKeyMaterial::new(&"A".repeat(21_848)).is_err());
        let mut invalid = PlaybackStreamCandidate {
            definition: "720p".to_owned(),
            url: "https://media.invalid/v.mp4".to_owned(),
            protected: true,
            encryption: "spade".to_owned(),
            ..PlaybackStreamCandidate::default()
        };
        let candidate = super::PlaybackCandidate {
            episode_id: "ep".to_owned(),
            streams: vec![invalid.clone()],
            ..super::PlaybackCandidate::default()
        };
        assert_eq!(
            build_playback(candidate, "ep", 1_800_000_000),
            Err(PlaybackError::InvalidResponse)
        );
        invalid.protected = false;
        invalid.encryption.clear();
        assert!(invalid.key_material().is_none());
    }

    #[test]
    fn request_budget_is_atomic_and_non_resettable() -> Result<(), Box<dyn std::error::Error>> {
        let budget = RequestBudget::new(2)?;
        assert_eq!(budget.consume()?, 1);
        assert_eq!(budget.consume()?, 2);
        assert_eq!(budget.remaining(), 0);
        assert_eq!(budget.consume(), Err(PlaybackError::RequestBudgetExceeded));
        assert_eq!(budget.used(), 2);
        Ok(())
    }

    #[test]
    fn playback_json_requires_protected_flag_and_redacts_key_material()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture_text()?;
        let candidate = parse_v103_playback_response(raw.as_bytes(), "episode-m4-001")?;
        let value = serde_json::to_value(candidate)?;
        let stream = value["streams"][0]
            .as_object()
            .ok_or("missing stream object")?;
        assert!(stream.contains_key("protected"));
        assert!(!stream.contains_key("key_material"));
        assert!(!value.to_string().contains("mb0T+lqz"));
        let missing_protected = r#"{"definition":"720p","url":"https://media.invalid/v.mp4"}"#;
        let missing: PlaybackStreamCandidate = serde_json::from_str(missing_protected)?;
        assert!(!missing.protected);
        Ok(())
    }

    #[test]
    fn playback_models_preserve_go_json_tags_and_internal_exclusions()
    -> Result<(), Box<dyn std::error::Error>> {
        let encoded_key = "YWJjZGVmZ2hpamts";
        let fallback_api = "https://play.invalid/fallback?signature=do-not-serialize";
        let material = PlaybackKeyMaterial::new(encoded_key)?;

        let minimal_stream = PlaybackStreamCandidate::default();
        let minimal_stream_json = serde_json::to_value(&minimal_stream)?;
        let minimal_stream_object = minimal_stream_json
            .as_object()
            .ok_or("stream candidate did not serialize as an object")?;
        assert_eq!(minimal_stream_object.len(), 1);
        assert_eq!(minimal_stream_json["protected"], false);
        assert!(!minimal_stream_object.contains_key("key_material"));

        let stream_candidate = PlaybackStreamCandidate {
            definition: "720p".to_owned(),
            quality: "720P".to_owned(),
            codec: "h264".to_owned(),
            width: 720,
            height: 1280,
            bitrate: 800_000,
            size: 12_345,
            url: "https://media.invalid/video.mp4".to_owned(),
            backup_url: "https://backup.invalid/video.mp4".to_owned(),
            hls: true,
            dash: false,
            protected: true,
            encryption: "spade".to_owned(),
            ..PlaybackStreamCandidate::default()
        }
        .with_key_material(material.clone());
        let candidate_stream_json = serde_json::to_value(&stream_candidate)?;
        for field in [
            "definition",
            "quality",
            "codec",
            "width",
            "height",
            "bitrate",
            "size",
            "url",
            "backup_url",
            "hls",
            "protected",
            "encryption",
        ] {
            assert!(
                candidate_stream_json.get(field).is_some(),
                "missing Go JSON field {field}"
            );
        }
        assert!(
            !candidate_stream_json
                .as_object()
                .is_some_and(|o| o.contains_key("dash"))
        );
        assert!(!candidate_stream_json.to_string().contains("key_material"));
        assert!(!candidate_stream_json.to_string().contains(encoded_key));

        let minimal_candidate = super::PlaybackCandidate::default();
        let minimal_candidate_json = serde_json::to_value(&minimal_candidate)?;
        assert_eq!(minimal_candidate_json, serde_json::json!({}));

        let candidate = super::PlaybackCandidate {
            episode_id: "episode-json-001".to_owned(),
            fallback_api: fallback_api.to_owned(),
            streams: vec![stream_candidate.clone()],
            ..super::PlaybackCandidate::default()
        };
        let candidate_json = serde_json::to_value(&candidate)?;
        assert_eq!(candidate_json["episode_id"], "episode-json-001");
        assert_eq!(candidate_json["streams"].as_array().map(Vec::len), Some(1));
        assert!(
            !candidate_json
                .as_object()
                .is_some_and(|o| o.contains_key("fallback_api"))
        );
        assert!(!candidate_json.to_string().contains(fallback_api));
        assert!(!candidate_json.to_string().contains(encoded_key));
        let candidate_debug = format!("{candidate:?}");
        assert!(!candidate_debug.contains(fallback_api));
        assert!(!candidate_debug.contains(encoded_key));

        let stream = super::PlaybackStream {
            definition: stream_candidate.definition.clone(),
            quality: stream_candidate.quality.clone(),
            codec: stream_candidate.codec.clone(),
            width: stream_candidate.width,
            height: stream_candidate.height,
            bitrate: stream_candidate.bitrate,
            size: stream_candidate.size,
            url: stream_candidate.url.clone(),
            backup_url: stream_candidate.backup_url.clone(),
            hls: stream_candidate.hls,
            dash: stream_candidate.dash,
            protected: stream_candidate.protected,
            encryption: stream_candidate.encryption.clone(),
            key_material: material.clone(),
        };
        let stream_json = serde_json::to_value(&stream)?;
        assert_eq!(stream_json["protected"], true);
        assert_eq!(stream_json["url"], "https://media.invalid/video.mp4");
        assert!(
            !stream_json
                .as_object()
                .is_some_and(|o| o.contains_key("key_material"))
        );
        assert!(!stream_json.to_string().contains(encoded_key));
        let stream_debug = format!("{stream:?}");
        assert!(!stream_debug.contains("https://media.invalid/video.mp4"));
        assert!(!stream_debug.contains(encoded_key));

        let playback = super::Playback {
            episode_id: "episode-json-001".to_owned(),
            video_id: String::new(),
            media_type: String::new(),
            duration_seconds: 0,
            expires_at: 0,
            audio_url: String::new(),
            streams: vec![stream],
        };
        let playback_json = serde_json::to_value(&playback)?;
        assert_eq!(playback_json["episode_id"], "episode-json-001");
        assert_eq!(playback_json["streams"].as_array().map(Vec::len), Some(1));
        assert!(
            !playback_json
                .as_object()
                .is_some_and(|o| o.contains_key("video_id"))
        );
        assert!(
            !playback_json
                .as_object()
                .is_some_and(|o| o.contains_key("media_type"))
        );
        assert!(
            !playback_json
                .as_object()
                .is_some_and(|o| o.contains_key("duration_seconds"))
        );
        assert!(
            !playback_json
                .as_object()
                .is_some_and(|o| o.contains_key("expires_at"))
        );
        assert!(
            !playback_json
                .as_object()
                .is_some_and(|o| o.contains_key("audio_url"))
        );
        assert!(!playback_json.to_string().contains(encoded_key));
        let playback_debug = format!("{playback:?}");
        assert!(!playback_debug.contains("https://media.invalid/video.mp4"));
        assert!(!playback_debug.contains(encoded_key));

        let empty_playback = super::Playback {
            episode_id: String::new(),
            video_id: String::new(),
            media_type: String::new(),
            duration_seconds: 0,
            expires_at: 0,
            audio_url: String::new(),
            streams: Vec::new(),
        };
        let empty_playback_json = serde_json::to_value(empty_playback)?;
        assert_eq!(empty_playback_json["episode_id"], "");
        assert_eq!(empty_playback_json["streams"], serde_json::json!([]));
        Ok(())
    }

    #[test]
    fn two_protected_streams_keep_distinct_key_material_associations()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture_text()?;
        let mut candidate = parse_v103_playback_response(raw.as_bytes(), "episode-m4-keys")?;
        let first = candidate
            .streams
            .first()
            .cloned()
            .ok_or("fixture omitted protected stream")?;
        let first_encoded = first
            .key_material()
            .map(PlaybackKeyMaterial::encoded)
            .ok_or("fixture omitted first stream key")?;
        let second_material = PlaybackKeyMaterial::new("YWJjZGVmZ2hpamts")?;
        let second_encoded = second_material.encoded();
        let second = PlaybackStreamCandidate {
            definition: "480p".to_owned(),
            quality: "480p".to_owned(),
            codec: "h264".to_owned(),
            width: 480,
            height: 854,
            url: "https://media.invalid/second-protected.mp4".to_owned(),
            protected: true,
            encryption: "spade".to_owned(),
            ..PlaybackStreamCandidate::default()
        }
        .with_key_material(second_material);
        candidate.streams = vec![first, second];

        let playback = build_playback(candidate, "episode-m4-keys", 1_800_000_000)?;
        let first_selection = playback.select(&PlaybackOptions {
            quality: playback.streams[0].definition.clone(),
            ..PlaybackOptions::default()
        })?;
        let second_selection = playback.select(&PlaybackOptions {
            quality: "480p".to_owned(),
            ..PlaybackOptions::default()
        })?;
        assert_eq!(
            first_selection.key_material().map(|item| item.encoded()),
            Some(first_encoded.clone())
        );
        assert_eq!(
            second_selection.key_material().map(|item| item.encoded()),
            Some(second_encoded.clone())
        );
        assert_ne!(
            first_selection.key_material().map(|item| item.encoded()),
            second_selection.key_material().map(|item| item.encoded())
        );
        assert_eq!(
            first_selection.derive_content_key()?.hex(),
            "0123456789abcdef0123456789abcdef"
        );
        // The second envelope is valid opaque material but not a Spade test vector.
        // It must fail independently rather than borrow stream one's derivation.
        assert_eq!(
            second_selection.derive_content_key(),
            Err(PlaybackError::InvalidKeyMaterial)
        );
        let serialized = serde_json::to_string(&playback)?;
        assert!(!serialized.contains(&first_encoded));
        assert!(!serialized.contains(&second_encoded));
        Ok(())
    }

    #[test]
    fn null_and_missing_dto_fields_match_go_zero_value_unmarshal()
    -> Result<(), Box<dyn std::error::Error>> {
        let candidate_json = r#"{
            "episode_id": null, "video_id": null, "media_type": null,
            "duration_seconds": null, "expires_at": null, "audio_url": null,
            "fallback_api": "SENSITIVE-SYNTHETIC-FALLBACK",
            "streams": [{
                "definition": null, "quality": null, "codec": null,
                "width": null, "height": null, "bitrate": null, "size": null,
                "url": null, "backup_url": null, "hls": null, "dash": null,
                "protected": null, "encryption": null,
                "key_material": "SENSITIVE-SYNTHETIC-KEY"
            }]
        }"#;
        let candidate: super::PlaybackCandidate = serde_json::from_str(candidate_json)?;
        assert!(candidate.episode_id.is_empty());
        assert!(candidate.video_id.is_empty());
        assert!(candidate.media_type.is_empty());
        assert_eq!(candidate.duration_seconds, 0);
        assert_eq!(candidate.expires_at, 0);
        assert!(candidate.audio_url.is_empty());
        assert!(candidate.fallback_api.is_empty());
        assert_eq!(candidate.streams.len(), 1);
        assert!(!candidate.streams[0].protected);
        assert!(candidate.streams[0].definition.is_empty());
        assert!(candidate.streams[0].url.is_empty());
        let encoded = serde_json::to_value(candidate)?;
        assert_eq!(
            encoded,
            serde_json::json!({"streams": [{"protected": false}]})
        );
        assert!(!encoded.to_string().contains("SENSITIVE-SYNTHETIC"));
        Ok(())
    }

    #[test]
    fn playback_stream_null_values_decode_to_go_zero_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream: super::PlaybackStream = serde_json::from_str(
            r#"{"definition":null,"quality":null,"codec":null,"width":null,"height":null,"bitrate":null,"size":null,"url":null,"backup_url":null,"hls":null,"dash":null,"protected":null,"encryption":null}"#,
        )?;
        assert!(stream.definition.is_empty());
        assert!(stream.url.is_empty());
        assert_eq!(stream.width, 0);
        assert!(!stream.hls);
        assert!(!stream.dash);
        assert!(!stream.protected);
        Ok(())
    }

    #[test]
    fn drm_sensitive_accessors_are_explicit_and_formatters_redact()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture_text()?;
        let candidate = parse_v103_playback_response(raw.as_bytes(), "episode-m4-001")?;
        let material = candidate
            .streams
            .first()
            .and_then(PlaybackStreamCandidate::key_material)
            .cloned()
            .ok_or("fixture omitted protected stream key material")?;

        assert!(!material.is_zero());
        let encoded = material.encoded();
        assert!(!encoded.is_empty());
        assert_eq!(format!("{material}"), "[REDACTED]");
        assert_eq!(format!("{material:?}"), "PlaybackKeyMaterial([REDACTED])");
        assert!(!format!("{material}").contains(&encoded));
        assert!(!format!("{material:?}").contains(&encoded));

        let empty = PlaybackKeyMaterial::default();
        assert!(empty.is_zero());
        assert_eq!(empty.encoded(), "");

        let playback = build_playback(candidate, "episode-m4-001", 1_800_000_000)?;
        let selection = playback.select(&PlaybackOptions::default())?;
        let derived = selection.derive_content_key()?;
        let hex = derived.hex();
        let version = derived.version();
        assert_eq!(hex, "0123456789abcdef0123456789abcdef");
        assert_eq!(version, "version-123456");
        assert_eq!(format!("{derived}"), "PlaybackDerivedKey([REDACTED])");
        assert_eq!(format!("{derived:?}"), "PlaybackDerivedKey([REDACTED])");
        assert!(!format!("{derived}").contains(&hex));
        assert!(!format!("{derived}").contains(&version));
        assert!(!format!("{derived:?}").contains(&hex));
        assert!(!format!("{derived:?}").contains(&version));
        Ok(())
    }

    #[test]
    fn drm_key_material_never_bleeds_between_stream_selections()
    -> Result<(), Box<dyn std::error::Error>> {
        let raw = fixture_text()?;
        let mut candidate = parse_v103_playback_response(raw.as_bytes(), "episode-m4-001")?;
        let mut unprotected = candidate
            .streams
            .first()
            .ok_or("fixture has no stream")?
            .clone();
        candidate.streams[0].codec = "h265".to_owned();
        candidate.streams[0].definition = "1080p".to_owned();
        unprotected.codec = "h264".to_owned();
        unprotected.definition = "720p".to_owned();
        unprotected.protected = false;
        unprotected.encryption.clear();
        unprotected.key_material = PlaybackKeyMaterial::default();
        candidate.streams.push(unprotected);

        let playback = build_playback(candidate, "episode-m4-001", 1_800_000_000)?;
        let clear_options = PlaybackOptions {
            capabilities: PlaybackCapabilities {
                supported_codecs: vec!["h264".to_owned()],
                preferred_codecs: Vec::new(),
            },
            ..PlaybackOptions::default()
        };
        let clear = playback.select(&clear_options)?;
        assert_eq!(clear.stream.codec, "h264");
        assert!(clear.key_material().is_none());
        assert_eq!(
            clear.derive_content_key(),
            Err(PlaybackError::InvalidKeyMaterial)
        );

        let protected_options = PlaybackOptions {
            capabilities: PlaybackCapabilities {
                supported_codecs: vec!["h265".to_owned()],
                preferred_codecs: Vec::new(),
            },
            ..PlaybackOptions::default()
        };
        let protected = playback.select(&protected_options)?;
        assert_eq!(protected.stream.codec, "h265");
        assert!(protected.key_material().is_some());
        assert_eq!(
            protected.derive_content_key()?.hex(),
            "0123456789abcdef0123456789abcdef"
        );
        Ok(())
    }

    #[test]
    fn bytevc1_stream_matches_android_hevc_capabilities() -> Result<(), Box<dyn std::error::Error>>
    {
        let raw = fixture_text()?;
        let mut candidate = parse_v103_playback_response(raw.as_bytes(), "episode-m4-001")?;
        let stream = candidate
            .streams
            .first_mut()
            .ok_or("fixture has no stream")?;
        stream.codec = "bytevc1".to_owned();
        stream.definition = "1080p".to_owned();

        let playback = build_playback(candidate, "episode-m4-001", 1_800_000_000)?;
        let selected = playback.select(&PlaybackOptions {
            quality: "1080p".to_owned(),
            capabilities: PlaybackCapabilities {
                supported_codecs: vec![
                    "h264".to_owned(),
                    "hevc".to_owned(),
                    "av1".to_owned(),
                    "vp9".to_owned(),
                ],
                preferred_codecs: vec!["hevc".to_owned()],
            },
        })?;
        assert_eq!(selected.stream.codec, "bytevc1");
        assert_eq!(super::canonical_codec("bytevc1"), "hevc");
        assert_eq!(super::canonical_codec("hvc1"), "hevc");
        assert_eq!(super::canonical_codec("h265_hvc1"), "hevc");
        Ok(())
    }

    #[test]
    fn no_live_or_real_device_data_is_embedded_in_fixture() -> Result<(), Box<dyn std::error::Error>>
    {
        let raw = fixture_text()?;
        let parsed: Value = serde_json::from_str(&raw)?;
        assert_eq!(
            parsed["data"]["1"]["video_model"]["video_id"],
            "video-m4-001"
        );
        assert!(!raw.to_ascii_lowercase().contains("token"));
        assert!(!raw.to_ascii_lowercase().contains("cookie"));
        Ok(())
    }

    #[test]
    fn clear_video_tab_legacy_metadata_does_not_imply_drm() -> Result<(), Box<dyn std::error::Error>>
    {
        let model = serde_json::json!({
            "video_id": "clear-video-tab-episode31",
            "media_type": "video",
            "video_duration": 64.12,
            "video_list": [{
                "main_url": "https://media.invalid/clear-episode31.mp4",
                "gear_des_key": "legacy-metadata-not-a-content-key",
                "check_info": {"check_info": "segment metadata"},
                "video_meta": {
                    "definition": "720p",
                    "codec_type": "bytevc1",
                    "vwidth": 1280,
                    "vheight": 720,
                    "bitrate": 1800000
                }
            }]
        });
        let raw = serde_json::json!({
            "code": 0,
            "data": { "video_model": model.to_string() }
        });
        let candidate = parse_v103_playback_response(raw.to_string().as_bytes(), "episode31")?;
        assert_eq!(candidate.streams.len(), 1);
        let stream = &candidate.streams[0];
        assert!(!stream.protected);
        assert!(stream.key_material().is_none());
        assert_eq!(stream.url, "https://media.invalid/clear-episode31.mp4");
        assert_eq!(stream.codec, "bytevc1");
        let playback = build_playback(candidate, "episode31", 1)?;
        assert!(!playback.contains_protected_streams());
        Ok(())
    }

    #[test]
    fn spade_derivation_accepts_unpadded_standard_base64() -> Result<(), Box<dyn std::error::Error>>
    {
        let encoded = "nLwSxG6JI85zhT//c7AK4HauO+lzrg7TdZwO0XWrP+J0pDypqQ";
        let derived = super::derive_spade(encoded)?;
        assert_eq!(derived.hex(), "1be760855c48a8c86000eeb8c5bb1010");
        assert_eq!(derived.version(), "1");
        Ok(())
    }

    #[test]
    fn first_valid_url_decodes_bounded_base64_stream_urls() {
        let encoded = serde_json::json!({
            "main_url": "aHR0cHM6Ly9tZWRpYS5pbnZhbGlkL21haW4ubXA0",
            "backup_url_1": "https://media.invalid/backup.mp4"
        });
        assert_eq!(
            super::first_valid_url(&encoded, &["main_url", "backup_url_1"]),
            "https://media.invalid/main.mp4"
        );
        let oversized = serde_json::json!({
            "main_url": "A".repeat(10_925),
            "backup_url_1": "javascript:alert(1)"
        });
        assert!(super::first_valid_url(&oversized, &["main_url", "backup_url_1"]).is_empty());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod playback_derived_key_export_tests {
    use super::{PlaybackDerivedKey, PlaybackError};

    #[test]
    fn derived_key_is_exported_as_a_zeroizing_aes128_array() {
        let derived = PlaybackDerivedKey {
            hex: "00112233445566778899aabbccddeeff".to_owned(),
            version: "test".to_owned(),
        };
        let key = derived.aes128_key().unwrap();
        assert_eq!(
            *key,
            [
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff,
            ]
        );
    }

    #[test]
    fn derived_key_rejects_non_aes128_material() {
        let short = PlaybackDerivedKey {
            hex: "0011".to_owned(),
            version: "test".to_owned(),
        };
        assert!(matches!(
            short.aes128_key(),
            Err(PlaybackError::InvalidKeyMaterial)
        ));

        let malformed = PlaybackDerivedKey {
            hex: "00112233445566778899aabbccddeefg".to_owned(),
            version: "test".to_owned(),
        };
        assert!(matches!(
            malformed.aes128_key(),
            Err(PlaybackError::InvalidKeyMaterial)
        ));
    }
}

#[cfg(test)]
mod v103_upstream_shape_compatibility_tests {
    use super::parse_v103_playback_response;
    use serde_json::json;

    #[test]
    fn accepts_direct_model_encoded_collections_string_rows_and_flexible_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let meta = json!({
            "definition": 720,
            "quality": "720P",
            "codec_type": "h264",
            "width": "1280",
            "height": 720,
            "bitrate": "1800000",
            "size": "12345"
        });
        let rendition = json!({
            "main_url": [
                "https://media.invalid/flexible-main.mp4",
                {"url": "https://media.invalid/flexible-backup.mp4"}
            ],
            "video_meta": meta.to_string()
        });
        let direct_model = json!({
            "video_id": 987654,
            "media_type": "video",
            "video_duration": 33.4,
            "video_list": json!([rendition.to_string()]).to_string()
        });
        let body = json!({"code": 0, "data": direct_model}).to_string();
        let candidate = parse_v103_playback_response(body.as_bytes(), "episode-flexible")?;
        assert_eq!(candidate.video_id, "987654");
        assert_eq!(candidate.duration_seconds, 33);
        assert_eq!(candidate.streams.len(), 1);
        let stream = &candidate.streams[0];
        assert_eq!(stream.url, "https://media.invalid/flexible-main.mp4");
        assert_eq!(
            stream.backup_url,
            "https://media.invalid/flexible-backup.mp4"
        );
        assert_eq!(stream.definition, "720");
        assert_eq!(stream.quality, "720P");
        assert_eq!(stream.codec, "h264");
        assert_eq!(stream.width, 1280);
        assert_eq!(stream.height, 720);
        assert_eq!(stream.bitrate, 1800000);
        assert_eq!(stream.size, 12345);
        assert!(!stream.protected);
        Ok(())
    }

    #[test]
    fn accepts_encoded_dynamic_video_audio_collections_and_url_wrappers()
    -> Result<(), Box<dyn std::error::Error>> {
        let meta = json!({
            "definition": "1080p",
            "codec_type": "h264",
            "vwidth": "1920",
            "vheight": "1080"
        });
        let video_row = json!({
            "main_url": {"url_list": ["https://media.invalid/encoded-dash.mpd"]},
            "video_meta": meta.to_string()
        });
        let audio_row = json!({
            "main_url": {"url": "https://media.invalid/encoded-audio.m4a"}
        });
        let dynamic = json!({
            "dynamic_video_list": json!([video_row.to_string()]).to_string(),
            "dynamic_audio_list": json!([audio_row.to_string()]).to_string()
        });
        let direct_model = json!({
            "video_id": "encoded-dynamic",
            "video_duration": 12,
            "video_list": "[]",
            "dynamic_video": dynamic.to_string()
        });
        let body = json!({"code": 0, "data": direct_model}).to_string();
        let candidate = parse_v103_playback_response(body.as_bytes(), "episode-dynamic")?;
        assert_eq!(candidate.streams.len(), 1);
        assert_eq!(
            candidate.streams[0].url,
            "https://media.invalid/encoded-dash.mpd"
        );
        assert!(candidate.streams[0].dash);
        assert_eq!(
            candidate.audio_url,
            "https://media.invalid/encoded-audio.m4a"
        );
        Ok(())
    }

    #[test]
    fn accepts_string_wrapped_group_and_episode_entries() -> Result<(), Box<dyn std::error::Error>>
    {
        let model = json!({
            "video_id": "grouped-flex",
            "video_duration": 10,
            "video_list": [{"main_url": "https://media.invalid/grouped.mp4", "codec_type": "h264"}]
        });
        let episode = json!({"video_model": model.to_string()});
        let group = json!({"episode-grouped": episode.to_string()});
        let body = json!({"code": 0, "data": {"1": group.to_string()}}).to_string();
        let candidate = parse_v103_playback_response(body.as_bytes(), "episode-grouped")?;
        assert_eq!(candidate.streams.len(), 1);
        assert_eq!(
            candidate.streams[0].url,
            "https://media.invalid/grouped.mp4"
        );
        Ok(())
    }
}
