//! Fixture-driven M1-M8 compatibility verification.

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use core_ffi::verify::verify_m7;
use core_media::{
    BoxInfo, CencReader, DecryptRequest, MediaError, MediaLimits, decrypt_range, parse_box_tree,
};
use core_model::{
    CatalogItem, CatalogPage, CatalogSearchOptions, CoreConfig, DeviceDescriptor, DeviceProfile,
    ErrorCode, RegistrationResult,
};
use core_playback::{
    PlaybackCandidate, PlaybackIdentity, PlaybackOptions, PlaybackProfile, PlaybackProtocol,
    PlaybackRoute, PlaybackSigningMode, PlaybackStream, V103DeviceMetadata, V103PlaybackProfile,
    V103PlaybackProtocol, build_playback, parse_v103_playback_response,
};
use core_protocol::{
    V103CatalogProtocol,
    verify::{verify_m2, verify_m3},
};
use core_runtime::{PrefetchEnqueue, PrefetchRequest, Runtime, RuntimeLimits};
use rpc_http::{RangeError, parse_single_range};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn read_fixture<T: DeserializeOwned>(directory: &Path, name: &str) -> Result<T, Box<dyn Error>> {
    let path = directory.join(name);
    let contents = fs::read_to_string(&path)?;
    let parsed = serde_json::from_str(&contents)?;
    Ok(parsed)
}

fn check_round_trip<T>(
    directory: &Path,
    input_name: &str,
    expected_name: &str,
) -> Result<T, Box<dyn Error>>
where
    T: DeserializeOwned + Serialize,
{
    let input: T = read_fixture(directory, input_name)?;
    let actual = serde_json::to_value(&input)?;
    let expected: Value = read_fixture(directory, expected_name)?;
    if actual != expected {
        return Err(io::Error::other(format!(
            "fixture {input_name} did not round-trip to {expected_name}"
        ))
        .into());
    }
    Ok(input)
}

/// Reads checked-in fixtures and verifies public M1 serialization contracts.
pub fn verify_m1(directory: &Path) -> Result<(), Box<dyn Error>> {
    let profile: DeviceProfile = check_round_trip(
        directory,
        "device_profile.json",
        "device_profile_expected.json",
    )?;
    profile
        .validate()
        .map_err(|error| io::Error::other(error.to_string()))?;

    let null_profile: DeviceProfile = check_round_trip(
        directory,
        "device_profile_nulls.json",
        "device_profile_nulls_expected.json",
    )?;
    null_profile
        .validate()
        .map_err(|error| io::Error::other(error.to_string()))?;

    let descriptor: DeviceDescriptor = check_round_trip(
        directory,
        "device_descriptor.json",
        "device_descriptor_expected.json",
    )?;
    descriptor
        .validate()
        .map_err(|error| io::Error::other(error.to_string()))?;
    if descriptor.playback_rom_version() != "BUILD.123+release-keys" {
        return Err(io::Error::other("ROM compatibility derivation mismatch").into());
    }

    let _: CatalogItem = check_round_trip(
        directory,
        "catalog_item_empty_optionals.json",
        "catalog_item_empty_optionals_expected.json",
    )?;
    let _: CatalogPage = check_round_trip(
        directory,
        "catalog_page_empty.json",
        "catalog_page_empty_expected.json",
    )?;
    let _: CatalogPage = check_round_trip(
        directory,
        "catalog_page_time_fractions.json",
        "catalog_page_time_fractions_expected.json",
    )?;
    let _: CatalogPage = check_round_trip(
        directory,
        "catalog_page_null.json",
        "catalog_page_null_expected.json",
    )?;
    let _: CatalogPage = check_round_trip(
        directory,
        "catalog_page_missing_items.json",
        "catalog_page_missing_items_expected.json",
    )?;
    let _: CatalogSearchOptions = check_round_trip(
        directory,
        "catalog_search_options.json",
        "catalog_search_options_expected.json",
    )?;
    let _: RegistrationResult = check_round_trip(
        directory,
        "registration_result.json",
        "registration_result_expected.json",
    )?;

    let error_codes: Vec<ErrorCode> = read_fixture(directory, "error_codes.json")?;
    if error_codes.iter().map(ErrorCode::as_str).ne(ErrorCode::ALL) {
        return Err(io::Error::other("stable error-code vocabulary mismatch").into());
    }

    let expected_config: Value = read_fixture(directory, "default_config_expected.json")?;
    let resolved_config = CoreConfig::default()
        .resolve()
        .map_err(|error| io::Error::other(error.to_string()))?;
    if serde_json::to_value(resolved_config)? != expected_config {
        return Err(io::Error::other("zero-value resource defaults mismatch").into());
    }

    let invalid_config = CoreConfig {
        request_timeout_ms: -1,
        ..CoreConfig::default()
    };
    if invalid_config.resolve().is_ok() {
        return Err(io::Error::other("negative resource limit was accepted").into());
    }

    println!(
        "M1 verification passed: JSON fixtures, zero/null/omitempty, defaults and error codes."
    );
    Ok(())
}

#[derive(Clone, Default)]
struct M4SyntheticProfile {
    metadata: V103DeviceMetadata,
}

impl PlaybackProfile for M4SyntheticProfile {
    fn with_playback_identity(&self, identity: &PlaybackIdentity) -> Self {
        let mut next = self.clone();
        next.metadata.device_id = identity.device_id().to_owned();
        next.metadata.install_id = identity.install_id().to_owned();
        next.metadata.cdid = identity.cdid().to_owned();
        next.metadata.open_udid = identity.open_udid().to_owned();
        next.metadata.client_udid = identity.client_udid().to_owned();
        next.metadata.egdi = identity.egdi().to_owned();
        next
    }
}

impl V103PlaybackProfile for M4SyntheticProfile {
    fn v103_device_metadata(&self) -> &V103DeviceMetadata {
        &self.metadata
    }
}

fn verify_v103_request_contract() -> Result<(), Box<dyn Error>> {
    let profile = M4SyntheticProfile {
        metadata: V103DeviceMetadata {
            device_id: "synthetic-device".to_owned(),
            install_id: "synthetic-install".to_owned(),
            cdid: "synthetic-cdid".to_owned(),
            open_udid: "synthetic-open".to_owned(),
            client_udid: "synthetic-client".to_owned(),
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
            ..V103DeviceMetadata::default()
        },
    };
    let protocol = V103PlaybackProtocol::new();
    if protocol.max_route_attempts(PlaybackRoute::VideoTab, &profile) != 2
        || protocol.max_route_attempts(PlaybackRoute::SingleV5, &profile) != 2
        || protocol.max_route_attempts(PlaybackRoute::DynamicV5, &profile) != 1
        || protocol.max_route_attempts(PlaybackRoute::NoSceneMultiV5, &profile) != 1
        || protocol.max_route_attempts(PlaybackRoute::Legacy, &profile) != 0
    {
        return Err(io::Error::other("V103 route attempts differ from the Go baseline").into());
    }

    let now = 1_800_000_000_000;
    let video_tab = protocol.build_playback_request(
        PlaybackRoute::VideoTab,
        "episode-m4-001",
        1,
        &profile,
        now,
    )?;
    if video_tab.method != "GET"
        || video_tab.signing != PlaybackSigningMode::V5
        || !video_tab.body.is_empty()
        || video_tab.signing_body_override != Some(Vec::new())
        || !video_tab.url.contains("api5-normal-sinfonlineb")
    {
        return Err(io::Error::other("V103 video_tab request contract mismatch").into());
    }

    let dynamic = protocol.build_playback_request(
        PlaybackRoute::DynamicV5,
        "episode-m4-001",
        1,
        &profile,
        now,
    )?;
    if dynamic.method != "POST"
        || dynamic.signing != PlaybackSigningMode::V5
        || !dynamic
            .url
            .contains("/novel/player/multi_video_model/player/v1/")
        || dynamic.body.is_empty()
        || dynamic.headers.get("Content-Encoding").map(String::as_str) != Some("gzip")
    {
        return Err(io::Error::other("V103 Dynamic request contract mismatch").into());
    }
    Ok(())
}

