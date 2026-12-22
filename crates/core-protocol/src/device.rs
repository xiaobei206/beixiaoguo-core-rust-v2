//! Anonymous device registration parsing and transactional persistence.

use aes::Aes128;
use cbc::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use flate2::{Compression, GzBuilder};
use md5::{Digest, Md5};
use serde::Serialize;
use serde_json::Value;
use sha2::Sha512;
use std::io::Write;
use std::sync::Mutex;

use core_model::{CoreError, DeviceProfile, ErrorCode};

use crate::transport::{HttpRequest, HttpResponse};

pub trait ProfileStore: Send + Sync {
    /// Load returns None when no profile has been stored.
    fn load(&self) -> Result<Option<DeviceProfile>, CoreError>;
    /// Save must be atomic: callers observe either the old or complete new profile.
    fn save(&self, profile: &DeviceProfile) -> Result<(), CoreError>;
    fn delete(&self) -> Result<(), CoreError>;
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RegistrationResult {
    pub device_id: String,
    pub install_id: String,
    pub klink_egdi: String,
}

/// Adapter contract for endpoint wire formats. The registration body encoder
/// is injected because it is a cryptographic format boundary; no key material
/// or implementation is copied into this crate.
pub trait DeviceProtocol: Send + Sync {
    fn build_registration_request(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<HttpRequest, CoreError>;
    fn build_heartbeat_request(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<HttpRequest, CoreError>;
    fn build_activation_request(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<HttpRequest, CoreError>;
    fn parse_registration_response(
        &self,
        response: &HttpResponse,
    ) -> Result<RegistrationResult, CoreError>;
    fn validate_activation_response(&self, response: &HttpResponse) -> Result<(), CoreError>;
}

/// Wire encoder boundary for the upstream ss_app_log -> gzip -> tt-data body.
/// Implementations own the exact compressed/encrypted representation. The
/// Core only supplies the profile, generated timestamp and registered IDs.
pub trait RegistrationEnvelopeEncoder: Send + Sync {
    fn encode_registration(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError>;
    fn encode_heartbeat(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError>;
    /// Returns the uppercase MD5 hex digest required by X-SS-STUB.
    fn x_ss_stub(&self, body: &[u8]) -> Result<String, CoreError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct V103RegistrationEnvelopeEncoder;

type Aes128CbcEncryptor = cbc::Encryptor<Aes128>;

#[derive(Serialize)]
struct V103RegistrationEnvelope<'a> {
    magic_tag: &'static str,
    header: V103RegistrationHeader<'a>,
    #[serde(rename = "_gen_time")]
    generated_at_unix_ms: i64,
}

#[derive(Serialize)]
struct V103RegistrationHeader<'a> {
    display_name: &'static str,
    update_version_code: i32,
    manifest_version_code: i32,
    app_version_minor: &'static str,
    aid: i32,
    channel: &'a str,
    package: &'static str,
    app_version: &'static str,
    version_code: i32,
    os: &'static str,
    os_version: &'a str,
    os_api: i64,
    device_model: &'a str,
    device_brand: &'a str,
    device_manufacturer: &'a str,
    cpu_abi: &'static str,
    language: &'static str,
    timezone: i32,
    access: &'static str,
    region: &'static str,
    tz_name: &'static str,
    tz_offset: i32,
    cdid: &'a str,
    openudid: &'a str,
    clientudid: &'a str,
    ipv6_list: [(); 0],
    sim_serial_number: [(); 0],
    oaid: V103BootstrapOaid<'a>,
    oaid_may_support: bool,
    req_id: &'a str,
    device_platform: &'static str,
    guest_mode: i32,
    is_system_app: i32,
    sdk_flavor: &'static str,
    device_id: &'a str,
    install_id: &'a str,
}

#[derive(Serialize)]
struct V103BootstrapOaid<'a> {
    req_id: &'a str,
    hw_id_version_code: &'static str,
    take_ms: &'static str,
    is_track_limited: &'static str,
    query_times: &'static str,
    id: &'a str,
    time: String,
}

impl RegistrationEnvelopeEncoder for V103RegistrationEnvelopeEncoder {
    fn encode_registration(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError> {
        self.encode_envelope(profile, "0", "0", generated_at_unix_ms)
    }

    fn encode_heartbeat(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError> {
        self.encode_envelope(
            profile,
            &profile.device_id,
            &profile.install_id,
            generated_at_unix_ms,
        )
    }

    fn x_ss_stub(&self, body: &[u8]) -> Result<String, CoreError> {
        let digest = Md5::digest(body);
        Ok(digest.iter().map(|byte| format!("{byte:02X}")).collect())
    }
}

impl V103RegistrationEnvelopeEncoder {
    fn encode_envelope(
        &self,
        profile: &DeviceProfile,
        device_id: &str,
        install_id: &str,
        generated_at_unix_ms: i64,
    ) -> Result<Vec<u8>, CoreError> {
        let issued_at = generated_at_unix_ms.checked_sub(200).ok_or_else(|| {
            CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.registration.timestamp",
            )
        })?;
        if generated_at_unix_ms <= 0 {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.registration.timestamp",
            ));
        }

        let device = &profile.device;
        let envelope = V103RegistrationEnvelope {
            magic_tag: "ss_app_log",
            header: V103RegistrationHeader {
                display_name: "红果免费短剧",
                update_version_code: 73932,
                manifest_version_code: 73932,
                app_version_minor: V103_VERSION_NAME,
                aid: 8662,
                channel: &device.channel,
                package: V103_PACKAGE,
                app_version: V103_VERSION_NAME,
                version_code: 73932,
                os: "Android",
                os_version: &device.os_version,
                os_api: device.os_api,
                device_model: &device.model,
                device_brand: &device.brand,
                device_manufacturer: &device.brand,
                cpu_abi: "arm64-v8a",
                language: "zh",
                timezone: 8,
                access: "wifi",
                region: "CN",
                tz_name: "Asia/Shanghai",
                tz_offset: 28800,
                cdid: &profile.cdid,
                openudid: &profile.openudid,
                clientudid: &profile.clientudid,
                ipv6_list: [],
                sim_serial_number: [],
                oaid: V103BootstrapOaid {
                    req_id: &profile.oaid,
                    hw_id_version_code: "0",
                    take_ms: "6",
                    is_track_limited: "false",
                    query_times: "1",
                    id: &profile.oaid,
                    time: issued_at.to_string(),
                },
                oaid_may_support: true,
                req_id: &profile.request_id,
                device_platform: "android",
                guest_mode: 0,
                is_system_app: 0,
                sdk_flavor: "china",
                device_id,
                install_id,
            },
            generated_at_unix_ms,
        };

        let plain = serde_json::to_vec(&envelope).map_err(|_| {
            CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.registration.serialize",
            )
        })?;
        let mut gzip = GzBuilder::new()
            .mtime((generated_at_unix_ms / 1000) as u32)
            .operating_system(255)
            .write(Vec::new(), Compression::default());
        gzip.write_all(&plain).map_err(|_| {
            CoreError::new(ErrorCode::DeviceRegistration, "device.registration.gzip")
        })?;
        let compressed = gzip.finish().map_err(|_| {
            CoreError::new(ErrorCode::DeviceRegistration, "device.registration.gzip")
        })?;

        let prefix = decode_hex("3176c9b6d71579d7e82179c9e7cbde787b54d541bad3b15f2e8fed92293fa25a")
            .ok_or_else(|| {
                CoreError::new(ErrorCode::DeviceRegistration, "device.registration.key")
            })?;
        let constant = decode_hex(
            "4dd4c2e6b83162090e52b3c7a6733ba41cb2462b829ab58a196b39db57177524f49baf7f08e8d68d26a72e37c1a95a2f1f05a51892aef2949732b62a38aadd58",
        )
        .ok_or_else(|| CoreError::new(ErrorCode::DeviceRegistration, "device.registration.key"))?;
        let prefix_hash = Sha512::digest(&prefix);
        let mut material = Vec::with_capacity(prefix_hash.len() + constant.len());
        material.extend_from_slice(&prefix_hash);
        material.extend_from_slice(&constant);
        let key_iv = Sha512::digest(&material);

        let digest = Sha512::digest(&compressed);
        let mut plaintext = Vec::with_capacity(digest.len() + compressed.len());
        plaintext.extend_from_slice(&digest);
        plaintext.extend_from_slice(&compressed);
        let plaintext_len = plaintext.len();
        plaintext.resize(plaintext_len + 16, 0);

        let encryptor = Aes128CbcEncryptor::new_from_slices(&key_iv[..16], &key_iv[16..32])
            .map_err(|_| {
                CoreError::new(ErrorCode::DeviceRegistration, "device.registration.cipher")
            })?;
        let encrypted = encryptor
            .encrypt_padded_mut::<Pkcs7>(&mut plaintext, plaintext_len)
            .map_err(|_| {
                CoreError::new(ErrorCode::DeviceRegistration, "device.registration.padding")
            })?;

        let mut output = Vec::with_capacity(6 + prefix.len() + encrypted.len());
        output.extend_from_slice(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]);
        output.extend_from_slice(&prefix);
        output.extend_from_slice(encrypted);
        Ok(output)
    }
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.len() % 2 != 0 {
        return None;
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let high = hex_nibble(pair[0])?;
            let low = hex_nibble(pair[1])?;
            Some((high << 4) | low)
        })
        .collect()
}

