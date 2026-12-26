//! Bounded V103 timed-comment protocol contract; runtime scheduling stays outside this adapter.
use crate::catalog::V103CatalogProtocol;
use crate::transport::{HttpRequest, parse_absolute_url};
use core_model::{CoreError, DeviceProfile, ErrorCode, GoTime};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{error::Error, path::Path};

const DEFAULT_ORIGIN: &str = "https://api5-normal-sinfonlinea.fqnovel.com";
const PATH_PREFIX: &str = "/novel/commentapi/comment/list/";
const PATH_SUFFIX: &str = "/v1/";
const DEFAULT_PAGE_SIZE: usize = 90;
const MAX_PAGE_SIZE: usize = 200;
const MAX_BODY: usize = 8 * 1024 * 1024;
const MAX_ROWS: usize = 512;
const MAX_CURSOR: usize = 8 * 1024;
const MAX_SERVICE_CURSOR: usize = 4 * 1024;
const MAX_TEXT: usize = 4 * 1024;
const MAX_ID: usize = 128;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Danmaku {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub offset_ms: i64,
    // Go time.Time remains serialized at its zero value despite omitempty.
    #[serde(default)]
    pub created_at: GoTime,
    #[serde(default, skip_serializing_if = "zero_i64")]
    pub likes: i64,
    #[serde(default, skip_serializing_if = "zero_i64")]
    pub plus_ones: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct DanmakuOptions {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
    #[serde(default, skip_serializing_if = "zero_i64")]
    pub start_ms: i64,
    #[serde(default, skip_serializing_if = "zero_usize")]
    pub page_size: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct DanmakuPage {
    #[serde(default)]
    pub items: Vec<Danmaku>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub start_ms: i64,
    #[serde(default)]
    pub end_ms: i64,
    #[serde(default, skip_serializing_if = "zero_i64")]
    pub total: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DanmakuCursor {
    pub version: u8,
    pub series_id: String,
    pub episode_id: String,
    pub duration_ms: i64,
    pub start_ms: i64,
    pub service_cursor: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DanmakuResolvedOptions {
    pub series_id: String,
    pub episode_id: String,
    pub duration_ms: i64,
    pub start_ms: i64,
    pub page_size: usize,
    pub service_cursor: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CursorWire {
    #[serde(rename = "v")]
    version: u8,
    #[serde(rename = "s")]
    series_id: String,
    #[serde(rename = "e")]
    episode_id: String,
    #[serde(rename = "d")]
    duration_ms: i64,
    #[serde(rename = "t")]
    start_ms: i64,
    #[serde(rename = "n", default, skip_serializing_if = "String::is_empty")]
    service_cursor: String,
}

impl V103CatalogProtocol {
    pub fn resolve_danmaku_options(
        &self,
        series_id: &str,
        episode_id: &str,
        fallback_duration_ms: i64,
        options: &DanmakuOptions,
    ) -> Result<DanmakuResolvedOptions, CoreError> {
        if !valid_id(series_id)
            || !valid_id(episode_id)
            || options.start_ms < 0
            || options.cursor.len() > MAX_CURSOR
            || (!options.cursor.is_empty() && options.start_ms != 0)
        {
            return Err(invalid("catalog.danmaku.options"));
        }
        let page_size = if options.page_size == 0 {
            DEFAULT_PAGE_SIZE
        } else {
            options.page_size
        };
        if !(1..=MAX_PAGE_SIZE).contains(&page_size) {
            return Err(invalid("catalog.danmaku.page_size"));
        }
        let (duration_ms, start_ms, service_cursor) = if options.cursor.is_empty() {
            if fallback_duration_ms <= 0 {
                return Err(invalid("catalog.danmaku.duration"));
            }
            (fallback_duration_ms, options.start_ms, String::new())
        } else {
            let cursor = Self::decode_danmaku_cursor(&options.cursor)?
                .ok_or_else(|| invalid("catalog.danmaku.cursor"))?;
            if cursor.series_id != series_id || cursor.episode_id != episode_id {
                return Err(invalid("catalog.danmaku.cursor_binding"));
            }
            (cursor.duration_ms, cursor.start_ms, cursor.service_cursor)
        };
        Ok(DanmakuResolvedOptions {
            series_id: series_id.to_owned(),
            episode_id: episode_id.to_owned(),
            duration_ms,
            start_ms,
            page_size,
            service_cursor,
        })
    }

    pub fn encode_danmaku_cursor(cursor: &DanmakuCursor) -> Result<String, CoreError> {
        validate_cursor(cursor)?;
        let wire = CursorWire {
            version: cursor.version,
            series_id: cursor.series_id.clone(),
            episode_id: cursor.episode_id.clone(),
            duration_ms: cursor.duration_ms,
            start_ms: cursor.start_ms,
            service_cursor: cursor.service_cursor.clone(),
        };
        let payload =
            serde_json::to_vec(&wire).map_err(|_| protocol("catalog.danmaku.cursor_encode"))?;
        let token = format!("d1.{}", encode_b64url(&payload));
        if token.len() > MAX_CURSOR {
            return Err(invalid("catalog.danmaku.cursor_size"));
        }
        Ok(token)
    }

    pub fn decode_danmaku_cursor(token: &str) -> Result<Option<DanmakuCursor>, CoreError> {
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() > MAX_CURSOR {
            return Err(invalid("catalog.danmaku.cursor_size"));
        }
        let encoded = token
            .strip_prefix("d1.")
            .ok_or_else(|| invalid("catalog.danmaku.cursor"))?;
        let payload = decode_b64url(encoded)
            .filter(|bytes| encode_b64url(bytes) == encoded)
            .ok_or_else(|| invalid("catalog.danmaku.cursor"))?;
        let wire: CursorWire =
            serde_json::from_slice(&payload).map_err(|_| invalid("catalog.danmaku.cursor"))?;
        let cursor = DanmakuCursor {
            version: wire.version,
            series_id: wire.series_id,
            episode_id: wire.episode_id,
            duration_ms: wire.duration_ms,
            start_ms: wire.start_ms,
            service_cursor: wire.service_cursor,
        };
        validate_cursor(&cursor)?;
        Ok(Some(cursor))
    }

    pub fn build_danmaku_request(
        &self,
        profile: &DeviceProfile,
        options: &DanmakuResolvedOptions,
        timestamp_ms: u64,
    ) -> Result<HttpRequest, CoreError> {
        let series_id = options.series_id.as_str();
        let episode_id = options.episode_id.as_str();
        let start_ms = options.start_ms;
        let duration_ms = options.duration_ms;
        let page_size = options.page_size;
        let service_cursor = options.service_cursor.as_str();
        if !valid_id(series_id)
            || !valid_id(episode_id)
            || start_ms < 0
            || duration_ms <= 0
            || start_ms >= duration_ms
            || !(1..=MAX_PAGE_SIZE).contains(&page_size)
            || service_cursor.len() > MAX_SERVICE_CURSOR
            || timestamp_ms == 0
        {
            return Err(invalid("catalog.danmaku.request"));
        }
        profile
            .validate()
            .map_err(|_| invalid("catalog.danmaku.profile"))?;
        if !valid_id(&profile.device_id) || !valid_id(&profile.install_id) {
            return Err(invalid("catalog.danmaku.profile_registration"));
        }
        let (kind, pad) = match self.device_type.as_str() {
            "" | "phone" => ("phone", "0"),
            "pad" => ("pad", "1"),
            _ => return Err(invalid("catalog.danmaku.device_type")),
        };
        let d = &profile.device;
        let mut pairs = vec![
            ("device_platform", "android".to_owned()),
            ("os", "android".to_owned()),
            ("ssmix", "a".to_owned()),
            ("_rticket", timestamp_ms.to_string()),
            ("cdid", profile.cdid.clone()),
            ("channel", d.channel.clone()),
            ("aid", "8662".to_owned()),
            ("app_name", "novelread".to_owned()),
            ("version_code", "74332".to_owned()),
            ("version_name", "7.4.3.32".to_owned()),
            ("manifest_version_code", "74332".to_owned()),
            ("update_version_code", "74332".to_owned()),
            ("resolution", d.resolution.clone()),
            ("dpi", d.dpi.to_string()),
            ("device_type", d.model.clone()),
            ("device_brand", d.brand.clone()),
            ("language", "zh".to_owned()),
            ("os_api", d.os_api.to_string()),
            ("os_version", d.os_version.clone()),
            ("ac", "wifi".to_owned()),
            ("host_abi", "arm64-v8a".to_owned()),
            ("dragon_device_type", kind.to_owned()),
            ("pv_player", "74332".to_owned()),
            ("compliance_status", "0".to_owned()),
            ("need_personal_recommend", "1".to_owned()),
            ("player_so_load", "1".to_owned()),
            ("is_android_pad_screen", pad.to_owned()),
            ("rom_version", d.playback_rom_version()),
            ("iid", profile.install_id.clone()),
            ("device_id", profile.device_id.clone()),
        ];
        if !profile.klink_egdi.is_empty() {
            pairs.push(("klink_egdi", profile.klink_egdi.clone()));
        }
        if pairs.iter().filter(|(key, _)| *key == "_rticket").count() != 1
            || pairs.iter().any(|(key, _)| *key == "ts")
        {
            return Err(protocol("catalog.danmaku.query"));
        }
        let query = pairs
            .iter()
            .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
            .collect::<Vec<_>>()
            .join("&");
        let raw_origin = self.api_origin.trim().trim_end_matches('/');
        let origin = if raw_origin.is_empty() {
            DEFAULT_ORIGIN
        } else {
            raw_origin
        };
        let parsed =
            parse_absolute_url(origin).ok_or_else(|| invalid("catalog.danmaku.api_origin"))?;
        if parsed.scheme != "https" || parsed.path != "/" || !parsed.query.is_empty() {
            return Err(invalid("catalog.danmaku.api_origin"));
        }
        let url = format!(
            "{}://{}{}{episode_id}{PATH_SUFFIX}?{query}",
            parsed.scheme, parsed.authority, PATH_PREFIX
        );
        let body = serde_json::to_vec(&json!({
            "aid":8662, "comment_source":601, "server_channel":1000, "comment_type":20,
            "compliance_status":0, "count":page_size, "cursor":service_cursor,
            "group_id":episode_id, "group_type":30, "sort":1,
            "business_param":{"book_id":series_id,"start_offset_time":start_ms,
              "playlet_item_duration":duration_ms,"need_danmaku_guide_type":[1,3,4,2]}
        }))
        .map_err(|_| protocol("catalog.danmaku.request_body"))?;
        let digest = Md5::digest(&body);
        let stub = digest
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let agent = format!(
            "com.phoenix.read/74332 (Linux; U; Android {}; zh_CN; {}; Build/{};tt-ok/3.12.13.20)",
            d.os_version, d.model, d.build
        );
        let mut headers = vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("User-Agent".to_owned(), agent),
            ("x-ss-req-ticket".to_owned(), timestamp_ms.to_string()),
            ("sdk-version".to_owned(), "2".to_owned()),
            ("passport-sdk-version".to_owned(), "5051452".to_owned()),
            (
                "x-vc-bdturing-sdk-version".to_owned(),
                "4.0.3.cn".to_owned(),
            ),
            ("x-xs-from-web".to_owned(), "0".to_owned()),
            (
                "Content-Type".to_owned(),
                "application/json; charset=utf-8".to_owned(),
            ),
            ("x-ss-stub".to_owned(), stub),
        ];
        if !profile.ttreq.is_empty() {
            headers.push(("Cookie".to_owned(),format!(
                "passport_csrf_token=; passport_csrf_token_default=; store-region={}; store-region-src={}; install_id={}; ttreq={}",
                profile.store_region,profile.store_region_src,profile.install_id,profile.ttreq)));
        }
        if !profile.store_region.is_empty() {
            headers.push(("x-tt-store-region".to_owned(), profile.store_region.clone()));
        }
        if !profile.store_region_src.is_empty() {
            headers.push((
                "x-tt-store-region-src".to_owned(),
                profile.store_region_src.clone(),
            ));
        }
        Ok(HttpRequest {
            method: "POST".to_owned(),
            url,
            headers,
            body: Some(body),
            signed: true,
        })
    }

    pub fn parse_danmaku_response(
        &self,
        status: u16,
        body: &[u8],
        options: &DanmakuResolvedOptions,
    ) -> Result<DanmakuPage, CoreError> {
        let series_id = options.series_id.as_str();
        let episode_id = options.episode_id.as_str();
        let duration_ms = options.duration_ms;
        let current_start_ms = options.start_ms;
        let page_size = options.page_size;
        if !(200..300).contains(&status) {
            return Err(CoreError::new(
                ErrorCode::HttpStatus,
                "catalog.danmaku.parse",
            ));
        }
        if body.len() > MAX_BODY {
            return Err(CoreError::new(
                ErrorCode::ResponseTooLarge,
                "catalog.danmaku.parse",
            ));
        }
        if !valid_id(series_id)
            || !valid_id(episode_id)
            || duration_ms <= 0
            || current_start_ms < 0
            || !(1..=MAX_PAGE_SIZE).contains(&page_size)
        {
            return Err(invalid("catalog.danmaku.parse_options"));
        }
        let root: Value =
            serde_json::from_slice(body).map_err(|_| protocol("catalog.danmaku.decode"))?;
        let code = wire_string(root.get("code"))?;
        if !code.is_empty() && code != "0" {
            return Err(protocol("catalog.danmaku.service_code"));
        }
        let data = match root.get("data") {
            None | Some(Value::Null) => None,
            Some(Value::Object(value)) => Some(value),
            _ => return Err(protocol("catalog.danmaku.data")),
        };
        let rows = match data.and_then(|value| value.get("data_list")) {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(rows)) if rows.len() <= MAX_ROWS => rows.as_slice(),
            Some(Value::Array(_)) => return Err(protocol("catalog.danmaku.rows_limit")),
            _ => return Err(protocol("catalog.danmaku.rows")),
        };
        let common = match data.and_then(|value| value.get("common_list_info")) {
            None | Some(Value::Null) => None,
            Some(Value::Object(value)) => Some(value),
            _ => return Err(protocol("catalog.danmaku.common_info")),
        };
        let service_cursor = match common.and_then(|value| value.get("cursor")) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(value)) => value.clone(),
            _ => return Err(protocol("catalog.danmaku.service_cursor")),
        };
        if service_cursor.len() > MAX_SERVICE_CURSOR {
            return Err(protocol("catalog.danmaku.service_cursor_limit"));
        }
        let has_more = match common.and_then(|value| value.get("has_more")) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            _ => return Err(protocol("catalog.danmaku.has_more")),
        };
        let next = data
            .and_then(|value| value.get("extra"))
            .and_then(|value| value.get("next_query_danmaku_list_time"))
            .and_then(|value| wire_i64(Some(value)).ok())
            .unwrap_or(-1);
        let mut start = 0;
        let mut end = 0;
        let mut total = 0;
        if !service_cursor.is_empty() {
            if let Ok(meta) = serde_json::from_str::<Value>(&service_cursor) {
                if meta.is_object() {
                    start = wire_i64(meta.get("start_offset_time"))
                        .ok()
                        .filter(|v| *v >= 0)
                        .unwrap_or(0);
                    end = wire_i64(meta.get("end_offset_time"))
                        .ok()
                        .filter(|v| *v >= 0)
                        .unwrap_or(0);
                    total = wire_i64(meta.get("danmaku_count"))
                        .ok()
                        .filter(|v| *v >= 0)
                        .unwrap_or(0);
                }
            }
        }
        let mut items = Vec::with_capacity(rows.len().min(page_size));
        for row in rows {
            // Go unmarshals each row into a struct: null rows are zero-valued,
            // but every non-null row must be a JSON object.
            let row = match row {
                Value::Null => continue,
                Value::Object(_) => row,
                _ => return Err(protocol("catalog.danmaku.row")),
            };
            let comment = match row.get("comment") {
                Some(Value::Object(value)) => value,
                None | Some(Value::Null) => continue,
                _ => return Err(protocol("catalog.danmaku.comment")),
            };
            // These fields are non-pointer Go structs. Missing/null values
            // retain their zero value, while present non-objects fail decoding.
            let common = match comment.get("common") {
                None | Some(Value::Null) => None,
                Some(Value::Object(value)) => Some(value),
                _ => return Err(protocol("catalog.danmaku.comment_common")),
            };
            let content = match common.and_then(|value| value.get("content")) {
                None | Some(Value::Null) => None,
                Some(Value::Object(value)) => Some(value),
                _ => return Err(protocol("catalog.danmaku.comment_content")),
            };
            let expand = match comment.get("expand") {
                None | Some(Value::Null) => None,
                Some(Value::Object(value)) => Some(value),
                _ => return Err(protocol("catalog.danmaku.comment_expand")),
            };
            let stat = match comment.get("stat") {
                None | Some(Value::Null) => None,
                Some(Value::Object(value)) => Some(value),
                _ => return Err(protocol("catalog.danmaku.comment_stat")),
            };
            // Validate the typed string before any row-level skip: Go's
            // initial json.Unmarshal rejects a wrong type even when offset is absent.
            let raw_text = match content.and_then(|value| value.get("text")) {
                None | Some(Value::Null) => None,
                Some(Value::String(value)) => Some(value),
                _ => return Err(protocol("catalog.danmaku.text_type")),
            };
            let offset = expand
                .and_then(|v| v.get("offset_time"))
                .and_then(|v| wire_i64(Some(v)).ok())
                .filter(|v| *v >= 0);
            let Some(offset_ms) = offset else {
                continue;
            };
            let text = raw_text.map_or_else(String::new, |value| {
                value.split_whitespace().collect::<Vec<_>>().join(" ")
            });
            if text.is_empty() {
                continue;
            }
            if text.len() > MAX_TEXT || text.chars().any(char::is_control) {
                // Skip a single malformed comment instead of discarding a valid page.
                continue;
            }
            // Go keeps comment_id as RawMessage and skips a row when its
            // string/number conversion fails; malformed IDs must not fail the page.
            let id = match wire_string(comment.get("comment_id")) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if id.len() > MAX_ID || id.chars().any(char::is_control) {
                continue;
            }
            let created = common
                .and_then(|v| v.get("create_timestamp"))
                .and_then(|v| wire_i64(Some(v)).ok())
                .filter(|v| *v > 0 && *v <= 253_402_300_799)
                .and_then(unix_to_go_time)
                .unwrap_or_default();
            let likes = stat
                .and_then(|v| v.get("digg_count"))
                .and_then(|v| wire_i64(Some(v)).ok())
                .filter(|v| *v > 0)
                .unwrap_or(0);
            let plus_ones = stat
                .and_then(|v| v.get("add_one_count"))
                .and_then(|v| wire_i64(Some(v)).ok())
                .filter(|v| *v > 0)
                .unwrap_or(0);
            items.push(Danmaku {
                id,
                text,
                offset_ms,
                created_at: created,
                likes,
                plus_ones,
            });
        }
        items.sort_by_key(|item| item.offset_ms);
        let mut page = DanmakuPage {
            items,
            cursor: String::new(),
            has_more: false,
            start_ms: start,
            end_ms: end,
            total,
        };
        if page.start_ms == 0 && page.end_ms == 0 {
            page.start_ms = current_start_ms;
        }
        if has_more && next > current_start_ms && next < duration_ms && !service_cursor.is_empty() {
            page.cursor = Self::encode_danmaku_cursor(&DanmakuCursor {
                version: 1,
                series_id: series_id.to_owned(),
                episode_id: episode_id.to_owned(),
                duration_ms,
                start_ms: next,
                service_cursor,
            })?;
            page.has_more = true;
        }
        Ok(page)
    }
}

