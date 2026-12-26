//! Endpoint-scoped MiniReel Passport bootstrap for V103 playback identity.
//!
//! The caller supplies a cryptographically secure entropy source. No catalog
//! profile is read or mutated, and all HTTP work uses the resolver's bounded
//! exchange callback. TT-data and Gorgon are wire-compatibility primitives.

use crate::{
    CancellationToken, PlaybackError, PlaybackIdentity, PlaybackIdentityError,
    PlaybackIdentityProvider, PlaybackRequest, PlaybackResponse, PlaybackSigningMode,
    V103PlaybackProfile,
};
use aes::Aes128;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use md5::{Digest, Md5};
use serde_json::{Value, json};
use sha2::Sha512;
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use zeroize::{Zeroize, Zeroizing};

const REGISTER_ORIGIN: &str = "https://log5-applog-lq.fqnovel.com";
const ACTIVATE_ORIGIN: &str = "https://log5-applog-lf.fqnovel.com";
const REGISTER_PATH: &str = "/service/2/device_register/";
const ACTIVATE_PATH: &str = "/service/2/app_alert_check/";
const APP_VERSION_CODE: u32 = 74332;
const APP_VERSION_NAME: &str = "7.4.3.32";
const APP_PACKAGE: &str = "com.phoenix.read";
const APP_NAME: &str = "phoenix";
const APP_DISPLAY_NAME: &str = "红果免费短剧";
const ACTIVATION_TIMEOUT_MS: u64 = 4_000;
const MAX_PLAINTEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_COMPRESSED_BYTES: usize = 15 * 1024 * 1024;
const MAX_ENVELOPE_BYTES: usize = 16 * 1024 * 1024;
const TT_MAGIC: [u8; 6] = [0x74, 0x63, 0x05, 0x10, 0, 0];

type DerivedTtKey = (Zeroizing<Vec<u8>>, Zeroizing<Vec<u8>>);
const TT_SALT_HEX: &str = "4dd4c2e6b83162090e52b3c7a6733ba41cb2462b829ab58a196b39db57177524f49baf7f08e8d68d26a72e37c1a95a2f1f05a51892aef2949732b62a38aadd58";

type CbcEncryptor = cbc::Encryptor<Aes128>;
type CbcDecryptor = cbc::Decryptor<Aes128>;

/// Supplies cryptographically secure bytes. The Core deliberately has no
/// weak random fallback; hosts must bind this to their platform CSPRNG.
pub trait PassportEntropy: Send + Sync {
    fn fill_bytes(&self, output: &mut [u8]) -> Result<(), PlaybackIdentityError>;
}

/// Native operating-system entropy source. There is deliberately no weak fallback.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemPassportEntropy;

#[cfg(not(target_arch = "wasm32"))]
impl PassportEntropy for SystemPassportEntropy {
    fn fill_bytes(&self, output: &mut [u8]) -> Result<(), PlaybackIdentityError> {
        getrandom::getrandom(output).map_err(|_| PlaybackIdentityError::RefreshFailed)
    }
}

/// Concrete opt-in MiniReel Passport provider. It is not automatically
/// activated for custom protocol or transport configurations.
pub struct PassportMiniReelIdentityProvider<E: PassportEntropy> {
    entropy: E,
}

#[cfg(not(target_arch = "wasm32"))]
impl PassportMiniReelIdentityProvider<SystemPassportEntropy> {
    /// Creates the production provider backed by the operating system CSPRNG.
    pub fn system() -> Self {
        Self::new(SystemPassportEntropy)
    }
}

impl<E: PassportEntropy> PassportMiniReelIdentityProvider<E> {
    pub fn new(entropy: E) -> Self {
        Self { entropy }
    }

    fn refresh<P: V103PlaybackProfile>(
        &self,
        profile: &P,
        now_unix_millis: u64,
        cancellation: &CancellationToken,
        exchange: &mut dyn FnMut(PlaybackRequest) -> Result<PlaybackResponse, PlaybackError>,
    ) -> Result<PlaybackIdentity, PlaybackIdentityError> {
        if now_unix_millis == 0 || now_unix_millis > i64::MAX as u64 {
            return Err(PlaybackIdentityError::InvalidArgument);
        }
        if cancellation.is_cancelled() {
            return Err(PlaybackIdentityError::Canceled);
        }
        let metadata = profile.v103_device_metadata();
        validate_metadata(metadata)?;

        // A fresh anonymous profile consumes 72 bytes; a registration then
        // gets an independent 32-byte session seed and 16-bit request nonce.
        let mut random = Zeroizing::new([0u8; 106]);
        self.entropy.fill_bytes(&mut random[..])?;
        let ids = EphemeralIds::new(&random[..72])?;
        let seed = &random[72..104];
        let nonce = u16::from_le_bytes([random[104], random[105]]);
        let request = build_registration_request(metadata, &ids, now_unix_millis, seed, nonce)?;
        let response = exchange(request).map_err(map_exchange_error)?;
        if !(200..300).contains(&response.status_code) {
            return Err(PlaybackIdentityError::HttpStatus(response.status_code));
        }
        let registered = parse_registration_response(&response.body)?;
        let identity = PlaybackIdentity::new(
            &registered.device_id,
            &registered.install_id,
            &ids.cdid,
            &ids.open_udid,
            &ids.client_udid,
            &registered.egdi,
        )?;

        // Activation is best effort, except cancellation and exhaustion of
        // the operation-wide request budget, which must remain terminal.
        if cancellation.is_cancelled() {
            return Err(PlaybackIdentityError::Canceled);
        }
        let activation = build_activation_request(metadata, &registered, now_unix_millis)?;
        match exchange(activation) {
            Ok(_) => {}
            Err(PlaybackError::Canceled) => return Err(PlaybackIdentityError::Canceled),
            Err(PlaybackError::RequestBudgetExceeded) => {
                return Err(PlaybackIdentityError::RequestBudgetExceeded);
            }
            Err(_) => {}
        }
        Ok(identity)
    }
}