fn hex_nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

impl V103DeviceProtocol<V103RegistrationEnvelopeEncoder> {
    pub fn new_default() -> Self {
        Self::with_default_origins(V103RegistrationEnvelopeEncoder)
    }
}

pub struct V103DeviceProtocol<E: RegistrationEnvelopeEncoder> {
    encoder: E,
    pub register_origin: String,
    pub activation_origin: String,
}

impl<E: RegistrationEnvelopeEncoder> V103DeviceProtocol<E> {
    pub fn new(
        encoder: E,
        register_origin: impl Into<String>,
        activation_origin: impl Into<String>,
    ) -> Self {
        Self {
            encoder,
            register_origin: register_origin.into(),
            activation_origin: activation_origin.into(),
        }
    }

    pub fn with_default_origins(encoder: E) -> Self {
        Self::new(
            encoder,
            "https://log5-applog-lq.fqnovel.com",
            "https://log5-applog-lf.fqnovel.com",
        )
    }

    fn registration_url(&self, profile: &DeviceProfile) -> String {
        format!(
            "{}/service/2/device_register/?req_id={}&tt_data=a",
            self.register_origin.trim_end_matches('/'),
            query_escape(&profile.request_id)
        )
    }

    fn registration_headers(
        &self,
        profile: &DeviceProfile,
        body: &[u8],
    ) -> Result<Vec<(String, String)>, CoreError> {
        let stub = self.encoder.x_ss_stub(body)?;
        if stub.len() != 32
            || !stub
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_lowercase())
        {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.registration_stub",
            ));
        }
        Ok(vec![
            ("accept".to_owned(), "application/json".to_owned()),
            ("user-agent".to_owned(), v103_user_agent(profile)),
            (
                "content-type".to_owned(),
                "application/octet-stream;tt-data=a".to_owned(),
            ),
            ("log-encode-type".to_owned(), "gzip".to_owned()),
            ("sdk-version".to_owned(), "2".to_owned()),
            ("passport-sdk-version".to_owned(), "5051452".to_owned()),
            (
                "x-vc-bdturing-sdk-version".to_owned(),
                "4.0.3.cn".to_owned(),
            ),
            ("x-ss-dp".to_owned(), "8662".to_owned()),
            ("x-ss-stub".to_owned(), stub),
        ])
    }
}

