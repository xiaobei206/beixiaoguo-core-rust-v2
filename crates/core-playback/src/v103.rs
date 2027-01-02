//! Concrete V103 playback request/response adapter.
//!
//! Request construction is deterministic and performs no I/O. Playback V5
//! signing, redirect denial, response bounds and the shared request budget are
//! enforced by the injected transport. Legacy signing is delegated to an
//! explicitly supplied signer so an unimplemented legacy algorithm is never
//! silently presented as a valid signature.

use crate::resolver::{PlaybackProfile, PlaybackProtocol};
use crate::{
    PlaybackError, PlaybackParseOutcome, PlaybackRequest, PlaybackRoute, PlaybackSigningMode,
    parse_v103_playback_response_outcome,
};
use core_model::{DeviceDescriptor, DeviceProfile};
use flate2::Compression;
use flate2::write::GzEncoder;
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::{self, Debug, Formatter};
use std::io::Write;

pub const V103_PLAYBACK_VERSION_CODE: &str = "74332";
pub const V103_PLAYBACK_VERSION_NAME: &str = "7.4.3.32";
pub const V103_PLAYBACK_DEFAULT_API_ORIGIN: &str = "https://api5-normal-sinfonlinea.fqnovel.com";
pub const V103_PLAYBACK_LEGACY_PATH: &str = "/novel/player/video_model/v1/";
pub const V103_PLAYBACK_DYNAMIC_PATH: &str = "/novel/player/multi_video_model/player/v1/";
pub const V103_PLAYBACK_VIDEO_TAB_PATH: &str = "/reading/bookapi/video_tab/video_model/v1/";
const V103_PLAYBACK_SINGLE_PATH: &str = "/novel/player/video_model/v1/";
const V103_PLAYBACK_MULTI_PATH: &str = "/novel/player/multi_video_model/v1/";

/// Device and registered identity values used by the V103 playback adapter.
/// Identity fields are process-local inputs and must not be persisted or logged.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct V103DeviceMetadata {
    pub device_id: String,
    pub install_id: String,
    pub cdid: String,
    pub open_udid: String,
    pub client_udid: String,
    pub egdi: String,
    pub channel: String,
    pub resolution: String,
    pub dpi: u32,
    pub model: String,
    pub brand: String,
    pub os_api: u32,
    pub os_version: String,
    pub build: String,
    pub rom_version: String,
    pub store_region: String,
    pub store_region_src: String,
    pub guest_cookie: String,
}

impl V103DeviceMetadata {
    /// Builds a transient Core signing snapshot; this is not persisted.
    pub fn core_signing_profile(&self) -> DeviceProfile {
        DeviceProfile {
            schema_version: 1,
            device: DeviceDescriptor {
                brand: self.brand.clone(),
                model: self.model.clone(),
                os_version: self.os_version.clone(),
                os_api: i64::from(self.os_api),
                build: self.build.clone(),
                rom_version: self.rom_version.clone(),
                resolution: self.resolution.clone(),
                dpi: i64::from(self.dpi),
                channel: self.channel.clone(),
            },
            cdid: self.cdid.clone(),
            openudid: self.open_udid.clone(),
            clientudid: self.client_udid.clone(),
            device_id: self.device_id.clone(),
            install_id: self.install_id.clone(),
            klink_egdi: self.egdi.clone(),
            store_region: self.store_region.clone(),
            store_region_src: self.store_region_src.clone(),
            ..DeviceProfile::default()
        }
    }
}

impl Debug for V103DeviceMetadata {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("V103DeviceMetadata")
            .field("device_id", &"[REDACTED]")
            .field("install_id", &"[REDACTED]")
            .field("cdid", &"[REDACTED]")
            .field("open_udid", &"[REDACTED]")
            .field("client_udid", &"[REDACTED]")
            .field("egdi", &"[REDACTED]")
            .field("channel", &self.channel)
            .field("resolution", &self.resolution)
            .field("dpi", &self.dpi)
            .field("model", &self.model)
            .field("brand", &self.brand)
            .field("os_api", &self.os_api)
            .field("os_version", &self.os_version)
            .field("build", &"[REDACTED]")
            .field("rom_version", &"[REDACTED]")
            .field("store_region", &self.store_region)
            .field("store_region_src", &self.store_region_src)
            .field("guest_cookie", &"[REDACTED]")
            .finish()
    }
}

/// A client profile exposes its V103 device snapshot and applies refreshed
/// PlaybackIdentity values only to request-local fields.
pub trait V103PlaybackProfile: PlaybackProfile {
    fn v103_device_metadata(&self) -> &V103DeviceMetadata;

    fn core_signing_profile(&self) -> DeviceProfile {
        self.v103_device_metadata().core_signing_profile()
    }
}

/// Legacy playback signing is intentionally injected. The adapter refuses to
/// enable the Legacy route unless an implementation returns a pre-signed POST.
pub trait V103LegacySigner: Send + Sync {
    fn sign_legacy_playback(
        &self,
        request: PlaybackRequest,
        metadata: &V103DeviceMetadata,
        now_unix_millis: u64,
    ) -> Result<PlaybackRequest, PlaybackError>;
}

/// V103 route settings mirror the Go Core playback adapter.
pub struct V103PlaybackProtocol<'a> {
    pub api_origin: String,
    pub device_type: String,
    pub content_type: i32,
    content_type_explicit: bool,
    pub device_level: u32,
    legacy_signer: Option<&'a dyn V103LegacySigner>,
}

impl Debug for V103PlaybackProtocol<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("V103PlaybackProtocol")
            .field("api_origin", &self.api_origin)
            .field("device_type", &self.device_type)
            .field("content_type", &self.content_type)
            .field("device_level", &self.device_level)
            .field("legacy_signer_configured", &self.legacy_signer.is_some())
            .finish()
    }
}

impl<'a> V103PlaybackProtocol<'a> {
    pub fn new() -> Self {
        Self {
            api_origin: V103_PLAYBACK_DEFAULT_API_ORIGIN.to_owned(),
            device_type: "phone".to_owned(),
            content_type: 1,
            content_type_explicit: false,
            device_level: 3,
            legacy_signer: None,
        }
    }

    pub fn with_legacy_signer(mut self, signer: &'a dyn V103LegacySigner) -> Self {
        self.legacy_signer = Some(signer);
        self
    }

    pub fn with_api_origin(mut self, origin: &str) -> Self {
        self.api_origin = origin.to_owned();
        self
    }