impl<P, E> PlaybackIdentityProvider<P> for PassportMiniReelIdentityProvider<E>
where
    P: V103PlaybackProfile,
    E: PassportEntropy,
{
    fn refresh_playback_identity(
        &self,
        profile: &P,
        now_unix_millis: u64,
        cancellation: &CancellationToken,
        exchange: &mut dyn FnMut(PlaybackRequest) -> Result<PlaybackResponse, PlaybackError>,
    ) -> Result<PlaybackIdentity, PlaybackIdentityError> {
        self.refresh(profile, now_unix_millis, cancellation, exchange)
    }
}

#[derive(Clone)]
struct EphemeralIds {
    cdid: String,
    open_udid: String,
    client_udid: String,
}

impl Drop for EphemeralIds {
    fn drop(&mut self) {
        self.cdid.zeroize();
        self.open_udid.zeroize();
        self.client_udid.zeroize();
    }
}

impl EphemeralIds {
    fn new(raw: &[u8]) -> Result<Self, PlaybackIdentityError> {
        if raw.len() != 72 {
            return Err(PlaybackIdentityError::InvalidArgument);
        }
        let cdid = uuid_v4(&raw[0..16])?;
        let open_udid = hex_lower(&raw[16..24]);
        let client_udid = uuid_v4(&raw[24..40])?;
        // The MiniReel wire payload intentionally aliases OAID to CDID and
        // req_id to ClientUDID, but the anonymous profile still mints both.
        let _oaid = uuid_v4(&raw[40..56])?;
        let _request_id = uuid_v4(&raw[56..72])?;
        Ok(Self {
            cdid,
            open_udid,
            client_udid,
        })
    }
}

struct Registration {
    device_id: String,
    install_id: String,
    egdi: String,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.device_id.zeroize();
        self.install_id.zeroize();
        self.egdi.zeroize();
    }
}

fn validate_metadata(metadata: &crate::V103DeviceMetadata) -> Result<(), PlaybackIdentityError> {
    let descriptor = core_model::DeviceDescriptor {
        brand: metadata.brand.clone(),
        model: metadata.model.clone(),
        os_version: metadata.os_version.clone(),
        os_api: i64::from(metadata.os_api),
        build: metadata.build.clone(),
        rom_version: metadata.rom_version.clone(),
        resolution: metadata.resolution.clone(),
        dpi: i64::from(metadata.dpi),
        channel: metadata.channel.clone(),
    };
    descriptor
        .validate()
        .map_err(|_| PlaybackIdentityError::InvalidArgument)
}