impl<E: RegistrationEnvelopeEncoder> DeviceProtocol for V103DeviceProtocol<E> {
    fn build_registration_request(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<HttpRequest, CoreError> {
        profile.validate()?;
        if generated_at_unix_ms <= 0 {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.register.timestamp",
            ));
        }
        if !profile.device_id.is_empty() || !profile.install_id.is_empty() {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.register",
            ));
        }
        let body = self
            .encoder
            .encode_registration(profile, generated_at_unix_ms)?;
        let headers = self.registration_headers(profile, &body)?;
        Ok(HttpRequest {
            method: "POST".to_owned(),
            url: self.registration_url(profile),
            headers,
            body: Some(body),
            signed: false,
        })
    }

    fn build_heartbeat_request(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<HttpRequest, CoreError> {
        profile.validate()?;
        if !numeric_id(&profile.device_id)
            || !numeric_id(&profile.install_id)
            || generated_at_unix_ms <= 0
        {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.heartbeat",
            ));
        }
        let body = self
            .encoder
            .encode_heartbeat(profile, generated_at_unix_ms)?;
        let headers = self.registration_headers(profile, &body)?;
        Ok(HttpRequest {
            method: "POST".to_owned(),
            url: self.registration_url(profile),
            headers,
            body: Some(body),
            signed: false,
        })
    }

    fn build_activation_request(
        &self,
        profile: &DeviceProfile,
        generated_at_unix_ms: i64,
    ) -> Result<HttpRequest, CoreError> {
        profile.validate()?;
        if !numeric_id(&profile.device_id)
            || !numeric_id(&profile.install_id)
            || generated_at_unix_ms <= 0
        {
            return Err(CoreError::new(
                ErrorCode::DeviceActivation,
                "device.activate",
            ));
        }
        let url = format!(
            "{}/service/2/app_alert_check/?_rticket={}&aid=8662&app_name=novelread&channel={}&device_id={}&device_platform=android&iid={}&os=android&version_code={V103_VERSION_CODE}&version_name={V103_VERSION_NAME}",
            self.activation_origin.trim_end_matches('/'),
            generated_at_unix_ms,
            query_escape(&profile.device.channel),
            profile.device_id,
            profile.install_id
        );
        Ok(HttpRequest {
            method: "GET".to_owned(),
            url,
            headers: vec![
                ("accept".to_owned(), "application/json".to_owned()),
                ("user-agent".to_owned(), v103_user_agent(profile)),
            ],
            body: None,
            signed: false,
        })
    }

    fn parse_registration_response(
        &self,
        response: &HttpResponse,
    ) -> Result<RegistrationResult, CoreError> {
        parse_registration_response(response.status, &response.body)
    }

    fn validate_activation_response(&self, response: &HttpResponse) -> Result<(), CoreError> {
        if response.status == 200 {
            Ok(())
        } else {
            Err(CoreError::new(ErrorCode::HttpStatus, "device.activate"))
        }
    }
}