pub fn verify_m3_danmaku(directory: &Path) -> Result<(), Box<dyn Error>> {
    let profile: DeviceProfile = serde_json::from_slice(&std::fs::read(
        directory.join("registered_device_profile.json"),
    )?)?;
    profile
        .validate()
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let protocol = V103CatalogProtocol::default();
    let series = "7100000000000101";
    let episode = "7200000000000201";
    let duration = 91_000;
    let base_options = DanmakuResolvedOptions {
        series_id: series.to_owned(),
        episode_id: episode.to_owned(),
        duration_ms: duration,
        start_ms: 0,
        page_size: DEFAULT_PAGE_SIZE,
        service_cursor: String::new(),
    };
    let response = std::fs::read(directory.join("danmaku_response.json"))?;
    let expected: Value =
        serde_json::from_slice(&std::fs::read(directory.join("danmaku_expected.json"))?)?;
    let page = protocol.parse_danmaku_response(200, &response, &base_options)?;
    if serde_json::to_value(page)? != expected {
        return Err("Danmaku Golden response mismatch".into());
    }

    let malformed_id_body = std::fs::read(directory.join("danmaku_malformed_id_response.json"))?;
    let malformed_id_expected: Value = serde_json::from_slice(&std::fs::read(
        directory.join("danmaku_malformed_id_expected.json"),
    )?)?;
    let malformed_id_page =
        protocol.parse_danmaku_response(200, &malformed_id_body, &base_options)?;
    if serde_json::to_value(malformed_id_page)? != malformed_id_expected {
        return Err(
            "Danmaku malformed comment ID was not skipped while retaining its valid adjacent row"
                .into(),
        );
    }

    let empty_body = std::fs::read(directory.join("danmaku_empty_response.json"))?;
    let empty_expected: Value = serde_json::from_slice(&std::fs::read(
        directory.join("danmaku_empty_expected.json"),
    )?)?;
    let empty_options = DanmakuResolvedOptions {
        start_ms: 30_000,
        ..base_options.clone()
    };
    let empty = protocol.parse_danmaku_response(200, &empty_body, &empty_options)?;
    if serde_json::to_value(empty)? != empty_expected {
        return Err("Danmaku empty-page Golden mismatch".into());
    }
    let bad = std::fs::read(directory.join("danmaku_service_error_response.json"))?;
    if protocol
        .parse_danmaku_response(200, &bad, &base_options)
        .is_ok()
    {
        return Err("Danmaku service error fixture was accepted".into());
    }
    for fixture in [
        "danmaku_malformed_scalar_row_response.json",
        "danmaku_malformed_text_response.json",
        "danmaku_malformed_common_response.json",
        "danmaku_malformed_content_response.json",
        "danmaku_malformed_expand_response.json",
        "danmaku_malformed_stat_response.json",
    ] {
        let malformed = std::fs::read(directory.join(fixture))?;
        if protocol
            .parse_danmaku_response(200, &malformed, &base_options)
            .is_ok()
        {
            return Err(std::io::Error::other(format!(
                "Danmaku malformed fixture {fixture} was accepted"
            ))
            .into());
        }
    }

    let request_options = DanmakuResolvedOptions {
        series_id: series.to_owned(),
        episode_id: episode.to_owned(),
        duration_ms: duration,
        start_ms: 30_000,
        page_size: DEFAULT_PAGE_SIZE,
        service_cursor: r#"{"end_offset_time":30000}"#.to_owned(),
    };
    let request = protocol.build_danmaku_request(&profile, &request_options, 1_796_292_672_000)?;
    let parsed = parse_absolute_url(&request.url)
        .ok_or_else(|| std::io::Error::other("Danmaku URL invalid"))?;
    let query = parse_query(&parsed.query);
    let request_body = request
        .body
        .as_deref()
        .ok_or_else(|| std::io::Error::other("Danmaku body absent"))?;
    let body: Value = serde_json::from_slice(request_body)?;
    if request.method != "POST"
        || parsed.path != format!("{PATH_PREFIX}{episode}{PATH_SUFFIX}")
        || !request.signed
        || query.get("_rticket").map(String::as_str) != Some("1796292672000")
        || query.contains_key("ts")
        || !query.contains_key("rom_version")
        || query.get("device_id").map(String::as_str) != Some(profile.device_id.as_str())
        || query.get("iid").map(String::as_str) != Some(profile.install_id.as_str())
        || header(&request.headers, "Accept") != Some("application/json")
        || header(&request.headers, "x-ss-stub").is_none()
        || body.get("group_id").and_then(Value::as_str) != Some(episode)
        || body.get("count").and_then(Value::as_u64) != Some(DEFAULT_PAGE_SIZE as u64)
        || body
            .get("business_param")
            .and_then(|v| v.get("book_id"))
            .and_then(Value::as_str)
            != Some(series)
        || body
            .get("business_param")
            .and_then(|v| v.get("start_offset_time"))
            .and_then(Value::as_i64)
            != Some(30_000)
    {
        return Err("Danmaku request contract mismatch".into());
    }

    let cursor = DanmakuCursor {
        version: 1,
        series_id: series.into(),
        episode_id: episode.into(),
        duration_ms: duration,
        start_ms: 30_000,
        service_cursor: r#"{"end_offset_time":30000}"#.into(),
    };
    let token = V103CatalogProtocol::encode_danmaku_cursor(&cursor)?;
    if V103CatalogProtocol::decode_danmaku_cursor(&token)?.as_ref() != Some(&cursor) {
        return Err("Danmaku cursor round-trip mismatch".into());
    }
    let resolved = protocol.resolve_danmaku_options(
        series,
        episode,
        duration,
        &DanmakuOptions {
            cursor: token.clone(),
            ..DanmakuOptions::default()
        },
    )?;
    if resolved.start_ms != 30_000
        || resolved.duration_ms != duration
        || resolved.service_cursor != cursor.service_cursor
        || resolved.page_size != DEFAULT_PAGE_SIZE
    {
        return Err("Danmaku continuation contract mismatch".into());
    }
    if protocol
        .resolve_danmaku_options(
            series,
            "7200000000000202",
            duration,
            &DanmakuOptions {
                cursor: token,
                ..DanmakuOptions::default()
            },
        )
        .is_ok()
    {
        return Err("Cross-episode Danmaku cursor was accepted".into());
    }
    if protocol
        .resolve_danmaku_options(
            series,
            episode,
            duration,
            &DanmakuOptions {
                cursor: "d1.invalid".into(),
                ..DanmakuOptions::default()
            },
        )
        .is_ok()
    {
        return Err("Malformed Danmaku cursor was accepted".into());
    }
    let mut huge = String::from(r#"{"code":0,"data":{"data_list":["#);
    for index in 0..=MAX_ROWS {
        if index > 0 {
            huge.push(',');
        }
        huge.push_str("{}");
    }
    huge.push_str("]}}");
    if protocol
        .parse_danmaku_response(200, huge.as_bytes(), &base_options)
        .is_ok()
    {
        return Err("Oversized Danmaku rows were accepted".into());
    }
    Ok(())
}

fn validate_cursor(cursor: &DanmakuCursor) -> Result<(), CoreError> {
    if cursor.version != 1
        || !valid_id(&cursor.series_id)
        || !valid_id(&cursor.episode_id)
        || cursor.duration_ms <= 0
        || cursor.start_ms <= 0
        || cursor.start_ms >= cursor.duration_ms
        || cursor.service_cursor.len() > MAX_SERVICE_CURSOR
    {
        return Err(invalid("catalog.danmaku.cursor_fields"));
    }
    Ok(())
}
fn valid_id(value: &str) -> bool {
    (4..=25).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b != b'0')
}
fn wire_string(value: Option<&Value>) -> Result<String, CoreError> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(Value::Number(value)) => Ok(value.to_string()),
        _ => Err(protocol("catalog.danmaku.wire_string")),
    }
}
fn wire_i64(value: Option<&Value>) -> Result<i64, CoreError> {
    let text = wire_string(value)?;
    if text.is_empty() {
        return Err(protocol("catalog.danmaku.wire_integer"));
    }
    text.parse::<i64>()
        .map_err(|_| protocol("catalog.danmaku.wire_integer"))
}
fn encode_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte == b' ' {
            output.push('+');
        } else if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            output.push(char::from(byte));
        } else {
            output.push('%');
            output.push(char::from(HEX[usize::from(byte >> 4)]));
            output.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    output
}
fn encode_b64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < bytes.len() {
        let a = bytes[i];
        let b = bytes.get(i + 1).copied();
        let c = bytes.get(i + 2).copied();
        out.push(char::from(A[usize::from(a >> 2)]));
        out.push(char::from(
            A[usize::from(((a & 3) << 4) | b.map_or(0, |v| v >> 4))],
        ));
        if let Some(b) = b {
            out.push(char::from(
                A[usize::from(((b & 15) << 2) | c.map_or(0, |v| v >> 6))],
            ));
        }
        if let Some(c) = c {
            out.push(char::from(A[usize::from(c & 63)]));
        }
        i += 3;
    }
    out
}
fn decode_b64url(input: &str) -> Option<Vec<u8>> {
    if input.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0_u32;
    let mut bits = 0_u8;
    for b in input.bytes() {
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
        if bits == 0 {
            acc = 0;
        } else {
            acc &= (1_u32 << bits) - 1;
        }
    }
    if acc != 0 || encode_b64url(&out) != input {
        return None;
    }
    Some(out)
}
fn parse_query(query: &str) -> std::collections::BTreeMap<String, String> {
    query
        .split('&')
        .filter_map(|v| v.split_once('='))
        .map(|(k, v)| (percent_decode(k), percent_decode(v)))
        .collect()
}
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((a << 4) | b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}
fn hex(v: u8) -> Option<u8> {
    match v {
        b'0'..=b'9' => Some(v - b'0'),
        b'a'..=b'f' => Some(v - b'a' + 10),
        b'A'..=b'F' => Some(v - b'A' + 10),
        _ => None,
    }
}
fn header<'a>(headers: &'a [(String, String)], key: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}
fn unix_to_go_time(seconds: i64) -> Option<GoTime> {
    if !(1..=253_402_300_799).contains(&seconds) {
        return None;
    }
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    if !(1..=9999).contains(&year) {
        return None;
    }
    GoTime::parse(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    ))
    .ok()
}
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month, day)
}
fn zero_i64(v: &i64) -> bool {
    *v == 0
}
fn zero_usize(v: &usize) -> bool {
    *v == 0
}
fn invalid(op: &str) -> CoreError {
    CoreError::new(ErrorCode::InvalidArgument, op)
}
fn protocol(op: &str) -> CoreError {
    CoreError::new(ErrorCode::Protocol, op)
}