fn build_registration_request(
    metadata: &crate::V103DeviceMetadata,
    ids: &EphemeralIds,
    now_unix_millis: u64,
    seed: &[u8],
    nonce: u16,
) -> Result<PlaybackRequest, PlaybackIdentityError> {
    if now_unix_millis == 0 || seed.len() != 32 {
        return Err(PlaybackIdentityError::InvalidArgument);
    }
    validate_metadata(metadata)?;
    let timestamp = u32::try_from(now_unix_millis / 1000)
        .map_err(|_| PlaybackIdentityError::InvalidArgument)?;
    let oaid_time = now_unix_millis
        .checked_sub(200)
        .ok_or(PlaybackIdentityError::InvalidArgument)?;

    let pairs = vec![
        ("channel", metadata.channel.clone()),
        ("cdid", ids.cdid.clone()),
        ("openudid", ids.open_udid.clone()),
        ("version_code", APP_VERSION_CODE.to_string()),
        ("version_name", APP_VERSION_NAME.to_owned()),
        ("device_platform", "android".to_owned()),
        ("os", "android".to_owned()),
        ("ssmix", "a".to_owned()),
        ("device_type", metadata.model.clone()),
        ("device_brand", metadata.brand.clone()),
        ("language", "zh".to_owned()),
        ("os_api", metadata.os_api.to_string()),
        ("os_version", metadata.os_version.clone()),
        ("manifest_version_code", APP_VERSION_CODE.to_string()),
        ("resolution", metadata.resolution.clone()),
        ("dpi", metadata.dpi.to_string()),
        ("update_version_code", APP_VERSION_CODE.to_string()),
        ("host_abi", "arm64-v8a".to_owned()),
        ("dragon_device_type", "phone".to_owned()),
        ("pv_player", APP_VERSION_CODE.to_string()),
        ("compliance_status", "0".to_owned()),
        ("need_personal_recommend", "1".to_owned()),
        ("player_so_load", "1".to_owned()),
        ("is_android_pad_screen", "0".to_owned()),
        ("tt_data", "a".to_owned()),
        ("ts", timestamp.to_string()),
        ("_rticket", now_unix_millis.to_string()),
        ("package", APP_PACKAGE.to_owned()),
    ];
    let query = encode_query(pairs);
    let mut header = serde_json::Map::new();
    for (key, value) in [
        ("aid", Value::from(8662)),
        ("access", Value::from("wifi")),
        ("app_version", Value::from(APP_VERSION_NAME)),
        ("app_version_minor", Value::from(APP_VERSION_NAME)),
        ("channel", Value::from(metadata.channel.clone())),
        ("device_brand", Value::from(metadata.brand.clone())),
        ("device_manufacturer", Value::from(metadata.brand.clone())),
        ("device_model", Value::from(metadata.model.clone())),
        ("device_category", Value::from("phone")),
        ("device_platform", Value::from("android")),
        ("os", Value::from("Android")),
        ("os_api", Value::from(metadata.os_api)),
        ("os_version", Value::from(metadata.os_version.clone())),
        ("density_dpi", Value::from(metadata.dpi)),
        ("display_density", Value::from("xhdpi")),
        ("resolution", Value::from(metadata.resolution.clone())),
        ("language", Value::from("zh")),
        ("timezone", Value::from(8)),
        ("tz_name", Value::from("Asia/Shanghai")),
        ("tz_offset", Value::from(28800)),
        ("region", Value::from("CN")),
        ("package", Value::from(APP_PACKAGE)),
        ("version_code", Value::from(APP_VERSION_CODE)),
        ("manifest_version_code", Value::from(APP_VERSION_CODE)),
        ("update_version_code", Value::from(APP_VERSION_CODE)),
        ("apk_first_install_time", Value::from(now_unix_millis)),
        ("cdid", Value::from(ids.cdid.clone())),
        ("clientudid", Value::from(ids.client_udid.clone())),
        ("openudid", Value::from(ids.open_udid.clone())),
        ("cpu_abi", Value::from("arm64-v8a")),
        ("display_name", Value::from(APP_DISPLAY_NAME)),
        ("sdk_version", Value::from("3.7.2")),
        ("sdk_target_version", Value::from(29)),
        ("sdk_flavor", Value::from("china")),
        ("guest_mode", Value::from(0)),
        ("is_system_app", Value::from(0)),
        ("not_request_sender", Value::from(0)),
        ("oaid_may_support", Value::from(true)),
        ("ipv6_list", Value::Array(Vec::new())),
        ("sim_serial_number", Value::Array(Vec::new())),
        ("device_id", Value::from("0")),
        ("install_id", Value::from("0")),
        ("req_id", Value::from(ids.client_udid.clone())),
    ] {
        header.insert(key.to_owned(), value);
    }
    header.insert(
        "oaid".to_owned(),
        json!({
            "req_id": ids.cdid,
            "hw_id_version_code": "0",
            "take_ms": "6",
            "is_track_limited": "false",
            "query_times": "1",
            "id": ids.cdid,
            "time": oaid_time.to_string()
        }),
    );
    header.insert(
        "custom".to_owned(),
        json!({
            "is_android_fold": 0,
            "filter_warn": 0,
            "web_ua": "",
            "is_android_pad": 0,
            "client_ipv4": ""
        }),
    );
    let payload = json!({
        "magic_tag": "ss_app_log",
        "header": Value::Object(header),
        "_gen_time": now_unix_millis
    });
    let plaintext =
        serde_json::to_vec(&payload).map_err(|_| PlaybackIdentityError::InvalidResponse)?;
    let body = encrypt_tt_data(&plaintext, seed)?;

    let mut request = PlaybackRequest::new(
        "POST",
        &format!("{REGISTER_ORIGIN}{REGISTER_PATH}?{query}"),
        PlaybackSigningMode::PreSigned,
    );
    request.body = body.clone();
    request.headers = BTreeMap::from([
        ("User-Agent".to_owned(), user_agent(metadata)),
        (
            "Content-Type".to_owned(),
            "application/octet-stream;tt-data=a".to_owned(),
        ),
        (
            "Accept".to_owned(),
            "application/json; charset=utf-8,application/x-protobuf".to_owned(),
        ),
        ("Content-Encoding".to_owned(), "gzip".to_owned()),
        ("X-Tt-Request-Tag".to_owned(), "t=0;n=1".to_owned()),
        ("Log-Encode-Type".to_owned(), "gzip".to_owned()),
        ("Lc".to_owned(), "102".to_owned()),
        ("Sdk-Version".to_owned(), "2".to_owned()),
        ("Passport-Sdk-Version".to_owned(), "60755".to_owned()),
        (
            "Passport-Sdk-Settings".to_owned(),
            "device_transfer_s_0,device_transfer_ab_1".to_owned(),
        ),
        ("X-SS-DP".to_owned(), "8662".to_owned()),
        (
            "X-Vc-Bdturing-Sdk-Version".to_owned(),
            "4.0.3.cn".to_owned(),
        ),
        ("X-Tt-Store-Region".to_owned(), "cn".to_owned()),
        ("X-Tt-Store-Region-Src".to_owned(), "did".to_owned()),
        ("X-Khronos".to_owned(), timestamp.to_string()),
        (
            "X-Argus".to_owned(),
            base64_standard(&timestamp.to_le_bytes()),
        ),
        ("X-SS-Req-Ticket".to_owned(), now_unix_millis.to_string()),
        (
            "X-SS-STUB".to_owned(),
            hex_lower(&Md5::digest(&body)).to_ascii_uppercase(),
        ),
        (
            "X-Gorgon".to_owned(),
            passport_gorgon(&query, &body, timestamp, nonce),
        ),
    ]);
    Ok(request)
}