/// Verifies Dynamic/DASH parsing, protected-stream association and secret boundaries.
pub fn verify_m4(directory: &Path) -> Result<(), Box<dyn Error>> {
    verify_v103_request_contract()?;
    let null_body = fs::read(directory.join("playback_json_nulls.json"))?;
    let null_expected: Value = read_fixture(directory, "playback_json_nulls_expected.json")?;
    let null_candidate: PlaybackCandidate = serde_json::from_slice(&null_body)?;
    if serde_json::to_value(&null_candidate)? != null_expected {
        return Err(io::Error::other("Go playback DTO null/omitempty contract mismatch").into());
    }
    let stream_null_body = fs::read(directory.join("playback_stream_json_nulls.json"))?;
    let stream_null_expected: Value =
        read_fixture(directory, "playback_stream_json_nulls_expected.json")?;
    let stream_null: PlaybackStream = serde_json::from_slice(&stream_null_body)?;
    if serde_json::to_value(&stream_null)? != stream_null_expected {
        return Err(
            io::Error::other("Go playback stream null/omitempty DTO contract mismatch").into(),
        );
    }

    let body = fs::read(directory.join("dynamic_dash_response.json"))?;
    let expected: Value = read_fixture(directory, "dynamic_dash_expected.json")?;
    let candidate = parse_v103_playback_response(&body, "episode-m4-001")
        .map_err(|error| io::Error::other(error.to_string()))?;
    if serde_json::to_value(&candidate)? != expected {
        return Err(io::Error::other("Dynamic/DASH candidate differs from golden fixture").into());
    }
    if candidate.streams.len() != 1 || !candidate.streams[0].protected || !candidate.streams[0].dash
    {
        return Err(io::Error::other(
            "Dynamic/DASH fixture did not retain its protected representation",
        )
        .into());
    }
    let playback = build_playback(candidate, "episode-m4-001", 1_800_000_000)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let selection = playback
        .select(&PlaybackOptions::default())
        .map_err(|error| io::Error::other(error.to_string()))?;
    let derived = selection
        .derive_content_key()
        .map_err(|error| io::Error::other(error.to_string()))?;
    let expected_key: Value = read_fixture(directory, "spade_expected.json")?;
    if serde_json::json!({"hex": derived.hex(), "version": derived.version()}) != expected_key {
        return Err(io::Error::other("synthetic Spade key derivation mismatch").into());
    }
    let serialized = serde_json::to_string(&playback)?;
    let debug = format!("{playback:?}");
    if serialized.contains("mb0T+lqz")
        || debug.contains("mb0T+lqz")
        || serialized.contains("0123456789abcdef")
        || debug.contains("0123456789abcdef")
    {
        return Err(io::Error::other(
            "DRM material escaped a serialization or diagnostic boundary",
        )
        .into());
    }

    println!(
        "M4 verification passed: candidate/stream null DTO contracts, Dynamic/DASH, per-stream Spade key and redaction fixtures."
    );
    Ok(())
}

fn decode_hex(value: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    if value.len() % 2 != 0 {
        return Err(io::Error::other("hex fixture has odd length").into());
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|p| {
            let hi = (p[0] as char)
                .to_digit(16)
                .ok_or_else(|| io::Error::other("bad hex"))?;
            let lo = (p[1] as char)
                .to_digit(16)
                .ok_or_else(|| io::Error::other("bad hex"))?;
            Ok(((hi << 4) | lo) as u8)
        })
        .collect()
}
fn box_kind_name(kind: &[u8; 4]) -> Result<&str, Box<dyn Error>> {
    Ok(std::str::from_utf8(kind)?)
}
fn collect_box_kinds(boxes: &[BoxInfo], all: &mut Vec<String>) -> Result<(), Box<dyn Error>> {
    for b in boxes {
        all.push(box_kind_name(&b.kind)?.to_owned());
        collect_box_kinds(&b.children, all)?;
    }
    Ok(())
}
const M5_SAMPLE_REQUIRED_RANGES: [(u64, u64); 7] = [
    (0, 143),
    (0, 1),
    (1, 15),
    (15, 17),
    (16, 48),
    (31, 143),
    (7, 51),
];

const M5_EIGHT_BYTE_IV_REQUIRED_RANGES: [(u64, u64); 7] = [
    (0, 108),
    (3, 18),
    (15, 17),
    (16, 48),
    (29, 77),
    (91, 108),
    (7, 42),
];

fn require_m5_ranges(
    fixture: &Value,
    sample_len: usize,
    expected: &[(u64, u64)],
    label: &str,
) -> Result<Vec<(u64, u64)>, Box<dyn Error>> {
    let rows = fixture["test_ranges"]
        .as_array()
        .ok_or_else(|| io::Error::other(format!("{label} test_ranges must be an array")))?;
    if rows.is_empty() || rows.len() != expected.len() {
        return Err(io::Error::other(format!("{label} range coverage is incomplete")).into());
    }
    let sample_len = u64::try_from(sample_len)
        .map_err(|_| io::Error::other(format!("{label} sample length overflow")))?;
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        let start = row["start"]
            .as_u64()
            .ok_or_else(|| io::Error::other(format!("{label} range start missing")))?;
        let finish = row["end"]
            .as_u64()
            .ok_or_else(|| io::Error::other(format!("{label} range end missing")))?;
        if start >= finish || finish > sample_len {
            return Err(io::Error::other(format!("{label} range outside sample")).into());
        }
        parsed.push((start, finish));
    }
    if parsed.as_slice() != expected {
        return Err(io::Error::other(format!("{label} range coverage contract mismatch")).into());
    }
    if !parsed.contains(&(0, sample_len)) {
        return Err(io::Error::other(format!("{label} full-sample range is missing")).into());
    }
    if !parsed.iter().any(|(start, _)| *start % 16 != 0) {
        return Err(io::Error::other(format!("{label} non-aligned range is missing")).into());
    }
    if !parsed
        .iter()
        .any(|(start, finish)| *start / 16 != (*finish - 1) / 16)
    {
        return Err(
            io::Error::other(format!("{label} AES-block-crossing range is missing")).into(),
        );
    }
    Ok(parsed)
}