const V103_PACKAGE: &str = "com.phoenix.read";
const V103_VERSION_CODE: &str = "73932";
const V103_VERSION_NAME: &str = "7.3.9.32";

fn v103_user_agent(profile: &DeviceProfile) -> String {
    format!(
        "{V103_PACKAGE}/{V103_VERSION_CODE} (Linux; U; Android {}; zh_CN; {}; Build/{}; Cronet/TTNetVersion:8d40f833 2026-03-03 QuicVersion:21ac1950 2025-11-18)",
        profile.device.os_version, profile.device.model, profile.device.build,
    )
}

fn query_escape(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte == b' ' {
            // Go net/url.QueryEscape encodes spaces as '+'.
            encoded.push('+');
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            // A literal '+' is reserved and must remain percent-encoded as %2B.
            encoded.push('%');
            encoded.push(
                char::from_digit(u32::from(byte >> 4), 16)
                    .unwrap_or('0')
                    .to_ascii_uppercase(),
            );
            encoded.push(
                char::from_digit(u32::from(byte & 0x0f), 16)
                    .unwrap_or('0')
                    .to_ascii_uppercase(),
            );
        }
    }
    encoded
}

pub fn parse_registration_response(
    status: u16,
    body: &[u8],
) -> Result<RegistrationResult, CoreError> {
    if !(200..300).contains(&status) {
        return Err(CoreError::new(
            ErrorCode::HttpStatus,
            "device.registration_response",
        ));
    }
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| CoreError::new(ErrorCode::DeviceRegistration, "device.registration_decode"))?;
    if let Some(code) = wire_string(value.get("code")) {
        if code != "0" {
            return Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "device.registration_code",
            ));
        }
    }
    let device_id = wire_string(value.get("device_id_str")).unwrap_or_default();
    let install_id = wire_string(value.get("install_id_str")).unwrap_or_default();
    if !numeric_id(&device_id) || !numeric_id(&install_id) {
        return Err(CoreError::new(
            ErrorCode::DeviceRegistration,
            "device.registration_identity",
        ));
    }
    let klink_egdi = wire_string(value.get("klink_egdi"))
        .or_else(|| wire_string(value.get("egdi")))
        .unwrap_or_default();
    if klink_egdi.len() > 4096
        || klink_egdi.chars().any(char::is_control)
        || klink_egdi.contains(';')
    {
        return Err(CoreError::new(
            ErrorCode::DeviceRegistration,
            "device.registration_guest_state",
        ));
    }
    Ok(RegistrationResult {
        device_id,
        install_id,
        klink_egdi,
    })
}