fn build_activation_request(
    metadata: &crate::V103DeviceMetadata,
    registration: &Registration,
    now_unix_millis: u64,
) -> Result<PlaybackRequest, PlaybackIdentityError> {
    if now_unix_millis == 0
        || !valid_registered_id(&registration.device_id)
        || !valid_registered_id(&registration.install_id)
    {
        return Err(PlaybackIdentityError::InvalidArgument);
    }
    let query = encode_query(vec![
        ("aid", "8662".to_owned()),
        ("app_name", APP_NAME.to_owned()),
        ("channel", metadata.channel.clone()),
        ("device_id", registration.device_id.clone()),
        ("iid", registration.install_id.clone()),
        ("device_platform", "android".to_owned()),
        ("os", "android".to_owned()),
        ("version_code", APP_VERSION_CODE.to_string()),
        ("version_name", APP_VERSION_NAME.to_owned()),
        ("_rticket", now_unix_millis.to_string()),
    ]);
    let mut request = PlaybackRequest::new(
        "GET",
        &format!("{ACTIVATE_ORIGIN}{ACTIVATE_PATH}?{query}"),
        PlaybackSigningMode::PreSigned,
    );
    request.headers = BTreeMap::from([
        ("User-Agent".to_owned(), user_agent(metadata)),
        ("Accept".to_owned(), "application/json".to_owned()),
    ]);
    request.request_timeout_ms = Some(ACTIVATION_TIMEOUT_MS);
    Ok(request)
}

fn user_agent(metadata: &crate::V103DeviceMetadata) -> String {
    format!(
        "{APP_PACKAGE}/{APP_VERSION_CODE} (Linux; U; Android {}; zh_CN; {}; Build/{};tt-ok/3.12.13.20)",
        metadata.os_version, metadata.model, metadata.build
    )
}

fn parse_registration_response(body: &[u8]) -> Result<Registration, PlaybackIdentityError> {
    if body.is_empty() {
        return Err(PlaybackIdentityError::EmptyResponse);
    }
    if body.len() > MAX_ENVELOPE_BYTES {
        return Err(PlaybackIdentityError::ResponseTooLarge);
    }
    let plaintext = Zeroizing::new(if body.starts_with(&TT_MAGIC) {
        decrypt_tt_data(body)?
    } else {
        body.to_vec()
    });
    let value: Value = serde_json::from_slice(&plaintext[..])
        .map_err(|_| PlaybackIdentityError::InvalidResponse)?;
    let object = value
        .as_object()
        .ok_or(PlaybackIdentityError::InvalidResponse)?;
    let code = wire_string(object.get("code"))?;
    if !code.is_empty() && code != "0" {
        return Err(PlaybackIdentityError::DeviceRejected);
    }

    let mut device_id = wire_string(object.get("device_id_str"))?;
    if device_id.is_empty() {
        device_id = wire_string(object.get("device_id"))?;
    }
    let mut install_id = wire_string(object.get("install_id_str"))?;
    if install_id.is_empty() {
        install_id = wire_string(object.get("install_id"))?;
    }
    if !valid_registered_id(&device_id) || !valid_registered_id(&install_id) {
        return Err(PlaybackIdentityError::InvalidResponse);
    }
    let mut egdi = wire_string(object.get("klink_egdi"))?;
    if egdi.is_empty() {
        egdi = wire_string(object.get("egdi"))?;
    }
    if egdi.len() > 4096 || egdi.chars().any(char::is_control) || egdi.contains(';') {
        return Err(PlaybackIdentityError::InvalidResponse);
    }
    Ok(Registration {
        device_id,
        install_id,
        egdi,
    })
}