pub fn verify_m5(directory: &Path) -> Result<(), Box<dyn Error>> {
    let sample: Value = read_fixture(directory, "encrypted_sample.json")?;
    let key: [u8; 16] = decode_hex(
        sample["key_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing key"))?,
    )?
    .try_into()
    .map_err(|_| io::Error::other("AES key must be 16 bytes"))?;
    let iv = decode_hex(
        sample["iv_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing IV"))?,
    )?;
    let plain = decode_hex(
        sample["plaintext_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing plaintext"))?,
    )?;
    let encrypted = decode_hex(
        sample["ciphertext_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing ciphertext"))?,
    )?;
    let source = decode_hex(
        sample["source_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing source"))?,
    )?;
    let offset = sample["source_offset"]
        .as_u64()
        .ok_or_else(|| io::Error::other("missing source offset"))?;
    let prefix_len = sample["source_prefix_hex"]
        .as_str()
        .ok_or_else(|| io::Error::other("missing prefix"))?
        .len()
        / 2;
    let suffix_len = sample["source_suffix_hex"]
        .as_str()
        .ok_or_else(|| io::Error::other("missing suffix"))?
        .len()
        / 2;
    let expected_len = offset
        .checked_add(encrypted.len() as u64)
        .and_then(|n| n.checked_add(suffix_len as u64))
        .ok_or_else(|| io::Error::other("source length overflow"))?;
    let at = usize::try_from(offset)
        .map_err(|_| io::Error::other("offset does not fit this platform"))?;
    let end = at
        .checked_add(encrypted.len())
        .ok_or_else(|| io::Error::other("range overflow"))?;
    if plain.is_empty()
        || encrypted.is_empty()
        || source.is_empty()
        || plain.len() != encrypted.len()
        || offset != prefix_len as u64
        || source.len() as u64 != expected_len
        || source.get(at..end) != Some(encrypted.as_slice())
    {
        return Err(io::Error::other("synthetic encrypted sample layout mismatch").into());
    }
    let ranges = require_m5_ranges(
        &sample,
        plain.len(),
        &M5_SAMPLE_REQUIRED_RANGES,
        "16-byte-IV",
    )?;
    for (start, finish) in ranges {
        let a = usize::try_from(start).map_err(|_| io::Error::other("range start overflow"))?;
        let b = usize::try_from(finish).map_err(|_| io::Error::other("range end overflow"))?;
        let mut source_reader = Cursor::new(source.clone());
        let mut actual = Vec::new();
        let count = decrypt_range(
            &mut source_reader,
            &mut actual,
            &key,
            &iv,
            DecryptRequest {
                source_offset: offset,
                sample_len: plain.len() as u64,
                range: start..finish,
                chunk_size: 17,
            },
        )?;
        if count != finish - start || actual != plain[a..b] {
            return Err(io::Error::other("AES-CTR byte range mismatch").into());
        }
        let mut seek_reader = CencReader::new(
            Cursor::new(source.clone()),
            &key,
            &iv,
            offset,
            plain.len() as u64,
            19,
        )?;
        seek_reader.seek(SeekFrom::Start(start))?;
        let mut random = vec![0u8; b - a];
        seek_reader.read_exact(&mut random)?;
        if random != plain[a..b] {
            return Err(io::Error::other("random-seek plaintext mismatch").into());
        }
    }
    // Independently generated 8-byte CENC IV oracle. The expected ciphertext was
    // produced outside this Rust implementation using AES-128-CTR with IV || 0^64.
    let eight: Value = read_fixture(directory, "cenc_8byte_iv.json")?;
    let key8: [u8; 16] = decode_hex(
        eight["key_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing 8-byte-IV key"))?,
    )?
    .try_into()
    .map_err(|_| io::Error::other("8-byte-IV AES key must be 16 bytes"))?;
    let iv8 = decode_hex(
        eight["iv_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing 8-byte CENC IV"))?,
    )?;
    if iv8.len() != 8 {
        return Err(io::Error::other("8-byte-IV oracle must contain exactly 8 IV bytes").into());
    }
    let plain8 = decode_hex(
        eight["plaintext_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing 8-byte-IV plaintext"))?,
    )?;
    let encrypted8 = decode_hex(
        eight["ciphertext_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing 8-byte-IV ciphertext"))?,
    )?;
    let source8 = decode_hex(
        eight["source_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing 8-byte-IV source"))?,
    )?;
    let prefix8 = decode_hex(
        eight["source_prefix_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing 8-byte-IV prefix"))?,
    )?;
    let suffix8 = decode_hex(
        eight["source_suffix_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing 8-byte-IV suffix"))?,
    )?;
    let offset8 = eight["source_offset"]
        .as_u64()
        .ok_or_else(|| io::Error::other("missing 8-byte-IV source offset"))?;
    let expected_source_len8 = offset8
        .checked_add(encrypted8.len() as u64)
        .and_then(|n| n.checked_add(suffix8.len() as u64))
        .ok_or_else(|| io::Error::other("8-byte-IV source length overflow"))?;
    let start8 = usize::try_from(offset8)
        .map_err(|_| io::Error::other("8-byte-IV source offset does not fit platform"))?;
    let end8 = start8
        .checked_add(encrypted8.len())
        .ok_or_else(|| io::Error::other("8-byte-IV source range overflow"))?;
    if plain8.is_empty()
        || encrypted8.is_empty()
        || source8.is_empty()
        || plain8.len() != encrypted8.len()
        || offset8 != prefix8.len() as u64
        || source8.len() as u64 != expected_source_len8
        || source8.get(..start8) != Some(prefix8.as_slice())
        || source8.get(start8..end8) != Some(encrypted8.as_slice())
        || source8.get(end8..) != Some(suffix8.as_slice())
    {
        return Err(io::Error::other("8-byte-IV synthetic vector layout mismatch").into());
    }
    let ranges8 = require_m5_ranges(
        &eight,
        plain8.len(),
        &M5_EIGHT_BYTE_IV_REQUIRED_RANGES,
        "8-byte-IV",
    )?;
    for (start, finish) in ranges8 {
        let a = usize::try_from(start)
            .map_err(|_| io::Error::other("8-byte-IV range start overflow"))?;
        let b = usize::try_from(finish)
            .map_err(|_| io::Error::other("8-byte-IV range end overflow"))?;
        let mut range_source = Cursor::new(source8.clone());
        let mut actual = Vec::new();
        let count = decrypt_range(
            &mut range_source,
            &mut actual,
            &key8,
            &iv8,
            DecryptRequest {
                source_offset: offset8,
                sample_len: plain8.len() as u64,
                range: start..finish,
                chunk_size: 13,
            },
        )?;
        if count != finish - start || actual != plain8[a..b] {
            return Err(io::Error::other("8-byte-IV AES-CTR byte-range mismatch").into());
        }
        let mut seek_reader = CencReader::new(
            Cursor::new(source8.clone()),
            &key8,
            &iv8,
            offset8,
            plain8.len() as u64,
            11,
        )?;
        seek_reader.seek(SeekFrom::Start(start))?;
        let mut random = vec![0u8; b - a];
        seek_reader.read_exact(&mut random)?;
        if random != plain8[a..b] {
            return Err(io::Error::other("8-byte-IV random-seek plaintext mismatch").into());
        }
    }

    let boxes = decode_hex(
        sample["boxes_hex"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing boxes"))?,
    )?;
    if boxes.is_empty() {
        return Err(io::Error::other("MP4 box fixture must not be empty").into());
    }
    let tree = parse_box_tree(&boxes, &MediaLimits::default())?;
    if tree.is_empty() {
        return Err(io::Error::other("MP4 box parser produced an empty tree").into());
    }
    let expected_top: Vec<String> = serde_json::from_value(sample["expected_top_level"].clone())?;
    if expected_top.len() < 2
        || !["ftyp", "moov"]
            .iter()
            .all(|required| expected_top.iter().any(|kind| kind.as_str() == *required))
    {
        return Err(io::Error::other("MP4 expected top-level assertions are incomplete").into());
    }
    let got_top: Vec<String> = tree
        .iter()
        .map(|b| box_kind_name(&b.kind).map(str::to_owned))
        .collect::<Result<_, _>>()?;
    if got_top != expected_top {
        return Err(io::Error::other("MP4 top-level box sequence mismatch").into());
    }
    let mut all = Vec::new();
    collect_box_kinds(&tree, &mut all)?;
    let expected_nested: Vec<String> = serde_json::from_value(sample["expected_nested"].clone())?;
    if expected_nested.len() < 4
        || !["mvhd", "trak", "mdia", "hdlr"].iter().all(|required| {
            expected_nested
                .iter()
                .any(|kind| kind.as_str() == *required)
        })
    {
        return Err(io::Error::other("MP4 expected nested assertions are incomplete").into());
    }
    if expected_nested.iter().any(|kind| !all.contains(kind)) {
        return Err(io::Error::other("nested MP4 FourCC not parsed").into());
    }
    for field in ["invalid_box_size_hex", "truncated_extended_size_hex"] {
        let invalid = decode_hex(
            sample[field]
                .as_str()
                .ok_or_else(|| io::Error::other("malformed-box fixture missing"))?,
        )?;
        if !matches!(
            parse_box_tree(&invalid, &MediaLimits::default()),
            Err(MediaError::InvalidBox(_))
        ) {
            return Err(io::Error::other("malformed MP4 box was accepted").into());
        }
    }
    println!(
        "M5 verification passed: bounded MP4 boxes, independent AES-CTR vector, byte ranges, random seek and malformed-box rejection."
    );
    Ok(())
}
/// Verifies M6 bounded runtime lifecycle, cache, prefetch, SeriesBatch budget
/// inheritance and strict single-range parsing against synthetic fixtures.
pub fn verify_m6(directory: &Path) -> Result<(), Box<dyn Error>> {
    let limits_fixture: Value = read_fixture(directory, "runtime_limits.json")?;
    let limits = RuntimeLimits::default();
    if limits_fixture["max_concurrent_operations"].as_u64()
        != Some(limits.max_concurrent_operations as u64)
        || limits_fixture["max_cache_entries"].as_u64() != Some(limits.max_cache_entries as u64)
        || limits_fixture["max_cache_bytes"].as_u64() != Some(limits.max_cache_bytes as u64)
        || limits_fixture["cache_ttl_ms"].as_u64() != Some(limits.cache_ttl.as_millis() as u64)
        || limits_fixture["max_prefetch_items"].as_u64() != Some(limits.max_prefetch_items as u64)
        || limits_fixture["max_prefetch_bytes"].as_u64() != Some(limits.max_prefetch_bytes)
        || limits_fixture["request_budget"].as_u64() != Some(8)
    {
        return Err(
            io::Error::other("M6 runtime defaults differ from the synthetic fixture").into(),
        );
    }

    let runtime = Runtime::new(limits, 8)?;
    let lease = runtime.begin_operation()?;
    let context = lease.context();
    if runtime.active_operations() != 1 {
        return Err(io::Error::other("M6 operation lease was not registered").into());
    }
    runtime.cancel_all();
    if !context.is_cancelled() {
        return Err(io::Error::other("M6 cancellation did not reach the operation context").into());
    }
    drop(lease);
    if runtime.active_operations() != 0 {
        return Err(io::Error::other("M6 operation lease did not release its slot").into());
    }

    runtime.cache_insert("synthetic-catalog-page".to_owned(), b"fixture".to_vec())?;
    if runtime.cache_get("synthetic-catalog-page") != Some(b"fixture".to_vec()) {
        return Err(io::Error::other("M6 bounded cache readback mismatch").into());
    }
    let queued = runtime.enqueue_prefetch(PrefetchRequest {
        key: "synthetic-next-window".to_owned(),
        estimated_bytes: 4096,
        priority: 1,
    })?;
    if queued != PrefetchEnqueue::Queued
        || runtime.enqueue_prefetch(PrefetchRequest {
            key: "synthetic-next-window".to_owned(),
            estimated_bytes: 4096,
            priority: 1,
        })? != PrefetchEnqueue::AlreadyOutstanding
    {
        return Err(io::Error::other("M6 prefetch deduplication mismatch").into());
    }
    let next = runtime
        .take_next_prefetch()
        .ok_or_else(|| io::Error::other("M6 prefetch item was not scheduled"))?;
    if next.request().key != "synthetic-next-window"
        || !runtime.complete_prefetch(&next.request().key)
    {
        return Err(io::Error::other("M6 prefetch completion mismatch").into());
    }

    // PM-CATALOG-017 remains a KEEP. This protocol-level plan tracker is a
    // finite budget primitive; the real preflight/chunk/API-backup/legacy-fallback
    // orchestration is exercised by core-runtime's SeriesBatch Fake-RoundTripper
    // integration tests, not by manually replaying synthetic phase labels here.
    let protocol = V103CatalogProtocol::default();
    let ids = vec!["7100000000000201".to_owned(), "7100000000000202".to_owned()];
    let plan = protocol.resolve_series_batch_plan(&ids, 0)?;
    let mut batch_budget = plan.request_budget_tracker()?;
    if batch_budget.limit() != 10 {
        return Err(io::Error::other("PM-CATALOG-017 default budget mismatch").into());
    }
    for _ in 0..10 {
        batch_budget.try_consume_request()?;
    }
    if batch_budget.remaining() != 0 || batch_budget.try_consume_request().is_ok() {
        return Err(
            io::Error::other("PM-CATALOG-017 total request budget was reset or exceeded").into(),
        );
    }

    let ranges: Value = read_fixture(directory, "range_cases.json")?;
    let rows = ranges
        .as_array()
        .ok_or_else(|| io::Error::other("M6 range fixture must be an array"))?;
    if rows.is_empty() {
        return Err(io::Error::other("M6 range fixture must not be empty").into());
    }
    for row in rows {
        let header = row["header"]
            .as_str()
            .ok_or_else(|| io::Error::other("M6 range fixture header is missing"))?;
        let size = row["size"]
            .as_u64()
            .ok_or_else(|| io::Error::other("M6 range fixture size is missing"))?;
        let actual = parse_single_range(Some(header), size);
        if let Some(expected_error) = row["error"].as_str() {
            let matches = matches!(
                (actual, expected_error),
                (Err(RangeError::Malformed), "malformed")
                    | (Err(RangeError::Unsatisfiable), "unsatisfiable")
            );
            if !matches {
                return Err(io::Error::other("M6 invalid Range fixture mismatch").into());
            }
            continue;
        }
        let expected_start = row["start"]
            .as_u64()
            .ok_or_else(|| io::Error::other("M6 expected range start is missing"))?;
        let expected_end = row["end_inclusive"]
            .as_u64()
            .ok_or_else(|| io::Error::other("M6 expected range end is missing"))?;
        let actual_range = actual
            .map_err(|_| io::Error::other("M6 valid Range fixture was rejected"))?
            .ok_or_else(|| io::Error::other("M6 Range parser returned no range"))?;
        if actual_range.start != expected_start || actual_range.end_inclusive != expected_end {
            return Err(io::Error::other("M6 byte Range fixture result mismatch").into());
        }
    }

    println!(
        "M6 verification passed: bounded lifecycle/cache/prefetch, SeriesBatch plan budget primitive and HTTP byte-range fixtures."
    );
    Ok(())
}