    pub fn with_device_type(mut self, device_type: &str) -> Self {
        self.device_type = device_type.to_owned();
        self
    }

    pub fn with_content_type(mut self, content_type: i32) -> Self {
        self.content_type = content_type;
        self.content_type_explicit = content_type != 0;
        self
    }

    pub fn with_device_level(mut self, device_level: u32) -> Self {
        self.device_level = device_level;
        self
    }

    fn single_attempt_content_type(&self, attempt: u8) -> i32 {
        if self.content_type_explicit {
            return self.effective_content_type();
        }
        match attempt {
            1 => self.effective_content_type(),
            2 => 1001,
            _ => self.effective_content_type(),
        }
    }

    fn effective_content_type(&self) -> i32 {
        if self.content_type == 0 {
            1
        } else {
            self.content_type
        }
    }

    fn origins(&self) -> Result<Vec<String>, PlaybackError> {
        let origin = normalize_origin(&self.api_origin)?;
        if origin == V103_PLAYBACK_DEFAULT_API_ORIGIN {
            Ok(vec![
                "https://api5-normal-sinfonlineb.fqnovel.com".to_owned(),
                origin,
            ])
        } else {
            Ok(vec![origin])
        }
    }

    fn build_v5_request<P: V103PlaybackProfile>(
        &self,
        route: PlaybackRoute,
        episode_id: &str,
        attempt: u8,
        profile: &P,
        now_unix_millis: u64,
    ) -> Result<PlaybackRequest, PlaybackError> {
        let metadata = profile.v103_device_metadata();
        validate_metadata(metadata)?;
        validate_device_type(&self.device_type)?;
        if episode_id.is_empty()
            || episode_id.len() > 128
            || episode_id.chars().any(char::is_control)
            || now_unix_millis == 0
        {
            return Err(PlaybackError::InvalidArgument);
        }

        let origins = self.origins()?;
        let primary = origins.last().ok_or(PlaybackError::InvalidArgument)?;
        let mut origin = primary.as_str();
        let (method, path, body) = match route {
            PlaybackRoute::VideoTab => {
                if attempt == 0 || attempt as usize > origins.len() {
                    return Err(PlaybackError::InvalidArgument);
                }
                origin = origins
                    .get(attempt as usize - 1)
                    .ok_or(PlaybackError::InvalidArgument)?;
                ("GET", V103_PLAYBACK_VIDEO_TAB_PATH, Vec::new())
            }
            PlaybackRoute::SingleV5 => {
                if attempt == 0 || attempt > 2 {
                    return Err(PlaybackError::InvalidArgument);
                }
                (
                    "POST",
                    V103_PLAYBACK_SINGLE_PATH,
                    gzip_json(&single_body(
                        episode_id,
                        self.single_attempt_content_type(attempt),
                        self.device_level,
                    )?)?,
                )
            }
            PlaybackRoute::DynamicV5 => {
                if attempt != 1 {
                    return Err(PlaybackError::InvalidArgument);
                }
                (
                    "POST",
                    V103_PLAYBACK_DYNAMIC_PATH,
                    gzip_json(&dynamic_body(episode_id)?)?,
                )
            }
            PlaybackRoute::MultiV5 => {
                if attempt == 0 || attempt > 2 {
                    return Err(PlaybackError::InvalidArgument);
                }
                (
                    "POST",
                    V103_PLAYBACK_MULTI_PATH,
                    gzip_json(&multi_body(episode_id, self.effective_content_type())?)?,
                )
            }
            PlaybackRoute::NoSceneMultiV5 => {
                if attempt != 1 || self.effective_content_type() != 1 {
                    return Err(PlaybackError::InvalidArgument);
                }
                (
                    "POST",
                    V103_PLAYBACK_MULTI_PATH,
                    gzip_json(&no_scene_multi_body(episode_id)?)?,
                )
            }
            PlaybackRoute::Legacy => return Err(PlaybackError::InvalidArgument),
        };

        let query = query_pairs(metadata, &self.device_type, now_unix_millis)?;
        let mut query = query;
        if route == PlaybackRoute::VideoTab {
            query.extend([
                ("video_id".to_owned(), episode_id.to_owned()),
                ("video_id_type".to_owned(), "0".to_owned()),
                ("device_level".to_owned(), "1".to_owned()),
                ("need_all_video_definition".to_owned(), "true".to_owned()),
                ("need_mp4_align".to_owned(), "false".to_owned()),
                ("use_os_player".to_owned(), "false".to_owned()),
                ("video_platform".to_owned(), "1024".to_owned()),
                ("source".to_owned(), "0".to_owned()),
                ("from_video_id".to_owned(), String::new()),
            ]);
        }
        let url = format!("{}{}?{}", origin, path, encode_query(&query));
        let mut request = PlaybackRequest::new(method, &url, PlaybackSigningMode::V5);
        let stub_bytes: &[u8] = if route == PlaybackRoute::VideoTab {
            &[]
        } else {
            &body
        };
        let stub = Md5::digest(stub_bytes)
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        request.body = body;
        request.headers = v5_headers(metadata, now_unix_millis, method == "POST");
        request.headers.insert("x-ss-stub".to_owned(), stub);
        request.signing_profile = Some(profile.core_signing_profile());
        if route == PlaybackRoute::VideoTab {
            // V103 signs an explicit empty byte slice while transmitting no body.
            request.signing_body_override = Some(Vec::new());
        }
        Ok(request)
    }
}