fn wire_string(value: Option<&Value>) -> Result<String, PlaybackIdentityError> {
    match value {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(Value::Number(value)) => Ok(value.to_string()),
        _ => Err(PlaybackIdentityError::InvalidResponse),
    }
}

fn valid_registered_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.bytes().any(|byte| byte != b'0')
}

fn map_exchange_error(error: PlaybackError) -> PlaybackIdentityError {
    match error {
        PlaybackError::Canceled => PlaybackIdentityError::Canceled,
        PlaybackError::RequestBudgetExceeded => PlaybackIdentityError::RequestBudgetExceeded,
        PlaybackError::ResponseTooLarge => PlaybackIdentityError::ResponseTooLarge,
        PlaybackError::Timeout => PlaybackIdentityError::Timeout,
        PlaybackError::DeviceRejected => PlaybackIdentityError::DeviceRejected,
        PlaybackError::InvalidResponse => PlaybackIdentityError::InvalidResponse,
        _ => PlaybackIdentityError::RefreshFailed,
    }
}

fn encrypt_tt_data(plaintext: &[u8], seed: &[u8]) -> Result<Vec<u8>, PlaybackIdentityError> {
    if seed.len() != 32 {
        return Err(PlaybackIdentityError::InvalidArgument);
    }
    if plaintext.len() > MAX_PLAINTEXT_BYTES {
        return Err(PlaybackIdentityError::ResponseTooLarge);
    }
    let mut gzip = GzBuilder::new()
        .mtime(0)
        .operating_system(0)
        .write(Vec::new(), Compression::best());
    gzip.write_all(plaintext)
        .map_err(|_| PlaybackIdentityError::RefreshFailed)?;
    let mut compressed = Zeroizing::new(
        gzip.finish()
            .map_err(|_| PlaybackIdentityError::RefreshFailed)?,
    );
    if compressed.len() >= 10 {
        compressed[..10].copy_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0]);
    }
    if compressed.is_empty() || compressed.len() > MAX_COMPRESSED_BYTES {
        return Err(PlaybackIdentityError::ResponseTooLarge);
    }

    let digest = Zeroizing::new(Sha512::digest(&compressed[..]).to_vec());
    let mut payload = Zeroizing::new(Vec::with_capacity(64 + compressed.len() + 16));
    payload.extend_from_slice(&digest[..]);
    payload.extend_from_slice(&compressed[..]);
    let plaintext_len = payload.len();
    payload.resize(plaintext_len + 16, 0);
    let (key, iv) = derive_tt_key(seed)?;
    let ciphertext = CbcEncryptor::new_from_slices(&key[..], &iv[..])
        .map_err(|_| PlaybackIdentityError::InvalidArgument)?
        .encrypt_padded_mut::<Pkcs7>(&mut payload[..], plaintext_len)
        .map_err(|_| PlaybackIdentityError::InvalidResponse)?
        .to_vec();

    if TT_MAGIC.len() + seed.len() + ciphertext.len() > MAX_ENVELOPE_BYTES {
        return Err(PlaybackIdentityError::ResponseTooLarge);
    }
    let mut output = Vec::with_capacity(TT_MAGIC.len() + seed.len() + ciphertext.len());
    output.extend_from_slice(&TT_MAGIC);
    output.extend_from_slice(seed);
    output.extend_from_slice(&ciphertext);
    Ok(output)
}

fn decrypt_tt_data(envelope: &[u8]) -> Result<Vec<u8>, PlaybackIdentityError> {
    if envelope.len() > MAX_ENVELOPE_BYTES
        || envelope.len() < TT_MAGIC.len() + 32 + 64 + 16
        || !envelope.starts_with(&TT_MAGIC)
    {
        return Err(PlaybackIdentityError::InvalidResponse);
    }
    let header_len = TT_MAGIC.len() + 32;
    let ciphertext = &envelope[header_len..];
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(PlaybackIdentityError::InvalidResponse);
    }
    let (key, iv) = derive_tt_key(&envelope[TT_MAGIC.len()..header_len])?;
    let mut buffer = Zeroizing::new(ciphertext.to_vec());
    let plaintext = CbcDecryptor::new_from_slices(&key[..], &iv[..])
        .map_err(|_| PlaybackIdentityError::InvalidResponse)?
        .decrypt_padded_mut::<Pkcs7>(&mut buffer[..])
        .map_err(|_| PlaybackIdentityError::InvalidResponse)?;
    if plaintext.len() < 64 {
        return Err(PlaybackIdentityError::InvalidResponse);
    }
    let (digest, compressed) = plaintext.split_at(64);
    let calculated = Zeroizing::new(Sha512::digest(compressed).to_vec());
    let mismatch = digest
        .iter()
        .zip(calculated.iter())
        .fold(0u8, |value, (left, right)| value | (left ^ right));
    if mismatch != 0 {
        return Err(PlaybackIdentityError::InvalidResponse);
    }
    let mut decoder = GzDecoder::new(Cursor::new(compressed));
    let mut output = Zeroizing::new(Vec::new());
    decoder
        .by_ref()
        .take((MAX_PLAINTEXT_BYTES + 1) as u64)
        .read_to_end(&mut output)
        .map_err(|_| PlaybackIdentityError::InvalidResponse)?;
    if output.len() > MAX_PLAINTEXT_BYTES {
        return Err(PlaybackIdentityError::ResponseTooLarge);
    }
    Ok(output.to_vec())
}