fn collect_m8_fixture_files(
    directory: &Path,
    files: &mut Vec<PathBuf>,
    total_bytes: &mut u64,
) -> Result<(), Box<dyn Error>> {
    for result in fs::read_dir(directory)? {
        let entry = result?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_symlink() {
            return Err(io::Error::other("M8 fixture corpus must not contain symlinks").into());
        }
        if file_type.is_dir() {
            collect_m8_fixture_files(&path, files, total_bytes)?;
        } else if file_type.is_file() {
            let size = entry.metadata()?.len();
            if size > 1_048_576 {
                return Err(io::Error::other("M8 fixture exceeds the 1 MiB per-file limit").into());
            }
            *total_bytes = (*total_bytes)
                .checked_add(size)
                .ok_or_else(|| io::Error::other("M8 fixture corpus size overflow"))?;
            if *total_bytes > 8 * 1024 * 1024 {
                return Err(
                    io::Error::other("M8 fixture corpus exceeds the 8 MiB total limit").into(),
                );
            }
            files.push(path);
        } else {
            return Err(io::Error::other("M8 fixture corpus contains a non-file entry").into());
        }
    }
    Ok(())
}

fn fixture_http_port_is_valid(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

fn fixture_http_authority_is_reserved(authority: &str) -> bool {
    if authority.is_empty()
        || authority
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return false;
    }

    let host_port = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) if !userinfo.is_empty() && !userinfo.contains('@') => host_port,
        Some(_) => return false,
        None => authority,
    };
    if host_port.is_empty() {
        return false;
    }

    if let Some(bracketed) = host_port.strip_prefix('[') {
        let Some(close) = bracketed.find(']') else {
            return false;
        };
        let Ok(address) = bracketed[..close].parse::<std::net::IpAddr>() else {
            return false;
        };
        if !matches!(address, std::net::IpAddr::V6(_)) || !address.is_loopback() {
            return false;
        }
        let suffix = &bracketed[close + 1..];
        return suffix.is_empty()
            || suffix
                .strip_prefix(':')
                .is_some_and(fixture_http_port_is_valid);
    }

    if host_port.contains('[') || host_port.contains(']') {
        return false;
    }
    let (host, port) = match host_port.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (host_port, None),
    };
    if port.is_some_and(|port| !fixture_http_port_is_valid(port)) || host.is_empty() {
        return false;
    }

    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return address.is_loopback();
    }

    let valid_dns_name = host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric())
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric())
        });
    if !valid_dns_name {
        return false;
    }

    host == "localhost"
        || host == "example"
        || host.ends_with(".example")
        || host == "test"
        || host.ends_with(".test")
        || host == "example.com"
        || host.ends_with(".example.com")
        || host == "example.net"
        || host.ends_with(".example.net")
        || host == "example.org"
        || host.ends_with(".example.org")
        || host == "invalid"
        || host.ends_with(".invalid")
}