impl Default for V103PlaybackProtocol<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: V103PlaybackProfile> PlaybackProtocol<P> for V103PlaybackProtocol<'_> {
    fn max_route_attempts(&self, route: PlaybackRoute, _profile: &P) -> u8 {
        match route {
            PlaybackRoute::VideoTab => self
                .origins()
                .map(|origins| origins.len().min(u8::MAX as usize) as u8)
                .unwrap_or(0),
            PlaybackRoute::SingleV5 | PlaybackRoute::MultiV5 => 2,
            PlaybackRoute::DynamicV5 => 1,
            PlaybackRoute::NoSceneMultiV5 => {
                if self.effective_content_type() == 1 {
                    1
                } else {
                    0
                }
            }
            PlaybackRoute::Legacy => u8::from(self.legacy_signer.is_some()),
        }
    }

    fn build_playback_request(
        &self,
        route: PlaybackRoute,
        episode_id: &str,
        attempt: u8,
        profile: &P,
        now_unix_millis: u64,
    ) -> Result<PlaybackRequest, PlaybackError> {
        if route != PlaybackRoute::Legacy {
            return self.build_v5_request(route, episode_id, attempt, profile, now_unix_millis);
        }
        if attempt != 1 || episode_id.is_empty() || episode_id.len() > 128 {
            return Err(PlaybackError::InvalidArgument);
        }
        let signer = self.legacy_signer.ok_or(PlaybackError::InvalidArgument)?;
        let metadata = profile.v103_device_metadata();
        validate_metadata(metadata)?;
        let body = serde_json::to_vec(&json!({
            "video_id": episode_id,
            "biz_param": {
                "video_id_type": 0,
                "need_all_video_definition": true,
                "video_platform": 3
            }
        }))
        .map_err(|_| PlaybackError::InvalidResponse)?;
        let query = query_pairs(metadata, &self.device_type, now_unix_millis)?;
        let raw = PlaybackRequest::new(
            "POST",
            &format!(
                "{}{}?{}",
                self.origins()?
                    .last()
                    .ok_or(PlaybackError::InvalidArgument)?,
                V103_PLAYBACK_LEGACY_PATH,
                encode_query(&query)
            ),
            PlaybackSigningMode::PreSigned,
        );
        let mut raw = raw;
        raw.body = body;
        raw.headers = v5_headers(metadata, now_unix_millis, false);
        raw.headers.insert(
            "Content-Type".to_owned(),
            "application/json; charset=UTF-8".to_owned(),
        );
        let stub = Md5::digest(&raw.body)
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        raw.headers.insert("x-ss-stub".to_owned(), stub);
        let signed = signer.sign_legacy_playback(raw, metadata, now_unix_millis)?;
        if signed.method != "POST"
            || signed.signing != PlaybackSigningMode::PreSigned
            || !signed.url.starts_with("https://")
            || signed.url.len() > 8 * 1024
        {
            return Err(PlaybackError::InvalidArgument);
        }
        Ok(signed)
    }

    fn parse_playback_response(
        &self,
        _route: PlaybackRoute,
        _status_code: u16,
        body: &[u8],
        episode_id: &str,
    ) -> PlaybackParseOutcome {
        parse_v103_playback_response_outcome(body, episode_id)
    }

    fn build_fallback_request(
        &self,
        _route: PlaybackRoute,
        fallback_url: &str,
        profile: &P,
        _now_unix_millis: u64,
    ) -> Result<PlaybackRequest, PlaybackError> {
        let metadata = profile.v103_device_metadata();
        validate_metadata(metadata)?;
        if !valid_fallback_url(fallback_url) {
            return Err(PlaybackError::InvalidArgument);
        }
        let mut request = PlaybackRequest::new("GET", fallback_url, PlaybackSigningMode::PreSigned);
        let mut headers = BTreeMap::new();
        headers.insert("Accept".to_owned(), "application/json".to_owned());
        headers.insert("User-Agent".to_owned(), playback_user_agent(metadata));
        if !metadata.store_region.is_empty() {
            headers.insert(
                "x-tt-store-region".to_owned(),
                metadata.store_region.clone(),
            );
        }
        if !metadata.store_region_src.is_empty() {
            headers.insert(
                "x-tt-store-region-src".to_owned(),
                metadata.store_region_src.clone(),
            );
        }
        request.headers = headers;
        Ok(request)
    }

    fn parse_fallback_response(
        &self,
        _route: PlaybackRoute,
        _status_code: u16,
        body: &[u8],
        episode_id: &str,
    ) -> Result<crate::PlaybackCandidate, PlaybackError> {
        parse_fallback_outcome(body, episode_id)
    }

    fn is_route_unavailable(&self, route: PlaybackRoute, status_code: u16) -> bool {
        matches!(
            route,
            PlaybackRoute::VideoTab
                | PlaybackRoute::SingleV5
                | PlaybackRoute::DynamicV5
                | PlaybackRoute::MultiV5
                | PlaybackRoute::NoSceneMultiV5
                | PlaybackRoute::Legacy
        ) && matches!(status_code, 404 | 405)
    }

    fn is_fallback_variant_unavailable(&self, _status_code: u16) -> bool {
        false
    }
}

fn validate_metadata(metadata: &V103DeviceMetadata) -> Result<(), PlaybackError> {
    let required = [
        &metadata.device_id,
        &metadata.install_id,
        &metadata.cdid,
        &metadata.open_udid,
        &metadata.client_udid,
    ];
    if required
        .iter()
        .any(|value| value.is_empty() || value.len() > 256 || value.chars().any(char::is_control))
        || metadata.egdi.len() > 4096
        || metadata.egdi.contains(';')
        || metadata.egdi.chars().any(char::is_control)
        || metadata.guest_cookie.len() > 16 * 1024
        || metadata.guest_cookie.chars().any(char::is_control)
        || metadata.channel.len() > 128
        || metadata.resolution.len() > 64
        || metadata.model.len() > 128
        || metadata.brand.len() > 128
        || metadata.os_version.len() > 64
        || metadata.build.len() > 128
        || metadata.rom_version.len() > 128
        || metadata.store_region.len() > 64
        || metadata.store_region_src.len() > 64
    {
        return Err(PlaybackError::InvalidArgument);
    }
    Ok(())
}

fn validate_device_type(device_type: &str) -> Result<(), PlaybackError> {
    if matches!(device_type, "phone" | "pad") {
        Ok(())
    } else {
        Err(PlaybackError::InvalidArgument)
    }
}

fn valid_content_type(content_type: i32) -> bool {
    matches!(
        content_type,
        1 | 2 | 3 | 4 | 5 | 6 | 7 | 1000 | 1001 | 1002 | 1003 | 1004
    )
}

fn single_body(
    episode_id: &str,
    content_type: i32,
    device_level: u32,
) -> Result<Vec<u8>, PlaybackError> {
    if !valid_content_type(content_type) || device_level == 0 || device_level > 10 {
        return Err(PlaybackError::InvalidArgument);
    }
    let video_platform = if content_type == 1001 { 0 } else { 3 };
    serde_json::to_vec(&json!({
        "biz_param": {
            "detail_page_version": 0,
            "device_level": device_level,
            "disable_digg_stat": false,
            "disable_video_relate_book": false,
            "from_video_id": "",
            "need_all_video_definition": true,
            "need_mp4_align": false,
            "source": 2,
            "use_os_player": false,
            "use_server_dns": false,
            "video_platform": video_platform
        },
        "content_type": content_type,
        "video_id": episode_id
    }))
    .map_err(|_| PlaybackError::InvalidResponse)
}