fn derive_tt_key(seed: &[u8]) -> Result<DerivedTtKey, PlaybackIdentityError> {
    if seed.len() != 32 {
        return Err(PlaybackIdentityError::InvalidArgument);
    }
    let first = Zeroizing::new(Sha512::digest(seed).to_vec());
    let mut salt = Zeroizing::new(Vec::with_capacity(TT_SALT_HEX.len() / 2));
    for pair in TT_SALT_HEX.as_bytes().chunks_exact(2) {
        let high = hex_nibble(pair[0]).ok_or(PlaybackIdentityError::InvalidResponse)?;
        let low = hex_nibble(pair[1]).ok_or(PlaybackIdentityError::InvalidResponse)?;
        salt.push((high << 4) | low);
    }
    let mut input = Zeroizing::new(Vec::with_capacity(first.len() + salt.len()));
    input.extend_from_slice(&first[..]);
    input.extend_from_slice(&salt[..]);
    let derived = Zeroizing::new(Sha512::digest(&input[..]).to_vec());
    let key = Zeroizing::new(derived[..16].to_vec());
    let iv = Zeroizing::new(derived[16..32].to_vec());
    Ok((key, iv))
}

fn passport_gorgon(query: &str, body: &[u8], timestamp: u32, nonce: u16) -> String {
    let query_hash = Md5::digest(query.as_bytes());
    let body_hash = if body.is_empty() {
        [0u8; 16]
    } else {
        let hash = Md5::digest(body);
        let mut value = [0u8; 16];
        value.copy_from_slice(&hash);
        value
    };
    let mut data = [0u8; 20];
    data[..4].copy_from_slice(&query_hash[..4]);
    data[4..8].copy_from_slice(&body_hash[..4]);
    data[12..16].copy_from_slice(&67_503_104u32.to_le_bytes());
    data[16..20].copy_from_slice(&timestamp.to_be_bytes());

    let key = [
        0x4a,
        0,
        0x16,
        (nonce >> 8) as u8,
        0x47,
        0x6c,
        0,
        nonce as u8,
    ];
    let mut state = [0u8; 256];
    for (index, item) in state.iter_mut().enumerate() {
        *item = index as u8;
    }
    let mut cursor = 0usize;
    for index in 0..state.len() {
        cursor = (cursor + usize::from(state[index]) + usize::from(key[index % key.len()])) & 0xff;
        state[index] = state[cursor];
    }
    cursor = 0;
    for index in 0..data.len() {
        cursor = (cursor + usize::from(state[index + 1])) & 0xff;
        let value = state[cursor];
        state[index + 1] = value;
        data[index] ^= state[(usize::from(value) * 2) & 0xff];
    }
    let len = data.len();
    for index in 0..len {
        let rotated = data[index].rotate_left(4);
        let next = data[(index + 1) % len];
        let reversed = (rotated ^ next).reverse_bits();
        data[index] = !(reversed ^ 20);
    }
    let mut signature = vec![0x84, 0x04, nonce as u8, (nonce >> 8) as u8, 0, 0];
    signature.extend_from_slice(&data);
    hex_lower(&signature)
}

fn base64_standard(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk.first().copied().unwrap_or(0);
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        let indexes = [
            first >> 2,
            ((first & 3) << 4) | (second >> 4),
            ((second & 15) << 2) | (third >> 6),
            third & 63,
        ];
        output.push(char::from(TABLE[usize::from(indexes[0])]));
        output.push(char::from(TABLE[usize::from(indexes[1])]));
        output.push(if chunk.len() > 1 {
            char::from(TABLE[usize::from(indexes[2])])
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            char::from(TABLE[usize::from(indexes[3])])
        } else {
            '='
        });
    }
    output
}

fn encode_query(mut pairs: Vec<(&str, String)>) -> String {
    pairs.sort_by(|left, right| left.0.cmp(right.0));
    pairs
        .into_iter()
        .map(|(key, value)| format!("{}={}", query_escape(key), query_escape(&value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn query_escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte == b' ' {
            output.push('+');
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(char::from(byte));
        } else {
            output.push('%');
            output.push(char::from(b"0123456789ABCDEF"[usize::from(byte >> 4)]));
            output.push(char::from(b"0123456789ABCDEF"[usize::from(byte & 0x0f)]));
        }
    }
    output
}

fn uuid_v4(raw: &[u8]) -> Result<String, PlaybackIdentityError> {
    if raw.len() != 16 {
        return Err(PlaybackIdentityError::InvalidArgument);
    }
    let mut value = [0u8; 16];
    value.copy_from_slice(raw);
    value[6] = (value[6] & 0x0f) | 0x40;
    value[8] = (value[8] & 0x3f) | 0x80;
    let encoded = hex_lower(&value);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &encoded[0..8],
        &encoded[8..12],
        &encoded[12..16],
        &encoded[16..20],
        &encoded[20..32]
    ))
}