#[cfg(test)]
mod post_m8_query_escape_regressions {
    use super::encode_component;

    #[test]
    fn query_component_matches_go_query_escape_for_reserved_bytes() {
        assert_eq!(encode_component("a b! *'()~"), "a+b%21+%2A%27%28%29~");
        assert_eq!(encode_component("中文"), "%E4%B8%AD%E6%96%87");
    }
}

#[cfg(test)]
mod origin_security_regressions {
    use super::{DanmakuResolvedOptions, V103CatalogProtocol};
    use core_model::{DeviceDescriptor, DeviceProfile, GoTime};

    fn registered_profile() -> Result<DeviceProfile, Box<dyn std::error::Error>> {
        Ok(DeviceProfile {
            schema_version: 1,
            device: DeviceDescriptor {
                brand: "Synthetic".to_owned(),
                model: "Model-X".to_owned(),
                os_version: "17".to_owned(),
                os_api: 35,
                build: "BUILD.123".to_owned(),
                rom_version: String::new(),
                resolution: "2400*1080".to_owned(),
                dpi: 420,
                channel: "demo".to_owned(),
            },
            cdid: "cdid-a".to_owned(),
            openudid: "openudid-a".to_owned(),
            clientudid: "clientudid-a".to_owned(),
            oaid: "oaid-a".to_owned(),
            request_id: "request-id-a".to_owned(),
            device_id: "7100000000000011".to_owned(),
            install_id: "7200000000000022".to_owned(),
            created_at: GoTime::parse("2026-01-01T00:00:00Z")?,
            registered_at: GoTime::parse("2026-01-01T00:00:00Z")?,
            ..DeviceProfile::default()
        })
    }