fn fixture_url_text_is_reserved(content: &str) -> bool {
    // JSON may escape URL slashes as \\/. Normalize only for scanning; fixture
    // bytes and their Git-blob identities remain unchanged.
    let normalized = content.replace("\\/", "/");
    let bytes = normalized.as_bytes();
    let mut cursor = 0;

    while cursor + 4 <= bytes.len() {
        let is_https = bytes
            .get(cursor..cursor + 5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"https"));
        let is_http = bytes
            .get(cursor..cursor + 4)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"http"));
        if !is_https && !is_http {
            cursor += 1;
            continue;
        }

        let scheme_len = if is_https { 5 } else { 4 };
        let colon = cursor + scheme_len;
        if bytes.get(colon) != Some(&b':') {
            cursor += scheme_len;
            continue;
        }
        // An HTTP(S)-like scheme with malformed separators is not safe text.
        if bytes.get(colon + 1) != Some(&b'/') || bytes.get(colon + 2) != Some(&b'/') {
            return false;
        }

        let authority_start = colon + 3;
        let mut end = authority_start;
        let mut inside_ipv6_literal = false;
        while end < bytes.len() {
            let byte = bytes[end];
            if end == authority_start && byte == b'[' {
                inside_ipv6_literal = true;
            } else if byte == b']' {
                if inside_ipv6_literal {
                    inside_ipv6_literal = false;
                } else {
                    break;
                }
            } else if byte.is_ascii_whitespace()
                || matches!(
                    byte,
                    b'/' | b'?'
                        | b'#'
                        | b'"'
                        | b'\''
                        | 0x60
                        | b'<'
                        | b'>'
                        | b'('
                        | b')'
                        | b'{'
                        | b'}'
                        | b','
                        | b';'
                )
            {
                break;
            }
            end += 1;
        }

        let authority = &normalized[authority_start..end];
        if !fixture_http_authority_is_reserved(authority) {
            return false;
        }
        cursor = end.max(authority_start + 1);
    }
    true
}

fn decode_json_escapes_for_url_scan(content: &str) -> (String, bool) {
    let chars: Vec<char> = content.chars().collect();
    let mut decoded = String::with_capacity(content.len());
    let mut malformed_escape = false;
    let mut cursor = 0;

    while cursor < chars.len() {
        if chars[cursor] != '\\' {
            decoded.push(chars[cursor]);
            cursor += 1;
            continue;
        }
        if cursor + 1 >= chars.len() {
            malformed_escape = true;
            decoded.push('\\');
            cursor += 1;
            continue;
        }

        match chars[cursor + 1] {
            '"' => {
                decoded.push('"');
                cursor += 2;
            }
            '\\' => {
                decoded.push('\\');
                cursor += 2;
            }
            '/' => {
                decoded.push('/');
                cursor += 2;
            }
            'b' => {
                decoded.push('\u{0008}');
                cursor += 2;
            }
            'f' => {
                decoded.push('\u{000C}');
                cursor += 2;
            }
            'n' => {
                decoded.push('\n');
                cursor += 2;
            }
            'r' => {
                decoded.push('\r');
                cursor += 2;
            }
            't' => {
                decoded.push('\t');
                cursor += 2;
            }
            'u' => {
                if cursor + 5 >= chars.len() {
                    malformed_escape = true;
                    decoded.extend(chars[cursor..].iter());
                    break;
                }
                let digits: String = chars[cursor + 2..cursor + 6].iter().collect();
                match u16::from_str_radix(&digits, 16) {
                    Ok(code_unit) if !(0xD800..=0xDFFF).contains(&code_unit) => {
                        if let Some(character) = char::from_u32(u32::from(code_unit)) {
                            decoded.push(character);
                        } else {
                            malformed_escape = true;
                            decoded.extend(chars[cursor..cursor + 6].iter());
                        }
                        cursor += 6;
                    }
                    Ok(high) if (0xD800..=0xDBFF).contains(&high) => {
                        let low_digits = if cursor + 11 < chars.len()
                            && chars[cursor + 6] == '\\'
                            && chars[cursor + 7] == 'u'
                        {
                            Some(chars[cursor + 8..cursor + 12].iter().collect::<String>())
                        } else {
                            None
                        };
                        if let Some(low_digits) = low_digits {
                            if let Ok(low) = u16::from_str_radix(&low_digits, 16) {
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let scalar = 0x1_0000
                                        + ((u32::from(high) - 0xD800) << 10)
                                        + (u32::from(low) - 0xDC00);
                                    if let Some(character) = char::from_u32(scalar) {
                                        decoded.push(character);
                                        cursor += 12;
                                        continue;
                                    }
                                }
                            }
                        }
                        malformed_escape = true;
                        decoded.extend(chars[cursor..cursor + 6].iter());
                        cursor += 6;
                    }
                    Ok(_) => {
                        malformed_escape = true;
                        decoded.extend(chars[cursor..cursor + 6].iter());
                        cursor += 6;
                    }
                    Err(_) => {
                        malformed_escape = true;
                        decoded.extend(chars[cursor..cursor + 6].iter());
                        cursor += 6;
                    }
                }
            }
            escaped => {
                malformed_escape = true;
                decoded.push('\\');
                decoded.push(escaped);
                cursor += 2;
            }
        }
    }

    (decoded, malformed_escape)
}

const MAX_NESTED_JSON_SCAN_DEPTH: usize = 8;
const MAX_NESTED_JSON_SCAN_BYTES: usize = 1_048_576;

fn fixture_json_value_urls_are_reserved(value: &Value, remaining_depth: usize) -> bool {
    match value {
        Value::String(text) => fixture_json_text_urls_are_reserved(text, remaining_depth),
        Value::Array(items) => items
            .iter()
            .all(|item| fixture_json_value_urls_are_reserved(item, remaining_depth)),
        Value::Object(fields) => fields.iter().all(|(key, value)| {
            fixture_json_text_urls_are_reserved(key, remaining_depth)
                && fixture_json_value_urls_are_reserved(value, remaining_depth)
        }),
        _ => true,
    }
}

fn fixture_json_text_urls_are_reserved(content: &str, remaining_depth: usize) -> bool {
    // verify-m8 already caps every fixture file at 1 MiB. Keep the same bound
    // here so nested JSON strings cannot amplify parser/scanner work.
    if content.len() > MAX_NESTED_JSON_SCAN_BYTES || !fixture_url_text_is_reserved(content) {
        return false;
    }

    // Decode one JSON-escape layer in every text value, not only the outer file.
    // This catches escaped scheme letters and delimiters without changing bytes.
    let (decoded, malformed_escape) = decode_json_escapes_for_url_scan(content);
    if !fixture_url_text_is_reserved(&decoded) {
        return false;
    }
    if malformed_escape {
        let lower = decoded.to_ascii_lowercase();
        // A malformed escape adjacent to URL-like text is ambiguous: fail closed.
        if lower.contains("http")
            || lower.contains("ttps")
            || lower.contains("ttp")
            || lower.contains("://")
        {
            return false;
        }
    }

    // A fixture string may itself contain a serialized JSON document. Parse at
    // most eight nested documents, scanning every decoded key and value. If the
    // depth bound is exhausted while another JSON value is present, fail closed.
    let parsed = match serde_json::from_str::<Value>(content) {
        Ok(value) => Some(value),
        Err(_) if decoded != content => serde_json::from_str::<Value>(&decoded).ok(),
        Err(_) => None,
    };
    if let Some(value) = parsed {
        if remaining_depth == 0 {
            return false;
        }
        return fixture_json_value_urls_are_reserved(&value, remaining_depth - 1);
    }

    // Invalid JSON-looking text with escapes is ambiguous and must not become
    // a way to hide a further encoded URL layer.
    let trimmed = content.trim_start();
    !((trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"'))
        && content.contains('\\'))
}

fn fixture_urls_are_reserved(content: &str) -> bool {
    fixture_json_text_urls_are_reserved(content, MAX_NESTED_JSON_SCAN_DEPTH)
}

fn fixture_contains_pem_private_key_header(lower: &str) -> bool {
    const BEGIN_MARKER: &str = "-----begin ";
    const MAX_LABEL_LENGTH: usize = 64;
    let mut cursor = 0;

    while cursor < lower.len() {
        let Some(relative_start) = lower[cursor..].find(BEGIN_MARKER) else {
            break;
        };
        let label_start = cursor + relative_start + BEGIN_MARKER.len();
        let label_end = lower[label_start..]
            .find("-----")
            .map(|relative_end| label_start + relative_end)
            .unwrap_or(lower.len());

        if label_end.saturating_sub(label_start) <= MAX_LABEL_LENGTH {
            let label = lower[label_start..label_end]
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if matches!(
                label.as_str(),
                "private key"
                    | "encrypted private key"
                    | "rsa private key"
                    | "ec private key"
                    | "dsa private key"
                    | "openssh private key"
            ) {
                return true;
            }
        }

        if label_end == lower.len() {
            break;
        }
        cursor = label_end + 5;
    }
    false
}

fn fixture_text_has_obvious_secret_marker(content: &str) -> bool {
    let lower = content.to_ascii_lowercase();
    fixture_contains_pem_private_key_header(&lower)
        || lower.contains("authorization: bearer ")
        || lower.contains("github_pat_")
        || lower.contains("ghp_")
        || content.contains("AKIA")
}

fn fixture_json_value_has_obvious_secret_marker(value: &Value, remaining_depth: usize) -> bool {
    match value {
        Value::String(text) => fixture_json_text_has_obvious_secret_marker(text, remaining_depth),
        Value::Array(items) => items
            .iter()
            .any(|item| fixture_json_value_has_obvious_secret_marker(item, remaining_depth)),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            fixture_json_text_has_obvious_secret_marker(key, remaining_depth)
                || fixture_json_value_has_obvious_secret_marker(value, remaining_depth)
        }),
        _ => false,
    }
}