fn hex_lower(input: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(input.len() * 2);
    for byte in input {
        output.push(char::from(TABLE[usize::from(byte >> 4)]));
        output.push(char::from(TABLE[usize::from(byte & 0x0f)]));
    }
    output
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PlaybackProfile, V103DeviceMetadata, V103PlaybackProfile};

    struct FixtureEntropy;

    impl PassportEntropy for FixtureEntropy {
        fn fill_bytes(&self, output: &mut [u8]) -> Result<(), PlaybackIdentityError> {
            for (index, item) in output.iter_mut().enumerate() {
                *item = ((index.wrapping_mul(37)) & 0xff) as u8;
            }
            Ok(())
        }
    }

    #[derive(Clone)]
    struct FixtureProfile {
        metadata: V103DeviceMetadata,
    }

    impl PlaybackProfile for FixtureProfile {
        fn with_playback_identity(&self, identity: &PlaybackIdentity) -> Self {
            let mut cloned = self.clone();
            cloned.metadata.device_id = identity.device_id().to_owned();
            cloned.metadata.install_id = identity.install_id().to_owned();
            cloned.metadata.cdid = identity.cdid().to_owned();
            cloned.metadata.open_udid = identity.open_udid().to_owned();
            cloned.metadata.client_udid = identity.client_udid().to_owned();
            cloned.metadata.egdi = identity.egdi().to_owned();
            cloned
        }
    }

    impl V103PlaybackProfile for FixtureProfile {
        fn v103_device_metadata(&self) -> &V103DeviceMetadata {
            &self.metadata
        }
    }

    fn fixture_profile() -> FixtureProfile {
        FixtureProfile {
            metadata: V103DeviceMetadata {
                device_id: "catalog-device".to_owned(),
                install_id: "catalog-install".to_owned(),
                cdid: "catalog-cdid".to_owned(),
                open_udid: "catalog-open".to_owned(),
                client_udid: "catalog-client".to_owned(),
                egdi: "catalog-egdi".to_owned(),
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
                guest_cookie: String::new(),
            },
        }
    }

    #[test]
    fn passport_tt_data_round_trip_and_tamper_detection() -> Result<(), Box<dyn std::error::Error>>
    {
        let seed = [0x31u8; 32];
        let plaintext = br#"{"fixture":"mini-reel-tt-data","synthetic":true}"#;
        let encoded = encrypt_tt_data(plaintext, &seed)?;
        assert!(encoded.starts_with(&TT_MAGIC));
        assert_eq!(decrypt_tt_data(&encoded)?, plaintext);
        let mut tampered = encoded;
        if let Some(last) = tampered.last_mut() {
            *last ^= 0x80;
        }
        assert_eq!(
            decrypt_tt_data(&tampered),
            Err(PlaybackIdentityError::InvalidResponse)
        );
        assert_eq!(
            encrypt_tt_data(plaintext, &[0u8; 31]),
            Err(PlaybackIdentityError::InvalidArgument)
        );
        Ok(())
    }

    #[test]
    fn passport_gorgon_vector_and_query_sensitivity_are_deterministic() {
        // Pinned against the Go/core X-Gorgon 0404 vector with flags=[0,0].
        let golden = passport_gorgon(
            "aid=8662&device_id=7100000000000011&iid=7100000000000012&device_type=25053RT47C&version_name=7.4.3.32&channel=update_64&ts=1800000000&_rticket=1800000000124",
            b"",
            1_800_000_000,
            0x1234,
        );
        assert_eq!(
            golden,
            "8404341200006054f1d3bfe2dd90abd52ffdaa16feece34d7db2"
        );
        let with_body = passport_gorgon(
            "m4.synthetic=1&channel=test",
            b"synthetic-passport-gorgon-vector",
            1_800_000_000,
            0x2345,
        );
        assert_eq!(with_body.len(), 52);
        assert_ne!(
            passport_gorgon(
                "m4.synthetic=2",
                b"synthetic-passport-gorgon-vector",
                1_800_000_000,
                0x2345
            ),
            with_body
        );
    }

    #[test]
    fn passport_registration_parser_accepts_numeric_aliases_and_optional_egdi()
    -> Result<(), Box<dyn std::error::Error>> {
        let parsed = parse_registration_response(
            br#"{"code":0,"device_id":123456789,"install_id":"987654321"}"#,
        )?;
        assert_eq!(parsed.device_id, "123456789");
        assert_eq!(parsed.install_id, "987654321");
        assert!(parsed.egdi.is_empty());
        Ok(())
    }

    #[test]
    fn passport_registration_parser_classifies_bad_payloads() {
        assert_eq!(
            parse_registration_response(&[]).err(),
            Some(PlaybackIdentityError::EmptyResponse)
        );
        assert_eq!(
            parse_registration_response(b"invalid").err(),
            Some(PlaybackIdentityError::InvalidResponse)
        );
        assert_eq!(
            parse_registration_response(br#"{"code":110001}"#).err(),
            Some(PlaybackIdentityError::DeviceRejected)
        );
        assert_eq!(
            parse_registration_response(
                br#"{"code":0,"device_id_str":"abc","install_id_str":"123"}"#
            )
            .err(),
            Some(PlaybackIdentityError::InvalidResponse)
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn system_entropy_fills_from_the_native_os_source() {
        let mut bytes = [0u8; 32];
        assert!(SystemPassportEntropy.fill_bytes(&mut bytes).is_ok());
        assert!(bytes.iter().any(|byte| *byte != 0));
    }

    #[test]
    fn passport_provider_sends_registration_then_best_effort_activation()
    -> Result<(), Box<dyn std::error::Error>> {
        let provider = PassportMiniReelIdentityProvider::new(FixtureEntropy);
        let profile = fixture_profile();
        let mut requests = Vec::new();
        let mut count = 0usize;
        let identity = provider.refresh_playback_identity(
            &profile,
            1_800_000_000_123,
            &CancellationToken::new(),
            &mut |request| {
                requests.push(request);
                count += 1;
                if count == 1 {
                    Ok(PlaybackResponse {
                        status_code: 200,
                        body: br#"{"code":0,"device_id_str":"123456789","install_id_str":987654321,"klink_egdi":"synthetic-egdi"}"#.to_vec(),
                    })
                } else {
                    Ok(PlaybackResponse {
                        status_code: 503,
                        body: b"synthetic activation unavailable".to_vec(),
                    })
                }
            },
        )?;
        assert_eq!(identity.device_id(), "123456789");
        assert_eq!(identity.install_id(), "987654321");
        assert_eq!(identity.egdi(), "synthetic-egdi");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "POST");
        assert!(requests[0].url.contains(REGISTER_PATH));
        assert!(requests[0].body.starts_with(&TT_MAGIC));
        assert!(requests[0].headers.contains_key("X-Gorgon"));
        assert!(requests[0].headers.contains_key("X-Argus"));
        let decrypted = decrypt_tt_data(&requests[0].body)?;
        let payload: Value = serde_json::from_slice(&decrypted)?;
        let header = payload.get("header").ok_or("missing Passport header")?;
        assert_eq!(
            header.get("package").and_then(Value::as_str),
            Some(APP_PACKAGE)
        );
        assert_eq!(header.get("req_id"), header.get("clientudid"));
        assert_eq!(
            header.get("device_category").and_then(Value::as_str),
            Some("phone")
        );
        assert_eq!(
            header
                .pointer("/custom/is_android_pad")
                .and_then(Value::as_i64),
            Some(0)
        );
        assert!(requests[0].url.contains("dragon_device_type=phone"));
        assert!(requests[0].url.contains("is_android_pad_screen=0"));
        assert_eq!(
            header.get("oaid").and_then(|value| value.get("id")),
            header.get("cdid")
        );
        assert_eq!(requests[1].method, "GET");
        assert!(requests[1].url.contains(ACTIVATE_PATH));
        assert!(requests[1].body.is_empty());
        assert_eq!(requests[1].request_timeout_ms, Some(ACTIVATION_TIMEOUT_MS));
        assert!(!format!("{identity:?}").contains("123456789"));
        Ok(())
    }

    #[test]
    fn passport_activation_timeout_is_best_effort_after_registration()
    -> Result<(), Box<dyn std::error::Error>> {
        let provider = PassportMiniReelIdentityProvider::new(FixtureEntropy);
        let profile = fixture_profile();
        let mut requests = Vec::new();
        let mut count = 0usize;
        let identity = provider.refresh_playback_identity(
            &profile,
            1_800_000_000_123,
            &CancellationToken::new(),
            &mut |request| {
                requests.push(request);
                count += 1;
                if count == 1 {
                    Ok(PlaybackResponse {
                        status_code: 200,
                        body: br#"{"code":0,"device_id_str":"123456789","install_id_str":"987654321"}"#.to_vec(),
                    })
                } else {
                    Err(PlaybackError::Timeout)
                }
            },
        )?;
        assert_eq!(identity.device_id(), "123456789");
        assert_eq!(identity.install_id(), "987654321");
        assert_eq!(requests.len(), 2);
        assert!(requests[0].url.contains(REGISTER_PATH));
        assert!(requests[1].url.contains(ACTIVATE_PATH));
        assert_eq!(requests[1].request_timeout_ms, Some(ACTIVATION_TIMEOUT_MS));
        Ok(())
    }
}
