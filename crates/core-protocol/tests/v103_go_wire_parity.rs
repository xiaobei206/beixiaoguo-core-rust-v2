use aes::Aes128;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use core_model::DeviceProfile;
use core_protocol::{
    DeviceProtocol, HttpRequest, V103DeviceProtocol, V103RegistrationEnvelopeEncoder,
};
use flate2::read::GzDecoder;
use md5::Md5;
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, Read};

const GO_CORE_SHA: &str = "b4e4685d1f41246b2d418c68322853c4b88a3541";
const FIXED_TIMESTAMP_MS: i64 = 1_796_292_672_345;
const REGISTERED_DEVICE_ID: &str = "7100000000000011";
const REGISTERED_INSTALL_ID: &str = "7200000000000022";
const REGISTRATION_ORIGIN: &str = "https://register.example.invalid";
const ACTIVATION_ORIGIN: &str = "https://activation.example.invalid";
const MAGIC: &[u8; 6] = &[0x74, 0x63, 0x05, 0x10, 0x00, 0x00];
const PREFIX_HEX: &str = "3176c9b6d71579d7e82179c9e7cbde787b54d541bad3b15f2e8fed92293fa25a";
const CONSTANT_HEX: &str = "4dd4c2e6b83162090e52b3c7a6733ba41cb2462b829ab58a196b39db57177524f49baf7f08e8d68d26a72e37c1a95a2f1f05a51892aef2949732b62a38aadd58";

type Aes128CbcDecryptor = cbc::Decryptor<Aes128>;

#[derive(Debug, Deserialize)]
struct GoOracle {
    source_sha: String,
    registration: GoRequest,
    heartbeat: GoRequest,
}

#[derive(Debug, Deserialize)]
struct GoRequest {
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
    body_base64: String,
    body_sha256: String,
}

#[test]
#[ignore = "runs against the pinned Go Core source through tools/verify-v103-registration-parity.sh"]
fn pinned_go_reference_matches_registration_and_heartbeat_envelopes() -> Result<(), Box<dyn Error>>
{
    let oracle_path = env::var_os("BXG_GO_V103_ORACLE_JSON")
        .ok_or_else(|| io::Error::other("missing Go oracle output path"))?;
    let oracle_bytes = fs::read(oracle_path)?;
    let oracle: GoOracle = serde_json::from_slice(&oracle_bytes)?;
    if oracle.source_sha != GO_CORE_SHA {
        return Err(io::Error::other(format!(
            "Go oracle source SHA {} differs from pinned {}",
            oracle.source_sha, GO_CORE_SHA
        ))
        .into());
    }

    let profile: DeviceProfile = serde_json::from_str(include_str!(
        "../../../tools/v103-registration-parity/synthetic-profile.json"
    ))?;
    profile.validate()?;
    let mut registered_profile = profile.clone();
    registered_profile.device_id = REGISTERED_DEVICE_ID.to_owned();
    registered_profile.install_id = REGISTERED_INSTALL_ID.to_owned();
    registered_profile.validate()?;

    let protocol = V103DeviceProtocol::new(
        V103RegistrationEnvelopeEncoder,
        REGISTRATION_ORIGIN,
        ACTIVATION_ORIGIN,
    );
    let rust_registration = protocol.build_registration_request(&profile, FIXED_TIMESTAMP_MS)?;
    let rust_heartbeat =
        protocol.build_heartbeat_request(&registered_profile, FIXED_TIMESTAMP_MS)?;

    compare_request("registration", &rust_registration, &oracle.registration)?;
    compare_request("heartbeat", &rust_heartbeat, &oracle.heartbeat)?;
    Ok(())
}

fn compare_request(
    name: &str,
    rust_request: &HttpRequest,
    go_request: &GoRequest,
) -> Result<(), Box<dyn Error>> {
    if rust_request.method != go_request.method {
        return Err(io::Error::other(format!("{name}: HTTP method differs")).into());
    }
    if rust_request.url != go_request.url {
        return Err(io::Error::other(format!(
            "{name}: URL differs: Rust={:?}, Go={:?}",
            rust_request.url, go_request.url
        ))
        .into());
    }

    for header_name in [
        "accept",
        "user-agent",
        "content-type",
        "log-encode-type",
        "sdk-version",
        "passport-sdk-version",
        "x-vc-bdturing-sdk-version",
        "x-ss-dp",
    ] {
        let rust_value = header_value(rust_request, header_name).ok_or_else(|| {
            io::Error::other(format!("{name}: Rust header {header_name} is missing"))
        })?;
        let go_value = go_request.headers.get(header_name).ok_or_else(|| {
            io::Error::other(format!("{name}: Go header {header_name} is missing"))
        })?;
        if rust_value != go_value {
            return Err(io::Error::other(format!(
                "{name}: header {header_name} differs: Rust={rust_value:?}, Go={go_value:?}"
            ))
            .into());
        }
    }

    let rust_body = rust_request
        .body
        .as_deref()
        .ok_or_else(|| io::Error::other(format!("{name}: Rust body is missing")))?;
    let go_body = decode_base64(&go_request.body_base64)?;
    let go_digest = sha256_hex(&go_body);
    if go_digest != go_request.body_sha256 {
        return Err(io::Error::other(format!(
            "{name}: Go oracle body SHA-256 mismatch: calculated {go_digest}, recorded {}",
            go_request.body_sha256
        ))
        .into());
    }

    let go_stub = go_request
        .headers
        .get("x-ss-stub")
        .ok_or_else(|| io::Error::other(format!("{name}: Go X-SS-STUB header is missing")))?;
    if go_stub != &uppercase_md5(&go_body) {
        return Err(
            io::Error::other(format!("{name}: Go X-SS-STUB does not hash its body")).into(),
        );
    }
    let rust_stub = header_value(rust_request, "x-ss-stub")
        .ok_or_else(|| io::Error::other(format!("{name}: Rust X-SS-STUB header is missing")))?;
    if rust_stub != uppercase_md5(rust_body) {
        return Err(
            io::Error::other(format!("{name}: Rust X-SS-STUB does not hash its body")).into(),
        );
    }

    let go_plain = decrypt_envelope(&go_body)?;
    let rust_plain = decrypt_envelope(rust_body)?;
    if go_plain != rust_plain {
        return Err(io::Error::other(format!(
            "{name}: Go and Rust decrypted registration JSON differs"
        ))
        .into());
    }

    let identical_wire_bytes = go_body == rust_body;
    println!(
        "{name}: Go/Rust method, URL, protocol headers, X-SS-STUB body hashes and decrypted JSON match; exact encrypted body bytes identical={identical_wire_bytes}; Go SHA-256={go_digest}, Rust SHA-256={}",
        sha256_hex(rust_body)
    );
    if !identical_wire_bytes {
        println!(
            "{name}: encrypted bodies differ at the binary level, but both authenticate their own compressed payload and decrypt to identical JSON."
        );
    }
    Ok(())
}