fn fixture_json_text_has_obvious_secret_marker(content: &str, remaining_depth: usize) -> bool {
    // Match the fixture verifier's existing 1 MiB per-file bound. Oversized
    // nested text is rejected rather than silently omitted from the secret scan.
    if content.len() > MAX_NESTED_JSON_SCAN_BYTES || fixture_text_has_obvious_secret_marker(content)
    {
        return true;
    }

    let (decoded, malformed_escape) = decode_json_escapes_for_url_scan(content);
    if fixture_text_has_obvious_secret_marker(&decoded) {
        return true;
    }
    if malformed_escape {
        let lower = content.to_ascii_lowercase();
        if lower.contains("\\u002d")
            && (lower.contains("private key")
                || lower.contains("rsa private")
                || lower.contains("ec private")
                || lower.contains("dsa private")
                || lower.contains("openssh private"))
        {
            return true;
        }
    }

    // Inspect JSON embedded in string values and keys with the same depth bound
    // as URL scanning. At the bound, reject an unexamined JSON document.
    let parsed = match serde_json::from_str::<Value>(content) {
        Ok(value) => Some(value),
        Err(_) if decoded != content => serde_json::from_str::<Value>(&decoded).ok(),
        Err(_) => None,
    };
    if let Some(value) = parsed {
        if remaining_depth == 0 {
            return true;
        }
        return fixture_json_value_has_obvious_secret_marker(&value, remaining_depth - 1);
    }
    false
}

fn fixture_has_obvious_secret_marker(content: &str) -> bool {
    fixture_json_text_has_obvious_secret_marker(content, MAX_NESTED_JSON_SCAN_DEPTH)
}