    #[test]
    fn build_danmaku_request_rejects_http_api_origin() -> Result<(), Box<dyn std::error::Error>> {
        let protocol = V103CatalogProtocol {
            api_origin: "http://api.example.invalid".to_owned(),
            ..V103CatalogProtocol::default()
        };
        let profile = registered_profile()?;
        let options = DanmakuResolvedOptions {
            series_id: "7100000000000101".to_owned(),
            episode_id: "7200000000000201".to_owned(),
            duration_ms: 10_000,
            start_ms: 0,
            page_size: 20,
            service_cursor: String::new(),
        };
        let error = protocol
            .build_danmaku_request(&profile, &options, 1_800_000_000_000)
            .err()
            .ok_or("HTTP api_origin must be rejected")?;
        assert_eq!(error.op(), "catalog.danmaku.api_origin");

        let https_protocol = V103CatalogProtocol {
            api_origin: "https://api.example.invalid".to_owned(),
            ..V103CatalogProtocol::default()
        };
        let request =
            https_protocol.build_danmaku_request(&profile, &options, 1_800_000_000_000)?;
        assert!(request.url.starts_with(
            "https://api.example.invalid/novel/commentapi/comment/list/7200000000000201/v1/?"
        ));
        Ok(())
    }
}

#[cfg(test)]
mod danmaku_page_size_regressions {
    use super::{DanmakuResolvedOptions, V103CatalogProtocol};
    use serde_json::json;