fn multi_body(episode_id: &str, content_type: i32) -> Result<Vec<u8>, PlaybackError> {
    if !valid_content_type(content_type) {
        return Err(PlaybackError::InvalidArgument);
    }
    let content_type_key = content_type.to_string();
    serde_json::to_vec(&json!({
        "biz_param": {
            "detail_page_version": 0,
            "device_level": 1,
            "disable_digg_stat": false,
            "disable_video_relate_book": false,
            "need_all_video_definition": true,
            "need_mp4_align": false,
            "use_os_player": false,
            "use_server_dns": false,
            "video_platform": 1024,
            "caller_scene": "player"
        },
        "mixed_video_id_map": { (content_type_key): [episode_id] },
        "dr_scene": "player"
    }))
    .map_err(|_| PlaybackError::InvalidResponse)
}

fn dynamic_body(episode_id: &str) -> Result<Vec<u8>, PlaybackError> {
    serde_json::to_vec(&json!({
        "biz_param": {
            "detail_page_version": 0,
            "device_level": 1,
            "disable_digg_stat": false,
            "disable_video_relate_book": false,
            "need_all_video_definition": true,
            "need_mp4_align": false,
            "use_os_player": false,
            "use_server_dns": false,
            "video_platform": 1024,
            "caller_scene": "player"
        },
        "dr_scene": "player",
        "mixed_video_id_map": { "1": [episode_id] }
    }))
    .map_err(|_| PlaybackError::InvalidResponse)
}

fn no_scene_multi_body(episode_id: &str) -> Result<Vec<u8>, PlaybackError> {
    serde_json::to_vec(&json!({
        "biz_param": {
            "detail_page_version": 0,
            "device_level": 1,
            "disable_digg_stat": false,
            "disable_video_relate_book": false,
            "need_all_video_definition": true,
            "need_mp4_align": false,
            "use_os_player": false,
            "use_server_dns": false,
            "video_platform": 1024
        },
        "mixed_video_id_map": { "1": [episode_id] },
        "video_id": episode_id,
        "content_type": 1
    }))
    .map_err(|_| PlaybackError::InvalidResponse)
}

fn gzip_json(raw: &[u8]) -> Result<Vec<u8>, PlaybackError> {
    if raw.is_empty() || raw.len() > 2 * 1024 * 1024 {
        return Err(PlaybackError::InvalidArgument);
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(raw)
        .map_err(|_| PlaybackError::InvalidResponse)?;
    encoder.finish().map_err(|_| PlaybackError::InvalidResponse)
}

fn query_pairs(
    metadata: &V103DeviceMetadata,
    device_type: &str,
    now_unix_millis: u64,
) -> Result<Vec<(String, String)>, PlaybackError> {
    validate_device_type(device_type)?;
    if now_unix_millis == 0 {
        return Err(PlaybackError::InvalidArgument);
    }
    let (dragon_type, is_pad) = if device_type == "pad" {
        ("pad", "1")
    } else {
        ("phone", "0")
    };
    let mut query: Vec<(String, String)> = vec![
        ("device_platform", "android"),
        ("os", "android"),
        ("ssmix", "a"),
        ("_rticket", ""),
        ("cdid", &metadata.cdid),
        ("channel", &metadata.channel),
        ("aid", "8662"),
        ("app_name", "novelread"),
        ("version_code", V103_PLAYBACK_VERSION_CODE),
        ("version_name", V103_PLAYBACK_VERSION_NAME),
        ("manifest_version_code", V103_PLAYBACK_VERSION_CODE),
        ("update_version_code", V103_PLAYBACK_VERSION_CODE),
        ("resolution", &metadata.resolution),
        ("dpi", ""),
        ("device_type", &metadata.model),
        ("device_brand", &metadata.brand),
        ("language", "zh"),
        ("os_api", ""),
        ("os_version", &metadata.os_version),
        ("ac", "wifi"),
        ("host_abi", "arm64-v8a"),
        ("dragon_device_type", dragon_type),
        ("pv_player", V103_PLAYBACK_VERSION_CODE),
        ("compliance_status", "0"),
        ("need_personal_recommend", "1"),
        ("player_so_load", "1"),
        ("is_android_pad_screen", is_pad),
        ("rom_version", &metadata.rom_version),
        ("iid", &metadata.install_id),
        ("device_id", &metadata.device_id),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect();
    let ticket = query
        .iter_mut()
        .find(|(key, _)| key == "_rticket")
        .ok_or(PlaybackError::InvalidResponse)?;
    ticket.1 = now_unix_millis.to_string();
    let dpi = query
        .iter_mut()
        .find(|(key, _)| key == "dpi")
        .ok_or(PlaybackError::InvalidResponse)?;
    dpi.1 = metadata.dpi.to_string();
    let os_api = query
        .iter_mut()
        .find(|(key, _)| key == "os_api")
        .ok_or(PlaybackError::InvalidResponse)?;
    os_api.1 = metadata.os_api.to_string();
    if !metadata.egdi.is_empty() {
        query.push(("klink_egdi".to_owned(), metadata.egdi.clone()));
    }
    Ok(query)
}

fn format_v103_cookie_header(metadata: &V103DeviceMetadata) -> Option<String> {
    let trimmed = metadata.guest_cookie.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    if trimmed.contains('=') {
        return Some(trimmed.to_owned());
    }
    let cookie = format!(
        "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={trimmed}",
        metadata.store_region, metadata.store_region_src, metadata.install_id
    );
    if cookie.chars().any(char::is_control) {
        None
    } else {
        Some(cookie)
    }
}

fn v5_headers(
    metadata: &V103DeviceMetadata,
    now_unix_millis: u64,
    has_body: bool,
) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Accept".to_owned(),
        "application/json; charset=utf-8,application/x-protobuf".to_owned(),
    );
    headers.insert("User-Agent".to_owned(), playback_user_agent(metadata));
    headers.insert("x-ss-req-ticket".to_owned(), now_unix_millis.to_string());
    headers.insert("sdk-version".to_owned(), "2".to_owned());
    headers.insert("passport-sdk-version".to_owned(), "5051452".to_owned());
    headers.insert(
        "x-vc-bdturing-sdk-version".to_owned(),
        "4.0.3.cn".to_owned(),
    );
    headers.insert("x-xs-from-web".to_owned(), "0".to_owned());
    if has_body {
        headers.insert(
            "Content-Type".to_owned(),
            "application/json; charset=utf-8".to_owned(),
        );
        headers.insert("Content-Encoding".to_owned(), "gzip".to_owned());
    }
    if let Some(cookie) = format_v103_cookie_header(metadata) {
        headers.insert("Cookie".to_owned(), cookie);
    }
    if !metadata.store_region.is_empty() {
        headers.insert(
            "x-tt-store-region".to_owned(),
            metadata.store_region.clone(),
        );
    }
    if !metadata.store_region_src.is_empty() {
        headers.insert(
            "x-tt-store-region-src".to_owned(),
            metadata.store_region_src.clone(),
        );
    }
    headers
}