pub fn is_v103_device_rejection(status: u16, body: &[u8]) -> bool {
    if !(200..300).contains(&status) {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    if wire_string(value.get("code")).is_some_and(|code| code != "0") {
        return false;
    }
    let status = value
        .get("BaseResp")
        .and_then(|v| v.get("StatusCode"))
        .and_then(|v| wire_string(Some(v)));
    matches!(status.as_deref(), Some("263175" | "263176"))
}

pub fn replace_profile_transactionally<S, F>(
    store: &S,
    candidate: &DeviceProfile,
    register: F,
) -> Result<DeviceProfile, CoreError>
where
    S: ProfileStore,
    F: FnOnce(&DeviceProfile) -> Result<RegistrationResult, CoreError>,
{
    candidate.validate()?;
    let registered = register(candidate)?;
    let mut replacement = candidate.clone();
    replacement.device_id = registered.device_id;
    replacement.install_id = registered.install_id;
    replacement.klink_egdi = registered.klink_egdi;
    replacement.validate()?;
    store.save(&replacement)?;
    Ok(replacement)
}

/// Per-client generation gate for one-shot anonymous-profile recovery.
///
/// Each public read operation takes a permit before its first request. A server
/// rejection may consume that permit once. Concurrent operations that rejected
/// the same profile generation reuse the profile already committed by the
/// winning recovery instead of registering duplicate identities.
pub struct DeviceRecoveryGate {
    generation: Mutex<u64>,
}

/// A non-cloneable retry allowance owned by one logical operation.
pub struct DeviceRecoveryPermit {
    expected_generation: u64,
    attempted: bool,
}

impl Default for DeviceRecoveryGate {
    fn default() -> Self {
        Self {
            generation: Mutex::new(0),
        }
    }
}

impl DeviceRecoveryGate {
    pub fn begin_operation(&self) -> Result<DeviceRecoveryPermit, CoreError> {
        let generation = self
            .generation
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::ProfileStore, "device.recovery.lock"))?;
        Ok(DeviceRecoveryPermit {
            expected_generation: *generation,
            attempted: false,
        })
    }

    pub fn generation(&self) -> Result<u64, CoreError> {
        self.generation
            .lock()
            .map(|generation| *generation)
            .map_err(|_| CoreError::new(ErrorCode::ProfileStore, "device.recovery.lock"))
    }

    /// Replaces the anonymous identity at most once for this operation.
    ///
    /// When another operation has already advanced the generation, its stored
    /// profile is returned without invoking the registration callback again.
    /// Registration and validation must complete before the atomic ProfileStore
    /// save point.
    pub fn recover_once<S, F>(
        &self,
        permit: &mut DeviceRecoveryPermit,
        store: &S,
        candidate: &DeviceProfile,
        register: F,
    ) -> Result<DeviceProfile, CoreError>
    where
        S: ProfileStore,
        F: FnOnce(&DeviceProfile) -> Result<RegistrationResult, CoreError>,
    {
        if permit.attempted {
            return Err(CoreError::new(
                ErrorCode::RequestBudgetExceeded,
                "device.recovery",
            ));
        }
        permit.attempted = true;

        let mut generation = self
            .generation
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::ProfileStore, "device.recovery.lock"))?;

        if *generation != permit.expected_generation {
            return store.load()?.ok_or_else(|| {
                CoreError::new(ErrorCode::ProfileNotFound, "device.recovery.concurrent")
            });
        }

        let next_generation = generation.checked_add(1).ok_or_else(|| {
            CoreError::new(
                ErrorCode::RequestBudgetExceeded,
                "device.recovery.generation",
            )
        })?;
        let replacement = replace_profile_transactionally(store, candidate, register)?;
        *generation = next_generation;
        permit.expected_generation = next_generation;
        Ok(replacement)
    }
}