    #[test]
    fn oversized_page_is_bounded_by_max_rows_and_multiline_text_is_normalized()
    -> Result<(), Box<dyn std::error::Error>> {
        let rows = (0..91)
            .map(|index| {
                let text = if index == 0 {
                    "line one\nline two\tcontinued"
                } else {
                    "ordinary comment"
                };
                json!({
                    "comment": {
                        "comment_id": index + 1,
                        "common": {
                            "content": {"text": text},
                            "create_timestamp": 1_800_000_000
                        },
                        "expand": {"offset_time": index * 10},
                        "stat": {"digg_count": 0}
                    }
                })
            })
            .collect::<Vec<_>>();
        let body = serde_json::to_vec(&json!({
            "code": 0,
            "data": {"data_list": rows}
        }))?;
        let options = DanmakuResolvedOptions {
            series_id: "7100000000000101".to_owned(),
            episode_id: "7200000000000201".to_owned(),
            duration_ms: 2_000,
            start_ms: 0,
            page_size: 90,
            service_cursor: String::new(),
        };
        let page = V103CatalogProtocol::default().parse_danmaku_response(200, &body, &options)?;
        assert_eq!(page.items.len(), 91);
        assert_eq!(page.items[0].text, "line one line two continued");
        Ok(())
    }
}