fn verify_m8(directory: &Path) -> Result<(), Box<dyn Error>> {
    if directory.file_name().and_then(|name| name.to_str()) != Some("m8") {
        return Err(io::Error::other("verify-m8 expects the fixtures/m8 directory").into());
    }
    let fixture_root = directory
        .parent()
        .ok_or_else(|| io::Error::other("M8 fixture parent directory is missing"))?;
    let repo_root = fixture_root
        .parent()
        .ok_or_else(|| io::Error::other("M8 repository root is missing"))?;
    let manifest: Value = read_fixture(directory, "fixture_manifest.json")?;
    if manifest["schema_version"].as_u64() != Some(2)
        || manifest["manifest_kind"].as_str() != Some("synthetic-fixture-corpus")
        || manifest["base_commit_sha"].as_str() != Some("5bf7a6325001b95307760f2cfc32022947fa1570")
    {
        return Err(io::Error::other("M8 fixture manifest schema/base identity mismatch").into());
    }
    let entries = manifest["entries"]
        .as_array()
        .ok_or_else(|| io::Error::other("M8 fixture manifest entries are missing"))?;
    if manifest["file_count"].as_u64() != Some(entries.len() as u64) || entries.is_empty() {
        return Err(io::Error::other("M8 fixture manifest file count mismatch").into());
    }
    let source_map = &manifest["source_map"];
    let supplements = source_map["m8_authored_supplements"]
        .as_array()
        .ok_or_else(|| io::Error::other("M8 provenance source map is missing"))?;
    let required_supplements = [
        "m1/PROVENANCE.md",
        "m2/PROVENANCE.md",
        "m3/PROVENANCE.md",
        "m7/PROVENANCE.md",
    ];
    if source_map["base_revision"].as_str() != Some("5bf7a6325001b95307760f2cfc32022947fa1570")
        || source_map["inherited_entry_count"].as_u64() != Some(116)
        || source_map["mapping_limit"].as_str().is_none()
        || supplements.len() != required_supplements.len()
        || entries.len() != 116 + supplements.len()
    {
        return Err(
            io::Error::other("M8 provenance source-map counts or base identity mismatch").into(),
        );
    }
    let mut mapped_supplements = BTreeSet::new();
    for (path, supplement) in required_supplements.iter().zip(supplements.iter()) {
        if supplement["path"].as_str() != Some(*path)
            || supplement["origin_revision"].as_str()
                != Some("1a2876b276c724b79175cd80b82055d9e4f52c24")
            || supplement["origin_class"].as_str() != Some("m8_authored_supplement")
            || supplement["present_at_base"].as_bool() != Some(false)
            || !mapped_supplements.insert((*path).to_owned())
        {
            return Err(io::Error::other("M8 provenance supplement origin map mismatch").into());
        }
        let entry_exists = entries.iter().any(|entry| {
            entry["path"].as_str() == Some(*path)
                && entry["kind"].as_str() == Some("provenance_document")
        });
        if !entry_exists {
            return Err(
                io::Error::other("M8 provenance supplement is missing from the manifest").into(),
            );
        }
    }
    if source_map["mapping_limit"]
        .as_str()
        .is_some_and(|limit| !limit.contains("not independent proof"))
    {
        return Err(io::Error::other("M8 provenance source-map limitation was weakened").into());
    }
    let mut expected = BTreeSet::<String>::new();
    for entry in entries {
        let path = entry["path"]
            .as_str()
            .ok_or_else(|| io::Error::other("M8 fixture manifest path is missing"))?;
        let milestone_dir = path.split('/').next().unwrap_or_default();
        if !matches!(
            milestone_dir,
            "m1" | "m2" | "m3" | "m4" | "m5" | "m6" | "m7"
        ) || path.starts_with('/')
            || path.contains("..")
            || path.contains('\\')
        {
            return Err(io::Error::other("M8 fixture manifest contains an unsafe path").into());
        }
        let expected_provenance = format!("{milestone_dir}/PROVENANCE.md");
        if entry["provenance_document"].as_str() != Some(expected_provenance.as_str()) {
            return Err(io::Error::other("M8 fixture manifest provenance link mismatch").into());
        }
        let is_provenance =
            path.ends_with("/PROVENANCE.md") || path == "m7/fixture_provenance.json";
        let expected_kind = if is_provenance {
            "provenance_document"
        } else {
            "synthetic_fixture"
        };
        if entry["kind"].as_str() != Some(expected_kind) {
            return Err(io::Error::other("M8 fixture manifest origin class mismatch").into());
        }
        if !expected.insert(path.to_owned()) {
            return Err(io::Error::other("M8 fixture manifest contains a duplicate path").into());
        }
    }
    let mut files = Vec::new();
    let mut total_bytes = 0_u64;
    for milestone in 1..=7 {
        let root = fixture_root.join(format!("m{milestone}"));
        if !root.is_dir() {
            return Err(io::Error::other("M8 fixture corpus is missing an M1-M7 directory").into());
        }
        collect_m8_fixture_files(&root, &mut files, &mut total_bytes)?;
    }
    files.sort();
    let mut actual_paths = BTreeSet::new();
    for path in &files {
        let relative = path
            .strip_prefix(fixture_root)?
            .to_string_lossy()
            .replace('\\', "/");
        let bytes = fs::read(path)?;
        actual_paths.insert(relative.clone());
        let content = std::str::from_utf8(&bytes)?;
        if fixture_has_obvious_secret_marker(content) {
            return Err(io::Error::other(format!(
                "M8 fixture contains an obvious credential/private-key marker: {relative}"
            ))
            .into());
        }
        if !fixture_urls_are_reserved(content) {
            return Err(io::Error::other(format!(
                "M8 fixture contains a non-reserved HTTP(S) URL: {relative}"
            ))
            .into());
        }
    }
    let expected_paths = expected;
    if actual_paths != expected_paths {
        return Err(
            io::Error::other("M8 fixture corpus path set differs from the manifest").into(),
        );
    }
    for provenance in [
        "m1/PROVENANCE.md",
        "m2/PROVENANCE.md",
        "m3/PROVENANCE.md",
        "m4/PROVENANCE.md",
        "m5/PROVENANCE.md",
        "m6/PROVENANCE.md",
        "m7/PROVENANCE.md",
        "m7/fixture_provenance.json",
    ] {
        let text = fs::read_to_string(fixture_root.join(provenance))?;
        if !text.to_ascii_lowercase().contains("synthetic") {
            return Err(io::Error::other(format!(
                "M8 provenance record does not state the synthetic boundary: {provenance}"
            ))
            .into());
        }
    }
    let cookie_fixture: Value = read_fixture(directory, "guest_cookie_cases.json")?;
    if cookie_fixture["schema_version"].as_u64() != Some(1)
        || cookie_fixture["fixture_kind"].as_str() != Some("synthetic-guest-cookie-contract")
        || cookie_fixture["max_value_bytes"].as_u64() != Some(4096)
    {
        return Err(io::Error::other("M8 guest-cookie fixture contract mismatch").into());
    }
    let allowlist = cookie_fixture["allowlist"]
        .as_array()
        .ok_or_else(|| io::Error::other("M8 guest-cookie allowlist is missing"))?;
    let expected_allowlist = ["ttreq", "store-region", "store-region-src"];
    if allowlist.len() != expected_allowlist.len()
        || !expected_allowlist.iter().all(|expected| {
            allowlist
                .iter()
                .any(|actual| actual.as_str() == Some(*expected))
        })
    {
        return Err(io::Error::other("M8 guest-cookie allowlist changed").into());
    }
    let cookie_cases = cookie_fixture["cases"]
        .as_array()
        .ok_or_else(|| io::Error::other("M8 guest-cookie cases are missing"))?;
    for required in [
        "mixed_case_allowlisted_names",
        "empty_values_preserve_existing",
        "oversized_values_preserve_existing",
        "control_characters_preserve_existing",
        "semicolon_parsed_value_rejected_by_validator",
        "non_allowlisted_cookie_ignored",
        "quoted_set_cookie_value_is_unquoted",
        "quoted_inner_whitespace_is_preserved",
        "unquoted_leading_value_whitespace_is_preserved",
        "unquoted_trailing_pair_whitespace_is_trimmed",
        "set_cookie_attributes_are_not_part_of_value",
        "invalid_cookie_octets_preserve_existing",
    ] {
        if !cookie_cases
            .iter()
            .any(|case| case["id"].as_str() == Some(required))
        {
            return Err(io::Error::other(format!(
                "M8 guest-cookie fixture missing case {required}"
            ))
            .into());
        }
    }
    let gradle =
        fs::read_to_string(repo_root.join("bindings/android/beixiaoguo-core/build.gradle.kts"))?;
    let build_script = fs::read_to_string(repo_root.join("bindings/android/build-aar.sh"))?;
    let android_docs = fs::read_to_string(repo_root.join("bindings/android/README.md"))?;
    let smoke_gradle =
        fs::read_to_string(repo_root.join("bindings/android/release-aar-smoke/build.gradle.kts"))?;
    if !gradle.contains("minSdk = 24")
        || gradle.contains("minSdk = 23")
        || !smoke_gradle.contains("minSdk = 24")
        || smoke_gradle.contains("minSdk = 23")
        || !build_script.contains("aarch64-linux-android24-clang")
        || !build_script.contains("x86_64-linux-android24-clang")
        || !android_docs.contains("minSdk = 24")
        || !android_docs.contains("arm64-v8a")
        || !android_docs.contains("x86_64")
    {
        return Err(
            io::Error::other("M8 Android minimum SDK/linker/package contract mismatch").into(),
        );
    }
    verify_m1(&fixture_root.join("m1"))?;
    verify_m2(&fixture_root.join("m2"))?;
    verify_m3(&fixture_root.join("m3"))?;
    verify_m4(&fixture_root.join("m4"))?;
    verify_m5(&fixture_root.join("m5"))?;
    verify_m6(&fixture_root.join("m6"))?;
    verify_m7(&fixture_root.join("m7"))?;
    println!(
        "M8 verification passed: M1-M7 semantic verifiers, {} manifest-listed fixture files, provenance/secret/URL scan, guest-cookie cases and Android API-24 package contract. Source-rights release gate remains separate.",
        entries.len()
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let m1_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m1");
    let m2_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m2");
    let m3_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m3");
    let m4_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m4");
    let m5_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m5");
    let m6_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m6");
    let m7_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m7");
    let m8_directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m8");

    match arguments.as_slice() {
        [command] if command == "verify-m1" => verify_m1(&m1_directory),
        [command, directory] if command == "verify-m1" => verify_m1(Path::new(directory)),
        [command] if command == "verify-m2" => verify_m2(&m2_directory),
        [command, directory] if command == "verify-m2" => verify_m2(Path::new(directory)),
        [command] if command == "verify-m3" => verify_m3(&m3_directory),
        [command, directory] if command == "verify-m3" => verify_m3(Path::new(directory)),
        [command] if command == "verify-m4" => verify_m4(&m4_directory),
        [command, directory] if command == "verify-m4" => verify_m4(Path::new(directory)),
        [command] if command == "verify-m5" => verify_m5(&m5_directory),
        [command] if command == "verify-m6" => verify_m6(&m6_directory),
        [command, directory] if command == "verify-m5" => verify_m5(Path::new(directory)),
        [command, directory] if command == "verify-m6" => verify_m6(Path::new(directory)),
        [command] if command == "verify-m7" => verify_m7(&m7_directory),
        [command, directory] if command == "verify-m7" => verify_m7(Path::new(directory)),
        [command] if command == "verify-m8" => verify_m8(&m8_directory),
        [command, directory] if command == "verify-m8" => verify_m8(Path::new(directory)),
        _ => Err(io::Error::other(
            "usage: parity-cli verify-m1|verify-m2|verify-m3|verify-m4|verify-m5|verify-m6|verify-m7|verify-m8 [fixture-directory]",
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_NESTED_JSON_SCAN_DEPTH, fixture_has_obvious_secret_marker, fixture_urls_are_reserved,
        verify_m1, verify_m2, verify_m3, verify_m4, verify_m5, verify_m6, verify_m7, verify_m8,
    };
    use std::path::PathBuf;

    #[test]
    fn m8_fixture_url_guard_rejects_hidden_or_malformed_external_urls() {
        for content in [
            "HTTPS://outside.example.net.evil/path",
            r#"{"url":"https:\/\/outside.example.net.evil/path"}"#,
            "(https://outside.example.net.evil/path)",
            "https:/outside.example.net.evil/path",
            "https://outside.example.net.evil:99999/path",
            "https://outside.example.net.evil:not-a-port/path",
            "https://",
        ] {
            assert!(
                !fixture_urls_are_reserved(content),
                "non-reserved or malformed URL unexpectedly passed: {content}"
            );
        }
    }

    #[test]
    fn m8_fixture_url_guard_scans_nested_json_strings_and_keys()
    -> Result<(), Box<dyn std::error::Error>> {
        let external_value =
            r#"{"payload":"{\"url\":\"\\u0068ttps://outside.example.net.evil/path\"}"}"#;
        assert!(!fixture_urls_are_reserved(external_value));

        let external_key =
            r#"{"payload":"{\"\\u0068ttps://outside.example.net.evil/path\":\"synthetic\"}"}"#;
        assert!(!fixture_urls_are_reserved(external_key));

        let reserved_value =
            r#"{"payload":"{\"url\":\"\\u0068ttps://api.example.invalid/path\"}"}"#;
        assert!(fixture_urls_are_reserved(reserved_value));

        let mut over_depth = r#"{"url":"\\u0068ttps://outside.example.net.evil/path"}"#.to_owned();
        for _ in 0..=MAX_NESTED_JSON_SCAN_DEPTH {
            over_depth = serde_json::to_string(&over_depth)?;
        }
        assert!(!fixture_urls_are_reserved(&over_depth));
        Ok(())
    }

    #[test]
    fn m8_fixture_url_guard_accepts_reserved_hosts_and_loopback_addresses() {
        let content = [
            "HTTPS://api.example.invalid/path",
            r#"{"url":"https:\/\/api.example.test/path"}"#,
            "(https://service.example.com/path)",
            "http://sub.example.net:8080/path",
            "https://example.org/",
            "http://localhost:8080/",
            "http://127.0.0.1:80/",
            "http://127.255.255.254/",
            "http://[::1]:8080/path",
        ]
        .join(" ");
        assert!(fixture_urls_are_reserved(&content));
    }

    #[test]
    fn m8_fixture_url_guard_rejects_json_unicode_escaped_external_urls() {
        for content in [
            r#"{"url":"\u0068ttps://outside.example.net.evil/path"}"#,
            r#"{"url":"https\u003a//outside.example.net.evil/path"}"#,
            r#"{"nested":[{"url":"\u0068ttps\u003a//outside.example.net.evil/path"}]}"#,
            r#"{"url":"https\u003x//outside.example.net.evil/path"}"#,
            r#"{"url":"\u0068ttps://outside.example.net.evil/path"#,
        ] {
            assert!(
                !fixture_urls_are_reserved(content),
                "Unicode-escaped or ambiguous external URL unexpectedly passed: {content}"
            );
        }
    }

    #[test]
    fn m8_fixture_url_guard_accepts_unicode_escaped_reserved_hosts() {
        for content in [
            r#"{"url":"\u0068ttps://api.example.invalid/path"}"#,
            r#"{"url":"https\u003a//api.example.test/path"}"#,
            r#"{"nested":[{"url":"\u0068ttps\u003a//localhost/path"}]}"#,
        ] {
            assert!(
                fixture_urls_are_reserved(content),
                "Unicode-escaped reserved URL was unexpectedly rejected: {content}"
            );
        }
    }

    #[test]
    fn m8_secret_guard_detects_common_pem_private_key_labels() {
        for header in [
            "-----BEGIN PRIVATE KEY-----",
            "-----BEGIN ENCRYPTED PRIVATE KEY-----",
            "-----BEGIN RSA PRIVATE KEY-----",
            "-----BEGIN EC PRIVATE KEY-----",
            "-----BEGIN DSA PRIVATE KEY-----",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "-----begin rsa private key-----",
        ] {
            assert!(
                fixture_has_obvious_secret_marker(&format!("{header}\nsynthetic payload\n")),
                "private-key armor header was not detected: {header}"
            );
        }
    }

    #[test]
    fn m8_secret_guard_detects_unicode_escaped_pem_labels_in_json()
    -> Result<(), Box<dyn std::error::Error>> {
        for label in [
            "PRIVATE KEY",
            "ENCRYPTED PRIVATE KEY",
            "RSA PRIVATE KEY",
            "EC PRIVATE KEY",
            "DSA PRIVATE KEY",
            "OPENSSH PRIVATE KEY",
        ] {
            let header = format!("-----BEGIN {label}-----");
            let escaped_header = header.replace('-', r"\u002d");
            let fixture = format!(r#"{{"key":"{escaped_header}\nsynthetic-marker-only"}}"#);
            assert!(
                fixture_has_obvious_secret_marker(&fixture),
                "JSON-escaped private-key label was not detected: {label}"
            );

            let nested_fixture = serde_json::to_string(&fixture)?;
            assert!(
                fixture_has_obvious_secret_marker(&nested_fixture),
                "nested JSON-escaped private-key label was not detected: {label}"
            );

            let key_fixture = format!(r#"{{"{escaped_header}":"synthetic-marker-only"}}"#);
            assert!(
                fixture_has_obvious_secret_marker(&key_fixture),
                "JSON-escaped private-key object key was not detected: {label}"
            );
        }

        for label in ["PUBLIC KEY", "CERTIFICATE"] {
            let header = format!("-----BEGIN {label}-----");
            let escaped_header = header.replace('-', r"\u002d");
            let fixture = format!(r#"{{"key":"{escaped_header}\\nsynthetic-control"}}"#);
            assert!(
                !fixture_has_obvious_secret_marker(&fixture),
                "escaped non-private PEM control was unexpectedly rejected: {label}"
            );
        }
        Ok(())
    }

    #[test]
    fn m8_secret_guard_does_not_reject_public_key_or_certificate_controls() {
        for control in [
            "-----BEGIN PUBLIC KEY-----\nsynthetic public key\n-----END PUBLIC KEY-----",
            "-----BEGIN CERTIFICATE-----\nsynthetic certificate\n-----END CERTIFICATE-----",
            "documentation mentions a private key without PEM armor",
        ] {
            assert!(
                !fixture_has_obvious_secret_marker(control),
                "non-private-key control was unexpectedly rejected: {control}"
            );
        }
    }

    #[test]
    fn m8_secret_guard_preserves_existing_credential_marker_checks() {
        for marker in [
            "Authorization: Bearer synthetic-token",
            "github_pat_synthetic-token",
            "ghp_synthetic-token",
            "AKIA1234567890123456",
        ] {
            assert!(
                fixture_has_obvious_secret_marker(marker),
                "existing credential marker was not detected: {marker}"
            );
        }
    }

    #[test]
    fn verifies_checked_in_m8_global_fixture_manifest() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m8");
        let result = verify_m8(&directory);
        assert!(result.is_ok(), "M8 verification failed: {result:?}");
    }

    #[test]
    fn verifies_checked_in_m1_golden_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m1");
        let result = verify_m1(&directory);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn verifies_checked_in_m2_signing_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m2");
        let result = verify_m2(&directory);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn verifies_checked_in_m3_search_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m3");
        let result = verify_m3(&directory);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn m5_range_verifier_rejects_empty_missing_and_undersized_coverage() {
        use super::{M5_SAMPLE_REQUIRED_RANGES, require_m5_ranges};
        use serde_json::json;

        let complete = json!({
            "test_ranges": M5_SAMPLE_REQUIRED_RANGES
                .iter()
                .map(|(start, finish)| json!({"start": start, "end": finish}))
                .collect::<Vec<_>>()
        });
        assert!(require_m5_ranges(&complete, 143, &M5_SAMPLE_REQUIRED_RANGES, "test").is_ok());

        let empty = json!({"test_ranges": []});
        let missing = json!({});
        let undersized = json!({"test_ranges": [{"start": 0, "end": 143}]});
        for (label, fixture) in [
            ("empty", empty),
            ("missing", missing),
            ("undersized", undersized),
        ] {
            let result = require_m5_ranges(&fixture, 143, &M5_SAMPLE_REQUIRED_RANGES, label);
            assert!(
                result.is_err(),
                "{label} range coverage unexpectedly passed"
            );
        }
    }

    #[test]
    fn verifies_checked_in_m5_media_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m5");
        let result = verify_m5(&directory);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn verifies_checked_in_m6_runtime_and_range_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m6");
        let result = verify_m6(&directory);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn verifies_checked_in_m4_dynamic_dash_and_drm_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m4");
        let result = verify_m4(&directory);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn verifies_checked_in_m7_abi_and_update_manifest_fixtures() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m7");
        let result = verify_m7(&directory);
        assert!(result.is_ok(), "{result:?}");
    }
}