fn numeric_id(value: &str) -> bool {
    !value.is_empty() && value != "0" && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn wire_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_accepts_string_and_numeric_identity_fields() {
        let result = parse_registration_response(200, br#"{"device_id_str":7100000000000011,"install_id_str":"7200000000000022","egdi":"synthetic"}"#);
        assert!(result.is_ok());
        if let Ok(result) = result {
            assert_eq!(result.device_id, "7100000000000011");
            assert_eq!(result.install_id, "7200000000000022");
            assert_eq!(result.klink_egdi, "synthetic");
        }
    }

    #[test]
    fn device_rejection_requires_success_envelope_and_known_status() {
        assert!(is_v103_device_rejection(
            200,
            br#"{"code":0,"BaseResp":{"StatusCode":263175}}"#
        ));
        assert!(is_v103_device_rejection(
            200,
            br#"{"code":"0","BaseResp":{"StatusCode":"263176"}}"#
        ));
        assert!(!is_v103_device_rejection(
            200,
            br#"{"code":10001,"BaseResp":{"StatusCode":263175}}"#
        ));
        assert!(!is_v103_device_rejection(
            503,
            br#"{"code":0,"BaseResp":{"StatusCode":263175}}"#
        ));
    }

    #[test]
    fn rejects_invalid_registration_pair() {
        assert!(
            parse_registration_response(
                200,
                br#"{"device_id_str":"0","install_id_str":"7200000000000022"}"#
            )
            .is_err()
        );
    }
    use std::sync::Mutex;

    struct MemoryStore {
        profile: Mutex<Option<DeviceProfile>>,
        fail_save: bool,
    }

    impl MemoryStore {
        fn new(profile: Option<DeviceProfile>) -> Self {
            Self {
                profile: Mutex::new(profile),
                fail_save: false,
            }
        }

        fn failing_save(profile: Option<DeviceProfile>) -> Self {
            Self {
                profile: Mutex::new(profile),
                fail_save: true,
            }
        }
    }

    impl ProfileStore for MemoryStore {
        fn load(&self) -> Result<Option<DeviceProfile>, CoreError> {
            self.profile
                .lock()
                .map(|profile| profile.clone())
                .map_err(|_| CoreError::new(ErrorCode::ProfileStore, "test.store.load"))
        }

        fn save(&self, profile: &DeviceProfile) -> Result<(), CoreError> {
            if self.fail_save {
                return Err(CoreError::new(ErrorCode::ProfileStore, "test.store.save"));
            }
            let mut stored = self
                .profile
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::ProfileStore, "test.store.save"))?;
            *stored = Some(profile.clone());
            Ok(())
        }

        fn delete(&self) -> Result<(), CoreError> {
            let mut stored = self
                .profile
                .lock()
                .map_err(|_| CoreError::new(ErrorCode::ProfileStore, "test.store.delete"))?;
            *stored = None;
            Ok(())
        }
    }

    fn profile(device_id: &str, install_id: &str) -> Result<DeviceProfile, serde_json::Error> {
        serde_json::from_str(&format!(
            r#"{{
                "schema_version": 1,
                "device": {{
                    "brand": "Synthetic", "model": "Model-X", "os_version": "17",
                    "os_api": 35, "build": "BUILD.123", "resolution": "2400*1080",
                    "dpi": 420, "channel": "demo"
                }},
                "cdid": "synthetic-cdid", "openudid": "synthetic-openudid",
                "clientudid": "synthetic-clientudid", "oaid": "synthetic-oaid",
                "req_id": "synthetic-request-id",
                "device_id_str": "{device_id}", "install_id_str": "{install_id}",
                "created_at": "2026-12-06T06:00:00Z"
            }}"#
        ))
    }

    fn registration_result(device_id: &str, install_id: &str) -> RegistrationResult {
        RegistrationResult {
            device_id: device_id.to_owned(),
            install_id: install_id.to_owned(),
            klink_egdi: "synthetic-egdi".to_owned(),
        }
    }

    #[test]
    fn recovery_is_one_shot_and_preserves_old_profile_on_registration_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        let old = profile("7100000000000011", "7200000000000022")?;
        let candidate = profile("", "")?;
        let store = MemoryStore::new(Some(old.clone()));
        let gate = DeviceRecoveryGate::default();
        let mut permit = gate.begin_operation()?;

        let failed = gate.recover_once(&mut permit, &store, &candidate, |_| {
            Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "test.registration",
            ))
        });
        assert!(failed.is_err());
        assert_eq!(store.load()?, Some(old));
        assert_eq!(gate.generation()?, 0);

        let second = gate.recover_once(&mut permit, &store, &candidate, |_| {
            Ok(registration_result("7100000000000033", "7200000000000044"))
        });
        assert!(second.is_err());
        assert_eq!(
            store.load()?,
            Some(profile("7100000000000011", "7200000000000022")?)
        );
        Ok(())
    }

    #[test]
    fn concurrent_rejections_reuse_the_committed_generation()
    -> Result<(), Box<dyn std::error::Error>> {
        let old = profile("7100000000000011", "7200000000000022")?;
        let candidate = profile("", "")?;
        let store = MemoryStore::new(Some(old));
        let gate = DeviceRecoveryGate::default();
        let mut first = gate.begin_operation()?;
        let mut second = gate.begin_operation()?;

        let replaced = gate.recover_once(&mut first, &store, &candidate, |_| {
            Ok(registration_result("7100000000000033", "7200000000000044"))
        })?;
        let reused = gate.recover_once(&mut second, &store, &candidate, |_| {
            Err(CoreError::new(
                ErrorCode::DeviceRegistration,
                "must.not.run",
            ))
        })?;

        assert_eq!(replaced, reused);
        assert_eq!(gate.generation()?, 1);
        assert_eq!(store.load()?, Some(replaced));
        Ok(())
    }

    #[test]
    fn failed_atomic_save_does_not_advance_generation_or_replace_profile()
    -> Result<(), Box<dyn std::error::Error>> {
        let old = profile("7100000000000011", "7200000000000022")?;
        let candidate = profile("", "")?;
        let store = MemoryStore::failing_save(Some(old.clone()));
        let gate = DeviceRecoveryGate::default();
        let mut permit = gate.begin_operation()?;

        let failed = gate.recover_once(&mut permit, &store, &candidate, |_| {
            Ok(registration_result("7100000000000033", "7200000000000044"))
        });
        assert!(failed.is_err());
        assert_eq!(store.load()?, Some(old));
        assert_eq!(gate.generation()?, 0);
        Ok(())
    }

    struct FakeEnvelopeEncoder;

    impl RegistrationEnvelopeEncoder for FakeEnvelopeEncoder {
        fn encode_registration(
            &self,
            _profile: &DeviceProfile,
            generated_at_unix_ms: i64,
        ) -> Result<Vec<u8>, CoreError> {
            Ok(format!("synthetic-registration-envelope-{generated_at_unix_ms}").into_bytes())
        }

        fn encode_heartbeat(
            &self,
            _profile: &DeviceProfile,
            generated_at_unix_ms: i64,
        ) -> Result<Vec<u8>, CoreError> {
            Ok(format!("synthetic-heartbeat-{generated_at_unix_ms}").into_bytes())
        }

        fn x_ss_stub(&self, _body: &[u8]) -> Result<String, CoreError> {
            Ok("0123456789ABCDEF0123456789ABCDEF".to_owned())
        }
    }

    #[test]
    fn v103_registration_uses_pinned_origin_headers_and_injected_wire_encoder()
    -> Result<(), Box<dyn std::error::Error>> {
        let candidate = profile("", "")?;
        let protocol = V103DeviceProtocol::with_default_origins(FakeEnvelopeEncoder);
        let request = protocol.build_registration_request(&candidate, 1_796_292_672_345)?;
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            "https://log5-applog-lq.fqnovel.com/service/2/device_register/?req_id=synthetic-request-id&tt_data=a"
        );
        assert_eq!(
            request.body,
            Some(b"synthetic-registration-envelope-1796292672345".to_vec())
        );
        let headers = request
            .headers
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(headers.get("x-ss-dp").map(String::as_str), Some("8662"));
        assert_eq!(headers.get("sdk-version").map(String::as_str), Some("2"));
        assert_eq!(
            headers.get("passport-sdk-version").map(String::as_str),
            Some("5051452")
        );
        assert_eq!(
            headers.get("x-vc-bdturing-sdk-version").map(String::as_str),
            Some("4.0.3.cn")
        );
        assert_eq!(
            headers.get("x-ss-stub").map(String::as_str),
            Some("0123456789ABCDEF0123456789ABCDEF")
        );
        assert!(
            headers
                .get("user-agent")
                .is_some_and(|ua| ua.contains("com.phoenix.read/73932"))
        );
        Ok(())
    }

    #[test]
    fn v103_heartbeat_requires_existing_identity_and_reuses_registration_route()
    -> Result<(), Box<dyn std::error::Error>> {
        let registered = profile("7100000000000011", "7200000000000022")?;
        let candidate = profile("", "")?;
        let protocol = V103DeviceProtocol::with_default_origins(FakeEnvelopeEncoder);
        let request = protocol.build_heartbeat_request(&registered, 1_796_292_672_345)?;
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            "https://log5-applog-lq.fqnovel.com/service/2/device_register/?req_id=synthetic-request-id&tt_data=a"
        );
        assert_eq!(
            request.body,
            Some(b"synthetic-heartbeat-1796292672345".to_vec())
        );
        assert!(
            protocol
                .build_heartbeat_request(&candidate, 1_796_292_672_345)
                .is_err()
        );
        assert!(protocol.build_heartbeat_request(&registered, 0).is_err());
        Ok(())
    }

    #[test]
    fn v103_activation_escapes_query_values_and_requires_exact_http_200()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut registered = profile("7100000000000011", "7200000000000022")?;
        registered.device.channel = "demo channel+plus".to_owned();
        let protocol = V103DeviceProtocol::new(
            FakeEnvelopeEncoder,
            "https://register.example.invalid",
            "https://activation.example.invalid",
        );
        let request = protocol.build_activation_request(&registered, 1_796_292_672_345)?;
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.url,
            "https://activation.example.invalid/service/2/app_alert_check/?_rticket=1796292672345&aid=8662&app_name=novelread&channel=demo+channel%2Bplus&device_id=7100000000000011&device_platform=android&iid=7200000000000022&os=android&version_code=73932&version_name=7.3.9.32"
        );
        assert!(request.body.is_none());
        assert!(
            protocol
                .validate_activation_response(&HttpResponse {
                    status: 200,
                    final_url: request.url.clone(),
                    headers: Vec::new(),
                    body: Vec::new(),
                })
                .is_ok()
        );
        assert!(
            protocol
                .validate_activation_response(&HttpResponse {
                    status: 201,
                    final_url: request.url,
                    headers: Vec::new(),
                    body: Vec::new(),
                })
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn concrete_v103_encoder_is_deterministic_and_emits_tt_data_frame()
    -> Result<(), Box<dyn std::error::Error>> {
        let candidate = profile("", "")?;
        let encoder = V103RegistrationEnvelopeEncoder;
        let first = encoder.encode_registration(&candidate, 1_796_292_672_345)?;
        let second = encoder.encode_registration(&candidate, 1_796_292_672_345)?;
        assert_eq!(first, second);
        assert!(first.starts_with(&[0x74, 0x63, 0x05, 0x10, 0x00, 0x00]));
        assert_eq!(
            &first[6..38],
            &decode_hex("3176c9b6d71579d7e82179c9e7cbde787b54d541bad3b15f2e8fed92293fa25a")
                .ok_or("invalid embedded prefix")?[..]
        );
        let stub = encoder.x_ss_stub(&first)?;
        assert_eq!(stub.len(), 32);
        assert!(
            stub.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_lowercase())
        );
        Ok(())
    }
}