fn header_value<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn decrypt_envelope(body: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
    let prefix = decode_hex(PREFIX_HEX)?;
    let constant = decode_hex(CONSTANT_HEX)?;
    let minimum = MAGIC.len() + prefix.len() + 16;
    if body.len() < minimum || body.get(..MAGIC.len()) != Some(MAGIC.as_slice()) {
        return Err(io::Error::other("invalid V103 envelope magic or length").into());
    }
    let prefix_end = MAGIC.len() + prefix.len();
    if body.get(MAGIC.len()..prefix_end) != Some(prefix.as_slice()) {
        return Err(io::Error::other("V103 encryption prefix differs from reference").into());
    }
    let ciphertext = &body[prefix_end..];
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(io::Error::other("V103 ciphertext is not AES-block aligned").into());
    }

    let prefix_hash = Sha512::digest(&prefix);
    let mut material = Vec::with_capacity(prefix_hash.len() + constant.len());
    material.extend_from_slice(&prefix_hash);
    material.extend_from_slice(&constant);
    let key_iv = Sha512::digest(&material);
    let decryptor = Aes128CbcDecryptor::new_from_slices(&key_iv[..16], &key_iv[16..32])
        .map_err(|_| io::Error::other("invalid V103 AES key or IV"))?;
    let mut decrypted = ciphertext.to_vec();
    let plaintext = decryptor
        .decrypt_padded_mut::<Pkcs7>(&mut decrypted)
        .map_err(|_| io::Error::other("V103 PKCS#7 padding is invalid"))?;
    if plaintext.len() < 64 {
        return Err(io::Error::other("V103 plaintext is missing its SHA-512 digest").into());
    }
    let compressed = &plaintext[64..];
    let digest = Sha512::digest(compressed);
    if plaintext[..64] != digest[..] {
        return Err(io::Error::other("V103 compressed payload SHA-512 mismatch").into());
    }
    let mut gzip = GzDecoder::new(compressed);
    let mut json = Vec::new();
    gzip.read_to_end(&mut json)?;
    Ok(json)
}

fn decode_base64(value: &str) -> Result<Vec<u8>, io::Error> {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return Err(io::Error::other("invalid base64 length"));
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3);
    let chunks = bytes.chunks_exact(4);
    let chunk_count = chunks.len();
    for (index, chunk) in chunks.enumerate() {
        let last = index + 1 == chunk_count;
        let a =
            base64_value(chunk[0]).ok_or_else(|| io::Error::other("invalid base64 first digit"))?;
        let b = base64_value(chunk[1])
            .ok_or_else(|| io::Error::other("invalid base64 second digit"))?;
        let c = if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' {
                return Err(io::Error::other("invalid base64 padding"));
            }
            None
        } else {
            Some(
                base64_value(chunk[2])
                    .ok_or_else(|| io::Error::other("invalid base64 third digit"))?,
            )
        };
        let d = if chunk[3] == b'=' {
            if !last {
                return Err(io::Error::other("invalid base64 padding"));
            }
            None
        } else {
            Some(
                base64_value(chunk[3])
                    .ok_or_else(|| io::Error::other("invalid base64 fourth digit"))?,
            )
        };
        if c.is_none() && d.is_some() {
            return Err(io::Error::other("invalid base64 padding order"));
        }
        let bits = (u32::from(a) << 18)
            | (u32::from(b) << 12)
            | (u32::from(c.unwrap_or(0)) << 6)
            | u32::from(d.unwrap_or(0));
        output.push((bits >> 16) as u8);
        if c.is_some() {
            output.push((bits >> 8) as u8);
        }
        if d.is_some() {
            output.push(bits as u8);
        }
    }
    Ok(output)
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_hex(value: &str) -> Result<Vec<u8>, io::Error> {
    if value.len() % 2 != 0 {
        return Err(io::Error::other("invalid hex length"));
    }
    let mut output = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let high = hex_value(pair[0]).ok_or_else(|| io::Error::other("invalid hex digit"))?;
        let low = hex_value(pair[1]).ok_or_else(|| io::Error::other("invalid hex digit"))?;
        output.push((high << 4) | low);
    }
    Ok(output)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn sha256_hex(value: &[u8]) -> String {
    Sha256::digest(value)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn uppercase_md5(value: &[u8]) -> String {
    Md5::digest(value)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect()
}