fn playback_user_agent(metadata: &V103DeviceMetadata) -> String {
    format!(
        "com.phoenix.read/{V103_PLAYBACK_VERSION_CODE} (Linux; U; Android {}; zh_CN; {}; Build/{};tt-ok/3.12.13.20)",
        metadata.os_version, metadata.model, metadata.build
    )
}

fn normalize_origin(origin: &str) -> Result<String, PlaybackError> {
    let trimmed = origin.trim().trim_end_matches('/');
    let remainder = trimmed
        .strip_prefix("https://")
        .ok_or(PlaybackError::InvalidArgument)?;
    if remainder.is_empty()
        || remainder.contains('@')
        || remainder.contains(['/', '?', '#', '\\'])
        || remainder.chars().any(char::is_control)
    {
        return Err(PlaybackError::InvalidArgument);
    }
    Ok(format!("https://{remainder}"))
}

fn valid_fallback_url(raw: &str) -> bool {
    if !raw.starts_with("https://") || raw.len() > 4096 || raw.contains(['#', '\\']) {
        return false;
    }
    let Some(authority) = raw[8..].split(['/', '?']).next() else {
        return false;
    };
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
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

fn encode_query(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(byte as char);
        } else {
            output.push('%');
            output.push(HEX[(byte >> 4) as usize] as char);
            output.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    output
}

fn parse_fallback_outcome(
    body: &[u8],
    episode_id: &str,
) -> Result<crate::PlaybackCandidate, PlaybackError> {
    if body.is_empty() || body.len() > 4 * 1024 * 1024 {
        return Err(PlaybackError::InvalidResponse);
    }
    let direct = parse_v103_playback_response_outcome(body, episode_id);
    if direct.error.is_none() {
        return direct.candidate.ok_or(PlaybackError::InvalidResponse);
    }

    let root: Value = serde_json::from_slice(body).map_err(|_| PlaybackError::InvalidResponse)?;
    let outer = root.as_object().ok_or(PlaybackError::InvalidResponse)?;
    let mut inner = outer
        .get("video_info")
        .and_then(Value::as_object)
        .and_then(|value| value.get("data"))
        .cloned()
        .or_else(|| outer.get("data").cloned())
        .ok_or(PlaybackError::InvalidResponse)?;
    for _ in 0..4 {
        if let Some(text) = inner.as_str() {
            inner = serde_json::from_str(text).map_err(|_| PlaybackError::InvalidResponse)?;
            continue;
        }
        break;
    }
    let wrapped = if inner.get("video_model").is_some() {
        json!({"code": 0, "data": inner})
    } else if inner.get("video_id").is_some()
        || inner.get("video_list").is_some()
        || inner.get("dynamic_video").is_some()
    {
        json!({"code": 0, "data": {"video_model": inner}})
    } else {
        return Err(PlaybackError::InvalidResponse);
    };
    let bytes = serde_json::to_vec(&wrapped).map_err(|_| PlaybackError::InvalidResponse)?;
    let parsed = parse_v103_playback_response_outcome(&bytes, episode_id);
    if parsed.error.is_some() {
        return Err(parsed.error.unwrap_or(PlaybackError::InvalidResponse));
    }
    let mut candidate = parsed.candidate.ok_or(PlaybackError::InvalidResponse)?;
    candidate.fallback_api.clear();
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::CancellationToken;
    use crate::resolver::{
        PlaybackProtocol, PlaybackResolver, PlaybackResponse, PlaybackTransport,
    };
    use crate::{PlaybackIdentity, PlaybackOptions, RequestBudget};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct TestProfile {
        metadata: V103DeviceMetadata,
        identity: Option<PlaybackIdentity>,
    }

    impl PlaybackProfile for TestProfile {
        fn with_playback_identity(&self, identity: &PlaybackIdentity) -> Self {
            let mut next = self.clone();
            next.metadata.device_id = identity.device_id().to_owned();
            next.metadata.install_id = identity.install_id().to_owned();
            next.metadata.cdid = identity.cdid().to_owned();
            next.metadata.open_udid = identity.open_udid().to_owned();
            next.metadata.client_udid = identity.client_udid().to_owned();
            next.metadata.egdi = identity.egdi().to_owned();
            next.identity = Some(identity.clone());
            next
        }
    }

    impl V103PlaybackProfile for TestProfile {
        fn v103_device_metadata(&self) -> &V103DeviceMetadata {
            &self.metadata
        }
    }

    struct SequenceTransport {
        responses: Mutex<VecDeque<PlaybackResponse>>,
        requests: Mutex<Vec<PlaybackRequest>>,
    }

    impl SequenceTransport {
        fn new(responses: Vec<PlaybackResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn requests(&self) -> Result<Vec<PlaybackRequest>, PlaybackError> {
            self.requests
                .lock()
                .map(|requests| requests.clone())
                .map_err(|_| PlaybackError::Transport)
        }
    }

    impl PlaybackTransport for SequenceTransport {
        fn execute(
            &self,
            request: &PlaybackRequest,
            cancellation: &CancellationToken,
            _max_response_bytes: usize,
        ) -> Result<PlaybackResponse, PlaybackError> {
            if cancellation.is_cancelled() {
                return Err(PlaybackError::Canceled);
            }
            self.requests
                .lock()
                .map_err(|_| PlaybackError::Transport)?
                .push(request.clone());
            self.responses
                .lock()
                .map_err(|_| PlaybackError::Transport)?
                .pop_front()
                .ok_or(PlaybackError::Transport)
        }
    }

    struct FallibleSequenceTransport {
        outcomes: Mutex<VecDeque<Result<PlaybackResponse, PlaybackError>>>,
        requests: Mutex<Vec<PlaybackRequest>>,
    }

    impl FallibleSequenceTransport {
        fn new(outcomes: Vec<Result<PlaybackResponse, PlaybackError>>) -> Self {
            Self {
                outcomes: Mutex::new(outcomes.into()),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn requests(&self) -> Result<Vec<PlaybackRequest>, PlaybackError> {
            self.requests
                .lock()
                .map(|requests| requests.clone())
                .map_err(|_| PlaybackError::Transport)
        }
    }

    impl PlaybackTransport for FallibleSequenceTransport {
        fn execute(
            &self,
            request: &PlaybackRequest,
            cancellation: &CancellationToken,
            _max_response_bytes: usize,
        ) -> Result<PlaybackResponse, PlaybackError> {
            if cancellation.is_cancelled() {
                return Err(PlaybackError::Canceled);
            }
            self.requests
                .lock()
                .map_err(|_| PlaybackError::Transport)?
                .push(request.clone());
            self.outcomes
                .lock()
                .map_err(|_| PlaybackError::Transport)?
                .pop_front()
                .unwrap_or(Err(PlaybackError::Transport))
        }
    }

    fn profile() -> TestProfile {
        TestProfile {
            metadata: V103DeviceMetadata {
                device_id: "synthetic-device".to_owned(),
                install_id: "synthetic-install".to_owned(),
                cdid: "synthetic-cdid".to_owned(),
                open_udid: "synthetic-open".to_owned(),
                client_udid: "synthetic-client".to_owned(),
                egdi: "synthetic-egdi".to_owned(),
                channel: "demo".to_owned(),
                resolution: "2400*1080".to_owned(),
                dpi: 420,
                model: "Model-X".to_owned(),
                brand: "Synthetic".to_owned(),
                os_api: 35,
                os_version: "17".to_owned(),
                build: "BUILD.123".to_owned(),
                rom_version: "synthetic-rom".to_owned(),
                store_region: "US".to_owned(),
                store_region_src: "synthetic".to_owned(),
                guest_cookie: "session=synthetic".to_owned(),
            },
            ..TestProfile::default()
        }
    }

    fn gunzip(bytes: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use flate2::read::GzDecoder;
        let mut decoder = GzDecoder::new(bytes);
        let mut output = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut output)?;
        Ok(output)
    }

    #[test]
    fn direct_vod_fallback_without_video_model_wrapper_is_accepted()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_slice(include_bytes!(
            "../../../fixtures/m4/dynamic_dash_response.json"
        ))?;
        let direct_model = fixture
            .pointer("/data/1/video_model")
            .cloned()
            .ok_or("fixture video model missing")?;
        let body = serde_json::to_vec(&json!({
            "video_info": {
                "data": direct_model.to_string()
            }
        }))?;
        let candidate = parse_fallback_outcome(&body, "video-m4-001")?;
        assert!(candidate.fallback_api.is_empty());
        Ok(())
    }

    #[test]
    fn v103_route_policy_matches_go_order_and_bounded_attempts() {
        let protocol = V103PlaybackProtocol::new();
        let profile = profile();
        assert_eq!(protocol.device_type, "phone");
        let counts = PlaybackRoute::ORDER.map(|route| protocol.max_route_attempts(route, &profile));
        assert_eq!(
            PlaybackRoute::ORDER,
            [
                PlaybackRoute::VideoTab,
                PlaybackRoute::SingleV5,
                PlaybackRoute::DynamicV5,
                PlaybackRoute::MultiV5,
                PlaybackRoute::NoSceneMultiV5,
                PlaybackRoute::Legacy,
            ]
        );
        assert_eq!(counts, [2, 2, 1, 2, 1, 0]);
        assert_eq!(
            V103PlaybackProtocol::new()
                .with_content_type(2)
                .max_route_attempts(PlaybackRoute::NoSceneMultiV5, &profile),
            0
        );
        assert_eq!(
            V103PlaybackProtocol::new()
                .with_api_origin("https://api.example.invalid")
                .max_route_attempts(PlaybackRoute::VideoTab, &profile),
            1
        );
    }

    #[test]
    fn video_tab_get_has_empty_signing_body_and_host_failover()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103PlaybackProtocol::new();
        let profile = profile();
        let first = protocol.build_playback_request(
            PlaybackRoute::VideoTab,
            "episode-1",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let second = protocol.build_playback_request(
            PlaybackRoute::VideoTab,
            "episode-1",
            2,
            &profile,
            1_800_000_000_000,
        )?;
        assert_eq!(first.method, "GET");
        assert!(first.body.is_empty());
        assert_eq!(first.signing_body_override, Some(Vec::new()));
        assert!(first.url.contains("api5-normal-sinfonlineb"));
        assert!(second.url.contains("api5-normal-sinfonlinea"));
        assert!(first.url.contains("video_id=episode-1"));
        assert!(first.url.contains("app_name=novelread"));
        assert!(second.url.contains("app_name=novelread"));
        assert_eq!(first.signing, PlaybackSigningMode::V5);
        Ok(())
    }

    #[test]
    fn single_route_matches_official_source_and_bounded_content_type_fallbacks()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103PlaybackProtocol::new();
        let profile = profile();
        for (attempt, expected_content_type) in [(1, 1), (2, 1001)] {
            let request = protocol.build_playback_request(
                PlaybackRoute::SingleV5,
                "episode-captured-001",
                attempt,
                &profile,
                1_800_000_000_000,
            )?;
            let body = gunzip(&request.body)?;
            let value: Value = serde_json::from_slice(&body)?;
            assert_eq!(
                value.pointer("/biz_param/source").and_then(Value::as_i64),
                Some(2)
            );
            assert_eq!(
                value.get("content_type").and_then(Value::as_i64),
                Some(expected_content_type)
            );
            let expected_platform = if expected_content_type == 1001 { 0 } else { 3 };
            assert_eq!(
                value
                    .pointer("/biz_param/video_platform")
                    .and_then(Value::as_i64),
                Some(expected_platform)
            );
        }

        let explicit = V103PlaybackProtocol::new().with_content_type(1001);
        assert_eq!(
            explicit.max_route_attempts(PlaybackRoute::SingleV5, &profile),
            2
        );
        let request = explicit.build_playback_request(
            PlaybackRoute::SingleV5,
            "episode-captured-001",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let body = gunzip(&request.body)?;
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(
            value.get("content_type").and_then(Value::as_i64),
            Some(1001)
        );
        assert_eq!(
            value.pointer("/biz_param/source").and_then(Value::as_i64),
            Some(2)
        );
        assert_eq!(
            value
                .pointer("/biz_param/video_platform")
                .and_then(Value::as_i64),
            Some(0)
        );
        Ok(())
    }

    #[test]
    fn single_dynamic_multi_and_no_scene_payloads_are_distinct_gzipped_requests()
    -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103PlaybackProtocol::new();
        let profile = profile();
        for (route, expected_path, predicate) in [
            (PlaybackRoute::SingleV5, V103_PLAYBACK_SINGLE_PATH, "single"),
            (
                PlaybackRoute::DynamicV5,
                V103_PLAYBACK_DYNAMIC_PATH,
                "dynamic",
            ),
            (PlaybackRoute::MultiV5, V103_PLAYBACK_MULTI_PATH, "multi"),
            (
                PlaybackRoute::NoSceneMultiV5,
                V103_PLAYBACK_MULTI_PATH,
                "no_scene",
            ),
        ] {
            let request = protocol.build_playback_request(
                route,
                "episode-2",
                1,
                &profile,
                1_800_000_000_000,
            )?;
            assert!(request.url.contains(expected_path));
            assert!(request.url.contains("app_name=novelread"));
            assert_eq!(request.method, "POST");
            assert_eq!(request.signing, PlaybackSigningMode::V5);
            assert_eq!(
                request.headers.get("Content-Encoding").map(String::as_str),
                Some("gzip")
            );
            let body = gunzip(&request.body)?;
            let value: Value = serde_json::from_slice(&body)?;
            match predicate {
                "single" => {
                    assert_eq!(
                        value.get("video_id").and_then(Value::as_str),
                        Some("episode-2")
                    );
                    assert_eq!(
                        value
                            .pointer("/biz_param/device_level")
                            .and_then(Value::as_u64),
                        Some(3)
                    );
                }
                "dynamic" => {
                    assert!(value.get("dr_scene").is_some());
                    assert!(value.get("video_id").is_none());
                    assert!(value.get("content_type").is_none());
                }
                "multi" => {
                    assert!(value.get("dr_scene").is_some());
                    assert!(value.get("mixed_video_id_map").is_some());
                }
                "no_scene" => {
                    assert!(value.get("dr_scene").is_none());
                    assert_eq!(
                        value.get("video_id").and_then(Value::as_str),
                        Some("episode-2")
                    );
                    assert_eq!(value.get("content_type").and_then(Value::as_i64), Some(1));
                }
                _ => {
                    return Err(std::io::Error::other("unexpected route predicate").into());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn multi_body_uses_content_type_as_the_dynamic_map_key()
    -> Result<(), Box<dyn std::error::Error>> {
        let body = multi_body("episode-content-1004", 1004)?;
        let value: Value = serde_json::from_slice(&body)?;
        assert_eq!(
            value
                .pointer("/mixed_video_id_map/1004/0")
                .and_then(Value::as_str),
            Some("episode-content-1004")
        );
        assert!(
            value
                .pointer("/mixed_video_id_map/content_type_key")
                .is_none()
        );
        Ok(())
    }

    struct FakeLegacySigner;

    impl V103LegacySigner for FakeLegacySigner {
        fn sign_legacy_playback(
            &self,
            mut request: PlaybackRequest,
            _metadata: &V103DeviceMetadata,
            _now_unix_millis: u64,
        ) -> Result<PlaybackRequest, PlaybackError> {
            request.url.push_str("&ts=1800000000&signature=synthetic");
            Ok(request)
        }
    }

    #[test]
    fn legacy_route_requires_explicit_presigning_backend() -> Result<(), Box<dyn std::error::Error>>
    {
        let profile = profile();
        assert_eq!(
            V103PlaybackProtocol::new().max_route_attempts(PlaybackRoute::Legacy, &profile),
            0
        );
        let protocol = V103PlaybackProtocol::new().with_legacy_signer(&FakeLegacySigner);
        assert_eq!(
            protocol.max_route_attempts(PlaybackRoute::Legacy, &profile),
            1
        );
        let request = protocol.build_playback_request(
            PlaybackRoute::Legacy,
            "episode-3",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        assert_eq!(request.signing, PlaybackSigningMode::PreSigned);
        assert!(request.url.contains("signature=synthetic"));
        assert!(request.url.contains("app_name=novelread"));
        assert_eq!(
            request.headers.get("Content-Type").map(String::as_str),
            Some("application/json; charset=UTF-8")
        );
        let expected_stub = Md5::digest(&request.body)
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        assert_eq!(request.headers.get("x-ss-stub"), Some(&expected_stub));
        Ok(())
    }

    #[test]
    fn concrete_v103_protocol_runs_through_bounded_resolver_and_parser()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let protocol = V103PlaybackProtocol::new();
        let transport = SequenceTransport::new(vec![
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: include_bytes!("../../../fixtures/m4/dynamic_dash_response.json").to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let result = resolver.resolve(
            &profile,
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );

        assert!(result.failure.is_none(), "{:?}", result.failure);
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::SingleV5)
        );
        assert_eq!(result.resolution.diagnostics.requests, 3);
        assert!(
            result
                .resolution
                .selection
                .as_ref()
                .is_some_and(|selection| selection.stream.protected)
        );
        let requests = transport.requests()?;
        assert_eq!(requests.len(), 3);
        assert!(requests[0].url.contains("api5-normal-sinfonlineb"));
        assert!(requests[1].url.contains("api5-normal-sinfonlinea"));
        assert_eq!(requests[0].method, "GET");
        assert!(requests[0].body.is_empty());
        assert_eq!(requests[0].signing_body_override, Some(Vec::new()));
        assert!(requests[2].url.contains(V103_PLAYBACK_SINGLE_PATH));
        assert_eq!(requests[2].method, "POST");
        assert!(!requests[2].body.is_empty());
        assert_eq!(
            requests[2]
                .headers
                .get("Content-Encoding")
                .map(String::as_str),
            Some("gzip")
        );
        Ok(())
    }

    #[test]
    fn video_tab_timeout_retries_on_sinfonlinea() -> Result<(), Box<dyn std::error::Error>> {
        let transport = FallibleSequenceTransport::new(vec![
            Err(PlaybackError::Timeout),
            Ok(PlaybackResponse {
                status_code: 200,
                body: include_bytes!("../../../fixtures/m4/dynamic_dash_response.json").to_vec(),
            }),
        ]);
        let protocol = V103PlaybackProtocol::new();
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let result = resolver.resolve(
            &profile(),
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(result.failure.is_none(), "{:?}", result.failure);
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::VideoTab)
        );
        let requests = transport.requests()?;
        assert_eq!(requests.len(), 2);
        assert!(requests[0].url.contains("api5-normal-sinfonlineb"));
        assert!(requests[1].url.contains("api5-normal-sinfonlinea"));
        Ok(())
    }

    #[test]
    fn request_and_metadata_debug_redact_identity_and_cookie()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let debug = format!("{:?}", profile.metadata);
        assert!(!debug.contains("synthetic-device"));
        assert!(!debug.contains("synthetic-install"));
        assert!(!debug.contains("session=synthetic"));
        let request = V103PlaybackProtocol::new().build_playback_request(
            PlaybackRoute::VideoTab,
            "episode-4",
            1,
            &profile,
            1_800_000_000_000,
        )?;
        let request_debug = format!("{request:?}");
        assert!(!request_debug.contains("synthetic-device"));
        assert!(!request_debug.contains("session=synthetic"));
        Ok(())
    }

    #[test]
    fn dynamic_dash_resolves_through_its_own_v103_route_end_to_end()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = profile();
        let protocol = V103PlaybackProtocol::new();
        let transport = SequenceTransport::new(vec![
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 404,
                body: Vec::new(),
            },
            PlaybackResponse {
                status_code: 200,
                body: include_bytes!("../../../fixtures/m4/dynamic_dash_response.json").to_vec(),
            },
        ]);
        let budget = RequestBudget::new(8)?;
        let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
        let result = resolver.resolve(
            &profile,
            "episode-m4-001",
            &PlaybackOptions::default(),
            1_800_000_000_000,
            &CancellationToken::new(),
        );
        assert!(
            result.failure.is_none(),
            "Dynamic E2E failure: {:?}",
            result.failure
        );
        assert_eq!(
            result.resolution.diagnostics.selected_route,
            Some(PlaybackRoute::DynamicV5)
        );
        assert_eq!(result.resolution.diagnostics.requests, 4);
        let selected = result
            .resolution
            .selection
            .as_ref()
            .ok_or("missing Dynamic selection")?;
        assert!(selected.stream.protected && selected.stream.dash);
        let requests = transport.requests()?;
        assert_eq!(requests.len(), 4);
        let dynamic = requests.last().ok_or("missing Dynamic HTTP request")?;
        assert_eq!(dynamic.method, "POST");
        assert!(dynamic.url.contains(V103_PLAYBACK_DYNAMIC_PATH));
        assert_eq!(
            dynamic.headers.get("Content-Encoding").map(String::as_str),
            Some("gzip")
        );
        Ok(())
    }

    #[test]
    fn every_v103_route_stops_on_terminal_auth_rate_and_server_statuses()
    -> Result<(), Box<dyn std::error::Error>> {
        let terminal_cases = [
            (401u16, crate::PlaybackFailureKind::Authentication),
            (403u16, crate::PlaybackFailureKind::Authentication),
            (429u16, crate::PlaybackFailureKind::RateLimited),
            (500u16, crate::PlaybackFailureKind::Server),
            (503u16, crate::PlaybackFailureKind::Server),
        ];
        let unavailable = PlaybackResponse {
            status_code: 404,
            body: Vec::new(),
        };
        let empty = PlaybackResponse {
            status_code: 200,
            body: Vec::new(),
        };
        let route_cases = vec![
            (PlaybackRoute::VideoTab, 1, vec![]),
            (
                PlaybackRoute::SingleV5,
                1,
                vec![unavailable.clone(), unavailable.clone()],
            ),
            (
                PlaybackRoute::DynamicV5,
                1,
                vec![
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                ],
            ),
            (
                PlaybackRoute::MultiV5,
                1,
                vec![
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                ],
            ),
            (
                PlaybackRoute::NoSceneMultiV5,
                1,
                vec![
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                    empty.clone(),
                    empty.clone(),
                ],
            ),
            (
                PlaybackRoute::Legacy,
                2,
                vec![
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                    unavailable.clone(),
                ],
            ),
        ];
        for (route, content_type, prefix) in route_cases {
            for (status, expected_kind) in terminal_cases {
                let profile = profile();
                let protocol = V103PlaybackProtocol::new()
                    .with_content_type(content_type)
                    .with_legacy_signer(&FakeLegacySigner);
                let mut responses = prefix.clone();
                responses.push(PlaybackResponse {
                    status_code: status,
                    body: Vec::new(),
                });
                let transport = SequenceTransport::new(responses);
                let budget = RequestBudget::new(16)?;
                let resolver = PlaybackResolver::new(&protocol, &transport, &budget);
                let result = resolver.resolve(
                    &profile,
                    "episode-m4-terminal-matrix",
                    &PlaybackOptions::default(),
                    1_800_000_000_000,
                    &CancellationToken::new(),
                );
                assert_eq!(
                    result.failure.as_ref().map(|failure| failure.kind),
                    Some(expected_kind),
                    "route {:?} status {} failure {:?}",
                    route,
                    status,
                    result.failure
                );
                assert_eq!(
                    result
                        .resolution
                        .diagnostics
                        .attempts
                        .last()
                        .map(|attempt| attempt.route),
                    Some(Some(route)),
                    "route {:?} status {} last attempt {:?}",
                    route,
                    status,
                    result.resolution.diagnostics.attempts.last()
                );
                assert_eq!(result.resolution.diagnostics.selected_route, None);
                assert!(!result.resolution.diagnostics.fallback_used);
                assert_eq!(
                    result.resolution.diagnostics.requests,
                    (prefix.len() + 1) as u32
                );
            }
        }
        Ok(())
    }

    #[test]
    fn fallback_api_allows_vod_domains_without_accepting_lookalike_suffixes() {
        assert!(super::valid_fallback_url(
            "https://vod.bytedanceapi.com/playback"
        ));
        assert!(super::valid_fallback_url(
            "https://api.fanqienovel.com/fallback"
        ));
        assert!(!super::valid_fallback_url(
            "https://bytedanceapi.com.attacker.invalid/playback"
        ));
        assert!(!super::valid_fallback_url(
            "http://vod.bytedanceapi.com/playback"
        ));
    }
}
