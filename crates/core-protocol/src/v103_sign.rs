//! Pure-Rust built-in V103 request signing backend.
//!
//! Implements the Legacy, MobileSignV3, and PlaybackV5 signature families with
//! zero additional external dependencies and `#![forbid(unsafe_code)]`.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use aes::Aes128;
use aes::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};
use core_model::{CoreError, ErrorCode};
use md5::{Digest, Md5};

use crate::signing::{Signature, SignatureBackend, SigningFamily, SigningInput};
use crate::transport::{CancellationToken, parse_absolute_url};

const APP_ID: &str = "8662";
const CHANNEL_ID: &str = "1588093228";
const GORGON_SDK_VERSION: u32 = 67_503_104;
const PLAYBACK_LICENSE_ID: &str = "1611921764";
const PLAYBACK_V5_LICENSE: &str = "646637794";
const V103_VERSION_NAME: &str = "7.3.9.32";
const V103_PLAYBACK_VIDEO_TAB_PATH: &str = "/reading/bookapi/video_tab/video_model/v1/";

const SBOX_B64: &str = "+n0Ia5xZs0sEXznQOEqRmQBnpiCf9U2Ccybu3xhmgzOAAxn72f6uqqmwUsYL83klTni0NqxdGieeiNu9PGPsSRXBMB/cuFbUbM3KCUPINaPvHvSW0vwOcnuUhNHqRVpiAj/TEoE0K91+5ijypUYTATsh9mE3KSoN7Yyvv51cuyR2D3XkU4nhmI2xmmVwT1RMWKtub4sjxAcRDLrPoKSO2AU9FLLadMPX577Wf95IFj6FkKFVt3dCIsmGUC4X+WQxLJvxbRxEaOPpqJOXyzJX6+Vxaq3AzMfF/WAdoi1Hp+JRaV56zgpBtpWP97mH4DoGEIq1+FvV8LyS/3wvwugbQOwb2r26mJEMsiuDQTRn+wrYdrVGBVlhI3WQhyrjUBVMrLF5667llUcEaPCGPVGLD8qO5LlO8hKCvA7V9+8oJc9bXelqVQLhM76T5/WtnT45JKji+hdX0HoNCDDWuKON/QeaxB5uImSX0h2wv0VmP2zd2yeApxHcpsVS+MC2yFwAc2B7oBkTqsk1SEvTpM2fmfMQREBUfin0Bh+iq6EvPPavhWI2IX9e3yAas7Tm/3KEj2UmlFp36kN4x0rMLBRrxuh0U/zUHM4xcAMYjJY4MonxOl/X+alpt2M3WMI7w3HLnpIBigtNiJu7T21v4P6lSd5WFgntnMEt7oF92XzRLkJbTcGmXepE/UVOG6E/0YnhfS+q26utWcuxzpooyeD2cDlK1/8w9d28VzsRjbLuALbmGlp8+d7EzS6Au7lMpZ+ECMZvQmzwJ+eLOpxR+2chdUExp8ogQyq3v9l68rX4jCwjg0+PYKAEEzcU4wHFY2ZcdIHfWL1okD3SszT0GZMyKdZJrg1L2AeerB4tC0C4crp2EHGo5FYdSP7lwkeR2ocmnR+Ia8CYviUJlzOjhRZef9xuVOn3qcjow3fQgivsAmKKkg4+sA8F8/GWeDiGNhg8JM8KtFPMYWWkx5TVFX5t73kiNRJqjlIGVXtGZFCV4gzt0xcDopuZ6xz8r9Rzafpf9ywev8jh8592gHFIqpStZPuJxmDDMrNN0uBE3V+oscdoIzTJbRJ/t+sVvqnReJOgDJKk10fjisJwqyZBmnmn2BSFj8BvVtCMEbkuPOKdzw7eA11GPs04Qw8zWtkaZWwiO/wwpojqN6K0jY5RnNZA7vn4hPSul+nKCkVnVwQvg1zVxcSCtqORmB9KrJaBbssbCQivGJVJfVTt+hYxOtq4ZvWl8f4QAQZ0zGPffCgl9s6yT4vlvIdpu4YhBwA25wtQWZsc6GJYGWHyvSdeuh3mmUI9DSq13Fsp8C1MU3tqc04/df9LoTUXVXI5INOw/e8C7Hd+5CvbkMEFnnrUUmskEw==";

const BRANCH2_ORDERS_HEX: &str = concat!(
    "0f0704000908030a060b050d0e010c020f05080c0009020103070e060b0a0d04",
    "060500070c000a04080f010b0d09020e060b02050403080101070a000d0c090e",
    "0d070e0f0b0208030c0509010004060a0d0902060f0b0a040807000c0503010e",
    "0c090f07060f030e020d0405010b0a000c050a090e0802040407030f01060b00",
    "0b0f0408020a0700090d06010e03050c0b060a0508020c03070f0e090d000104",
    "0906080f050800040a0b030d01020c0e090d0c0604070a03030f00080105020e",
    "01000d0f090a0b0e0402080703060c0501080a0c0f0905060b000304020e070d",
    "04080f000c0f0e0d0a01060207090503040205080d0b0a0606000e0f070c0903",
    "0a08040f000b01060d0c0709030e05020a070b050f00020e0108030d0c060904",
    "0d070f08050f06040b0a0e0c090002030d0c020704010b0e0e08060f09050003"
);

const MEDUSA_SIGN_KEY_HEX: &str =
    "8ebdfa3806ecc5cee79423e6029ed82540bc2218bb7eaef71cb691f7aa8aa2f5";
const MEDUSA_AES_KEY_HEX: &str = "f1593376766ea98d34f31b057a9d5be4";
const MEDUSA_AES_IV_HEX: &str = "1fe109a4125283f418de9e051a969e12";
const MEDUSA_FIXED1_HEX: &str = "f7e85ffad7d7dc3bd62ac87057cf6118";
const MEDUSA_VERSION_HEX: &str = "03000000f7e85ffad7d7dc3bd62ac87057cf6118";

const ARGUS_SIGN_KEY_HEX: &str = "fc78e0a9657a0c748ce51559903ccf03510e51d3cff232d71343e88a321c5304";
const ARGUS_AES_KEY_HEX: &str = "d31e3718288a1027baab59f146a09a9c";
const ARGUS_AES_IV_HEX: &str = "ea180a0336ed352fcd24e4d50018ae54";
const ARGUS_MASK: [u8; 8] = [0xf2, 0xf7, 0xfc, 0xff, 0xf2, 0xf7, 0xfc, 0xff];
const ARGUS_TAIL: [u8; 9] = [0xea, 0xfb, 0x2c, 0xfe, 0x85, 0x68, 0x51, 0x91, 0x54];

const PLAYBACK_V5_MAGIC_HEX: &str = "2d4b4fca49750d433fb5ae2c226dcc56";
const PLAYBACK_V5_SIGN_KEY_HEX: &str =
    "b23c2a470a20d105dc3f8c4438f8272ed46d6c89ffdcdedd5108698d26e9489d";
const PLAYBACK_V5_SBOX_HEX: &str = concat!(
    "53290fe9e51f316f90f74a7e034d367784ab49237cd0135cdc632c322fd3be0e2624a417ecd9151a7ff64f60730a87f9445ec6ada2f865d22b696c4188f24c0d",
    "f37b75510b939f6bc2fe6883e68bc8c722181ba0bdb08c9871b50c9a16b46eea8eed20ba4b8a14e0fcf1468dbbef05a93e5a9d7dcf06898635c1fd99f5de287a",
    "80c594daaab19b6279fbd75070cb52eb2555c456e39e7839853874e2f0013ac0b64742d8ca10e4b79c955de8b843ce4ed464a6a72ed508091c92e7b3eedd1e1d",
    "d12afac321618fa3d65f9167c982f43d66a53c6a1997585b346dbf9672ff37cdbc073b2dae11453304df00815476b2a13fccdb30b957a8acafe1274002485912",
    "38922563e36406d37a24100b7902a028044e218453c2a399199c9d13dc40c55ba67e502273850ebdc1a2e2188b8f2d9e3cb909b8c46a2a9f4a6dd93007eafa65",
    "b7b3a881aa908cc74f0ad76bbbb58617c37012ca05a469fd44e62eecf1e4272ce860c0ae5eadf99b20d8f0234174006f3f110d7657d01645d4eff8f71471cbfe",
    "1cb2f52648727bf3c9de55153e031b4d61757db63dbf7782eeafe9018a8891362fb14759ac32bab03b349aeb5a377c5156be4c8dfbe13a684bda39cf836697c8",
    "94545fe0f2491acea9fc6252f4ff1e0fe72bd2df6e67a7f635e5bcc6d1a5dd951d89960887a18eb40c785cdb1f80ed42299333ab98cdd67f316cd54346585dcc",
    "d759fb722789b08807cc0fda293f7e5e1819bb0353517020b31d3d00374952bea2c421e862040a9ec892a05b266b7a0d0cc316f483b81af39715657ffe32ad8d",
    "e0c13077646035236ee5363e5f900e9a7cf850a81cd9960b6df73317226f99eaa6fff15cec34acb98246639b918ab2851466a7cdfc4ad1b52c2ae95a58d3734e",
    "47ddd5b7560193f644ef9c408b7dee39b4d6aabf4de761e3252d4c7ba3843187745d55e6a5db05d42b45caed43c0c5d0b64bfa9d94a4a9d8f2f0e1a108dcfd28",
    "8fd2bc1fc7bd675412138169cb09249875ba3b68cfb11180afae104fc9789571c6dfce02413886796ae21e3c488cc21b9f423a066c2eabf98e2fdeeb5776e4f5",
    "d09a515ba58cbbab3e37b09fd4f6d9244df80512e84cd7956be301cf64f1429d58577cc241f3a2c655144f81aaf95a4e108da894b38970561ae9002619fbbac9",
    "1fa922ed202bfc62cb08e0de2a7f3631435f8b47c8a3c563b4db4071ce74c46da6fa696a9e282d1e825d663b93bfd56c48dce1884bb10fccea063929f746443f",
    "d830a4232e53da21a1f2d1bdfebc3a02c10a1b8ad31d04fd616590d272ac737e98eb33af60528716bee78ec0ee8699031177277d9cff32542c67caf5f4459168",
    "1335ae0e178f3409a7803db83892dde5b9b7f0c750e24aef077badd678a09b850b84ec1597e4963cb5e675df1c0d6fb618496ecd76c35c798325590c2fb27a5e"
);

const AES_CON2: [[usize; 4]; 4] = [[1, 0, 2, 3], [2, 0, 3, 1], [0, 1, 3, 2], [1, 0, 2, 3]];
const AES_ORDER: [[usize; 16]; 4] = [
    [0, 9, 14, 11, 4, 13, 2, 7, 8, 1, 6, 15, 12, 5, 10, 3],
    [0, 9, 14, 15, 4, 13, 2, 7, 8, 1, 6, 3, 12, 5, 10, 11],
    [0, 9, 14, 7, 4, 13, 2, 11, 8, 1, 6, 3, 12, 5, 10, 15],
    [0, 9, 14, 11, 4, 13, 2, 7, 8, 1, 6, 15, 12, 5, 10, 3],
];
const AES_INIT_WORD: [u32; 4] = [0xca02_5ddc, 0x823d_c546, 0xc942_0583, 0xc298_225f];

const BRANCH0_IV: [u32; 6] = [
    0xc4a7_8580,
    0xb3c0_fd39,
    0xc58c_5686,
    0xc9aa_3ba7,
    0xf5a7_adf2,
    0x963c_2ed1,
];
const BRANCH0_TT: [u32; 64] = [
    0xebb6_4faf,
    0x07aa_dcc2,
    0xcf31_87bf,
    0xe011_38ff,
    0x6d0b_fcff,
    0x5a30_a3be,
    0xb41a_d638,
    0x3418_0eb8,
    0xf233_eb6f,
    0xb1a5_84cc,
    0xccc3_0dc7,
    0x47d1_db51,
    0xd556_53de,
    0x70a8_4fa1,
    0x5747_3c12,
    0xf76f_0288,
    0x2c07_7f0a,
    0xda0d_cad0,
    0xfbb8_6f6c,
    0xfdc4_cf00,
    0x688a_020d,
    0xe676_c6a6,
    0x8cd6_338b,
    0x1a3c_8d0e,
    0xcce8_b06b,
    0x6ad0_ed0b,
    0xa052_2717,
    0xdc71_ac83,
    0x2285_db71,
    0xd5b4_dda6,
    0x736f_8650,
    0x6560_306c,
    0x617c_e2a6,
    0xe423_417e,
    0x0a40_e143,
    0x544e_4032,
    0x88df_fb2a,
    0x716c_1ae0,
    0x4c46_7a88,
    0x05b2_3bb3,
    0xe1d0_b866,
    0xbaa3_dcb8,
    0xae33_74d3,
    0xc338_1a50,
    0x1702_f75b,
    0xfe6d_a368,
    0xf0b4_cf48,
    0x4e0f_fbb8,
    0x72aa_d10d,
    0x26c5_3a3d,
    0xf2bc_e0f6,
    0xb455_7581,
    0x4a25_7fdd,
    0x8c31_82a2,
    0xab0b_3b86,
    0x3d5d_fb14,
    0x4f10_3634,
    0xd37b_52d7,
    0x444e_ff16,
    0xeb0a_33d1,
    0x6ca8_6f6e,
    0x0028_4ba7,
    0x0838_7cfa,
    0x5fb3_7586,
];
const BRANCH0_INIT: [u32; 8] = [
    0x7aba_4fc8,
    0x6716_6507,
    0x6403_fa00,
    0x340f_512f,
    984_304_912,
    3_005_047_866,
    2_874_125_293,
    2_152_413_264,
];
const BRANCH0_ROUNDS: [[u32; 11]; 6] = [
    [101, 5, 7, 6, 3, 2, 1, 0, 5, 4, 3],
    [96, 0, 6, 7, 5, 3, 2, 1, 5, 4, 4],
    [96, 7, 6, 2, 1, 4, 0, 5, 4, 3, 5],
    [99, 3, 6, 2, 4, 5, 1, 0, 0, 7, 6],
    [96, 0, 5, 6, 7, 3, 1, 2, 5, 4, 4],
    [100, 2, 0, 3, 5, 4, 6, 7, 2, 1, 5],
];
const BRANCH2_SV: [u32; 64] = [
    0xa7ae_fe20,
    0x7149_f1d6,
    0x47e4_ca07,
    0xe9b5_8f67,
    0x93b9_24de,
    0xc614_d0f5,
    0x38af_e0ef,
    0xb2bb_ad73,
    0xe244_44c3,
    0x9d3a_ec9b,
    0xdf7b_37e4,
    0xd8b1_6d40,
    0xf8ac_31b8,
    0x76b9_a90b,
    0x31d8_33ee,
    0x953f_ce64,
    0x3535_95a4,
    0x4609_c13b,
    0x3692_5008,
    0x8c6d_0925,
    0x5df5_c177,
    0x1cfb_f52b,
    0x8a4f_a7f0,
    0x114c_a35e,
    0x8193_f984,
    0x7a7a_8733,
    0x316a_b4d5,
    0x3c20_cfc9,
    0xa6d8_4453,
    0x3a18_500c,
    0x798e_c47a,
    0x97a7_6b28,
    0x66c4_ff96,
    0x5171_6443,
    0x0dd2_fc3b,
    0xb569_6da7,
    0xbbeb_3ac5,
    0x5c53_d204,
    0xd326_08ce,
    0x7279_b9ec,
    0xf418_8ecf,
    0xf7d7_93db,
    0x332c_c491,
    0xab76_ae15,
    0x9beb_e727,
    0x18a0_1384,
    0x5be9_f8a7,
    0x5f90_a754,
    0x39b6_63c0,
    0x3667_3c83,
    0x7c92_f514,
    0x9d7d_94d7,
    0xe2e8_d9aa,
    0x5f7e_9ea9,
    0x7abd_4551,
    0x569e_05da,
    0x40a2_5632,
    0x3df5_a9a5,
    0xbab3_7d80,
    0x4542_86dc,
    0x3f5d_4e78,
    0x03d7_b75d,
    0xb1fe_4af7,
    0xa5ab_26a3,
];

#[derive(Clone, Copy, Debug, Default)]
struct Entropy {
    env_launch: i64,
    env_pid: i64,
    now_secs: i64,
    message_random: u32,
    random: u32,
    packed_random: u32,
    gorgon_random: u32,
    helios_random: u32,
    argus_nonce: u32,
    ladon_nonce: u32,
}

#[derive(Clone, Debug)]
struct PlaybackV5State {
    started: i64,
    nonce: String,
}

/// Process-lifetime V103 built-in signature backend. Reuse one instance per
/// client so PlaybackV5 process start time and nonce remain stable across calls.
#[derive(Debug, Default)]
pub struct V103BuiltinSignatureBackend {
    v5_state: Mutex<Option<PlaybackV5State>>,
}

impl V103BuiltinSignatureBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn compute_x_ss_stub(body: Option<&[u8]>) -> Option<String> {
        let bytes = body?;
        if bytes.is_empty() {
            return None;
        }
        Some(hex_upper(&md5_raw(bytes)))
    }

    fn playback_v5_state(&self, now_millis: i64) -> Result<PlaybackV5State, CoreError> {
        let mut guard = match self.v5_state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let mut raw_nonce = [0u8; 18];
        getrandom::getrandom(&mut raw_nonce)
            .map_err(|_| CoreError::new(ErrorCode::SignerUnavailable, "signer.v5.entropy"))?;
        let state = PlaybackV5State {
            started: now_millis,
            nonce: base64_raw_url_encode(&raw_nonce),
        };
        *guard = Some(state.clone());
        Ok(state)
    }
}

impl SignatureBackend for V103BuiltinSignatureBackend {
    fn sign(
        &self,
        input: &SigningInput,
        cancel: &CancellationToken,
    ) -> Result<Signature, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "signer.builtin"));
        }
        let parsed = parse_absolute_url(&input.url)
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.builtin.url"))?;
        if parsed.scheme != "https" || parsed.authority.is_empty() {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.builtin.https",
            ));
        }
        let base_url = format!("{}://{}{}", parsed.scheme, parsed.authority, parsed.path);
        let (signed_query, upstream_headers) = match input.family {
            SigningFamily::Legacy => {
                if input.method == "GET" && input.body.as_ref().is_some_and(|body| !body.is_empty())
                {
                    return Err(CoreError::new(
                        ErrorCode::SignatureInvalid,
                        "signer.builtin.get_body",
                    ));
                }
                let (pairs, ticket_ms) = split_v103_signing_query(&parsed.query)?;
                let body = if input.method == "GET" {
                    None
                } else {
                    input.body.as_deref()
                };
                sign_legacy_request(
                    &parsed.path,
                    &pairs,
                    ticket_ms,
                    &input.profile.device_id,
                    V103_VERSION_NAME,
                    body,
                    None,
                )?
            }
            SigningFamily::MobileSignV3 => {
                if input.method == "GET" && input.body.as_ref().is_some_and(|body| !body.is_empty())
                {
                    return Err(CoreError::new(
                        ErrorCode::SignatureInvalid,
                        "signer.builtin.get_body",
                    ));
                }
                let (pairs, ticket_ms) = split_v103_signing_query(&parsed.query)?;
                let body = if input.method == "GET" {
                    None
                } else {
                    input.body.as_deref()
                };
                sign_request_v3(
                    &base_url,
                    &pairs,
                    ticket_ms,
                    &input.profile.device_id,
                    V103_VERSION_NAME,
                    body,
                    None,
                )?
            }
            SigningFamily::PlaybackV5 => {
                let (pairs, now_ms) = split_v103_playback_query(&parsed.query)?;
                let body = if input.method == "GET" {
                    if input.body.as_ref().is_some_and(|b| !b.is_empty()) {
                        return Err(CoreError::new(
                            ErrorCode::SignatureInvalid,
                            "signer.builtin.v5_get_body",
                        ));
                    }
                    if parsed.path == V103_PLAYBACK_VIDEO_TAB_PATH {
                        Some(&[][..])
                    } else {
                        None
                    }
                } else {
                    input.body.as_deref()
                };
                let state = self.playback_v5_state(now_ms)?;
                sign_playback_v5(&state, &pairs, now_ms, body, None)?
            }
        };
        if cancel.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "signer.builtin"));
        }

        let mut headers = Vec::with_capacity(upstream_headers.len());
        let mut required_present = [false; 6];
        for (name, value) in upstream_headers {
            let lower = name.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "accept"
                    | "content-type"
                    | "x-ss-stub"
                    | "x-xs-from-web"
                    | "x-vc-bdturing-sdk-version"
            ) || value.trim().is_empty()
            {
                continue;
            }
            match lower.as_str() {
                "x-gorgon" => required_present[0] = true,
                "x-helios" => required_present[1] = true,
                "x-medusa" => required_present[2] = true,
                "x-khronos" => required_present[3] = true,
                "x-ladon" => required_present[4] = true,
                "x-argus" => required_present[5] = true,
                _ => {}
            }
            headers.push((name, value));
        }
        if !required_present.into_iter().all(|present| present) {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.builtin.incomplete_headers",
            ));
        }

        Ok(Signature {
            url: format!("{base_url}?{signed_query}"),
            headers,
        })
    }
}

// ---------------------------------------------------------------------------
// Primitives & SM3 (GM/T 0004-2012)
// ---------------------------------------------------------------------------

#[inline]
fn rol32(value: u32, count: u32) -> u32 {
    value.rotate_left(count & 31)
}

#[inline]
fn ror32(value: u32, count: u32) -> u32 {
    value.rotate_right(count & 31)
}

#[inline]
fn ror64(value: u64, count: u64) -> u64 {
    value.rotate_right((count & 63) as u32)
}

#[inline]
fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

#[inline]
fn md5_raw(value: &[u8]) -> [u8; 16] {
    let digest = Md5::digest(value);
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest);
    out
}

fn get_iv(iv: u32, data: &[u8]) -> u32 {
    let mut value = iv;
    for (index, &byte) in data.iter().enumerate() {
        if index & 1 == 0 {
            value = (value >> 4) ^ value ^ (value << 6) ^ u32::from(byte);
        } else {
            let inner = (value >> 7) ^ value ^ (u32::from(byte) | (value << 12));
            value = !inner;
        }
    }
    value
}

fn sum_md5(data: &[u8]) -> u32 {
    let mut check = 0x2022_0420_u32;
    for (index, &byte) in data.iter().take(12).enumerate() {
        let temp = if index & 1 == 0 {
            let t = (check >> 3) ^ check;
            check = u32::from(byte) ^ (check << 7);
            t
        } else {
            let t = (check >> 5) ^ check;
            check = !(u32::from(byte) | (check << 11));
            t
        };
        check ^= temp;
    }
    (check | 4) ^ 0x0100_0000
}

fn sm3_sum(msg: &[u8]) -> [u8; 32] {
    let mut h = [
        0x7380_166f_u32,
        0x4914_b2b9,
        0x1724_42d7,
        0xda8a_0600,
        0xa96f_30bc,
        0x1631_38aa,
        0xe38d_ee4d,
        0xb0fb_0e4e,
    ];
    let padded = sm3_pad(msg);
    let mut w = [0u32; 68];
    let mut wp = [0u32; 64];
    for block in padded.chunks_exact(64) {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *word =
                u32::from_be_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
        }
        for j in 16..68 {
            let x = w[j - 16] ^ w[j - 9] ^ rol32(w[j - 3], 15);
            w[j] = sm3_p1(x) ^ rol32(w[j - 13], 7) ^ w[j - 6];
        }
        for j in 0..64 {
            wp[j] = w[j] ^ w[j + 4];
        }
        let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
        let (mut e, mut f, mut g, mut hh) = (h[4], h[5], h[6], h[7]);
        for j in 0..64 {
            let tj = if j < 16 { 0x79cc_4519_u32 } else { 0x7a87_9d8a };
            let ss1 = rol32(
                rol32(a, 12)
                    .wrapping_add(e)
                    .wrapping_add(rol32(tj, j as u32)),
                7,
            );
            let ss2 = ss1 ^ rol32(a, 12);
            let tt1 = sm3_ff(j, a, b, c)
                .wrapping_add(d)
                .wrapping_add(ss2)
                .wrapping_add(wp[j]);
            let tt2 = sm3_gg(j, e, f, g)
                .wrapping_add(hh)
                .wrapping_add(ss1)
                .wrapping_add(w[j]);
            d = c;
            c = rol32(b, 9);
            b = a;
            a = tt1;
            hh = g;
            g = rol32(f, 19);
            f = e;
            e = sm3_p0(tt2);
        }
        h[0] ^= a;
        h[1] ^= b;
        h[2] ^= c;
        h[3] ^= d;
        h[4] ^= e;
        h[5] ^= f;
        h[6] ^= g;
        h[7] ^= hh;
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sm3_pad(msg: &[u8]) -> Vec<u8> {
    let bit_len = (msg.len() as u64).wrapping_mul(8);
    let mut out = Vec::with_capacity(msg.len() + 72);
    out.extend_from_slice(msg);
    out.push(0x80);
    while (out.len() + 8) % 64 != 0 {
        out.push(0);
    }
    out.extend_from_slice(&bit_len.to_be_bytes());
    out
}

#[inline]
fn sm3_ff(j: usize, x: u32, y: u32, z: u32) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (x & z) | (y & z)
    }
}

#[inline]
fn sm3_gg(j: usize, x: u32, y: u32, z: u32) -> u32 {
    if j < 16 {
        x ^ y ^ z
    } else {
        (x & y) | (!x & z)
    }
}

#[inline]
fn sm3_p0(x: u32) -> u32 {
    x ^ rol32(x, 9) ^ rol32(x, 17)
}

#[inline]
fn sm3_p1(x: u32) -> u32 {
    x ^ rol32(x, 15) ^ rol32(x, 23)
}

// ---------------------------------------------------------------------------
// Minimal Protobuf Encoding
// ---------------------------------------------------------------------------

fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    while value > 127 {
        out.push(((value & 127) as u8) | 128);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

fn proto_key(tag: u32, wire: u8) -> Vec<u8> {
    varint((u64::from(tag) << 3) | u64::from(wire))
}

fn proto_bytes(tag: u32, body: &[u8]) -> Vec<u8> {
    if body.is_empty() {
        return Vec::new();
    }
    let mut out = proto_key(tag, 2);
    out.extend_from_slice(&varint(body.len() as u64));
    out.extend_from_slice(body);
    out
}

fn proto_string(tag: u32, value: &str) -> Vec<u8> {
    proto_bytes(tag, value.as_bytes())
}

fn proto_sint(tag: u32, value: i64) -> Vec<u8> {
    let mut out = proto_key(tag, 0);
    out.extend_from_slice(&varint(zigzag(value)));
    out
}

fn proto_float(tag: u32, value: f32) -> Vec<u8> {
    let mut out = proto_key(tag, 5);
    out.extend_from_slice(&value.to_bits().to_le_bytes());
    out
}

fn pb_varint(tag: u32, value: u64) -> Vec<u8> {
    let mut out = proto_key(tag, 0);
    out.extend_from_slice(&varint(value));
    out
}

fn pb_bytes(tag: u32, body: &[u8]) -> Vec<u8> {
    let mut out = proto_key(tag, 2);
    out.extend_from_slice(&varint(body.len() as u64));
    out.extend_from_slice(body);
    out
}

fn pb_string(tag: u32, value: &str) -> Vec<u8> {
    pb_bytes(tag, value.as_bytes())
}

// ---------------------------------------------------------------------------
// F13 Hash (Branch 0 / 1 / 2)
// ---------------------------------------------------------------------------

fn branch_of(query: &[u8], body_md5: &[u8], ts: &[u8]) -> u32 {
    let iv = get_iv(get_iv(get_iv(0x2023_0928, query), body_md5), ts);
    let low = iv & 15;
    low - ((low * 171) >> 9) * 3
}

fn hash_f13(
    query_sm3: &[u8],
    body_md5: &[u8],
    ts: &[u8],
    khronos: u32,
) -> Result<Vec<u8>, CoreError> {
    let iv = get_iv(get_iv(get_iv(0x2023_0928, query_sm3), body_md5), ts);
    let low = iv & 15;
    let iv_v0 = (low * 171) >> 9;
    let branch = low - iv_v0 * 3;
    if branch == 2 {
        return branch2_f13(iv, query_sm3, body_md5, ts, khronos);
    }
    if branch != 0 {
        let mut out = Vec::with_capacity(36);
        out.extend_from_slice(&query_sm3[..16]);
        out.extend_from_slice(body_md5);
        let mut summed = Vec::with_capacity(query_sm3.len() + body_md5.len());
        summed.extend_from_slice(query_sm3);
        summed.extend_from_slice(body_md5);
        out.extend_from_slice(&sum_md5(&summed).to_le_bytes());
        return Ok(out);
    }
    Ok(branch0_f13(query_sm3, body_md5, ts, khronos, iv_v0))
}

fn expand_words(data: &[u8]) -> Vec<u32> {
    let mut di = Vec::with_capacity(128);
    for chunk in data.chunks_exact(4) {
        di.push(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    if di.len() < 16 {
        di.resize(16, 0);
    }
    let mut di0 = di[0];
    for i in 0..112 {
        let di1 = di[i + 1];
        let di14 = di[i + 14];
        let r1 = rol32(di1, 14) ^ rol32(di1, 25) ^ (di1 >> 3);
        let r2 = rol32(di14, 13) ^ rol32(di14, 15) ^ (di14 >> 10);
        di.push(
            di0.wrapping_add(di[i + 9])
                .wrapping_add(r1)
                .wrapping_add(r2),
        );
        di0 = di1;
    }
    di
}

fn mix_rounds(
    mut state: [u32; 8],
    rounds: [u32; 11],
    di: &[u32],
    tt: &[u32; 64],
    iv_v1: u32,
) -> [u32; 8] {
    let idx = |k: usize| rounds[k] as usize;
    for i in 0..rounds[0] {
        let base = iv_v1.wrapping_add(i);
        let w = di[(base & 127) as usize];
        let s1 = state[idx(1)];
        let s2 = state[idx(2)];
        let s3 = state[idx(3)];
        let s4 = state[idx(4)];
        let s5 = state[idx(5)];
        let s6 = state[idx(6)];
        let s7 = state[idx(7)];
        let n1 = ((s3 ^ s4) & s1) ^ s3;
        let n2 = rol32(s1, 26) ^ rol32(s1, 21) ^ rol32(s1, 7);
        let n4 = w
            .wrapping_add(n1)
            .wrapping_add(n2)
            .wrapping_add(tt[(base & 63) as usize])
            .wrapping_add(s5);
        let n5 = rol32(s2, 30) ^ rol32(s2, 19) ^ rol32(s2, 10);
        let n6 = (s2 & s6) | ((s2 | s6) & s7);
        let n7 = n5.wrapping_add(n6);
        let old = state[idx(9)];
        state.rotate_right(1);
        state[idx(10)] = n7.wrapping_add(n4);
        state[idx(8)] = old.wrapping_add(n4);
    }
    state
}

fn branch0_f13(query_sm3: &[u8], body_md5: &[u8], ts: &[u8], khronos: u32, iv_v0: u32) -> Vec<u8> {
    let iv_idx = (iv_v0 as usize).min(BRANCH0_IV.len() - 1);
    let iv_v1 = BRANCH0_IV[iv_idx];
    let count_v1 = iv_v1.wrapping_add(khronos).wrapping_add(1) & 255;
    let count_v2 = iv_v1.wrapping_add(khronos);
    let mut tt = [0u32; 64];
    for (slot, &v) in tt.iter_mut().zip(BRANCH0_TT.iter()) {
        *slot = ror32(v, count_v1);
    }
    let n0 = count_v2.wrapping_add(2) & 7;
    let seed = [0xfa_u8, 0x45, 0x61, 0xd7];
    let mut pad = [0u8; 4];
    for (slot, &v) in pad.iter_mut().zip(seed.iter()) {
        let combined = u16::from(v) | (u16::from(v) << 8);
        *slot = ((combined >> n0) & 255) as u8;
    }
    let mut data = Vec::with_capacity(64);
    data.extend_from_slice(query_sm3);
    data.extend_from_slice(body_md5);
    data.extend_from_slice(ts);
    data.extend_from_slice(&pad);
    data.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xa0]);
    let di = expand_words(&data);
    let mut init = [0u32; 8];
    for (slot, &v) in init.iter_mut().zip(BRANCH0_INIT.iter()) {
        *slot = ror32(v, count_v2 & 31);
    }
    let d = mix_rounds(init, BRANCH0_ROUNDS[iv_idx], &di, &tt, iv_v1);
    let mut ret = [0u8; 32];
    for i in 0..8 {
        ret[i * 4..i * 4 + 4].copy_from_slice(&d[i].wrapping_add(init[i]).to_be_bytes());
    }
    for i in 0..16 {
        ret[i] ^= ret[16 + i];
    }
    let mut out = Vec::with_capacity(20);
    out.extend_from_slice(&ret[..16]);
    out.extend_from_slice(&sum_md5(&ret[..16]).to_le_bytes());
    out
}

#[allow(clippy::too_many_arguments)]
fn md5_v3_step(
    kind: u32,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    m: u32,
    shift: u32,
    constant: u32,
) -> u32 {
    let f = match kind {
        0 => (b & c) | (!b & d),
        1 => (b & d) | (c & !d),
        2 => b ^ c ^ d,
        _ => c ^ (b | !d),
    };
    b.wrapping_add(rol32(
        a.wrapping_add(f).wrapping_add(m).wrapping_add(constant),
        shift,
    ))
}

fn md5_sum_v3(message: &[u8], count_v2: u32, orders: &[u8], count_v1: u32) -> Vec<u8> {
    let mut sv = [0u32; 64];
    for (slot, &v) in sv.iter_mut().zip(BRANCH2_SV.iter()) {
        *slot = ror32(v, count_v1);
    }
    let start = [
        ror32(0x79e0_f2fb, count_v2),
        ror32(0xc8b5_2570, count_v2),
        ror32(0xebc2_f8cd, count_v2),
        ror32(0x7c10_4d93, count_v2),
    ];
    let end_count = count_v2.wrapping_add(6) & 255;
    let end = [
        ror32(0x19be_4866, end_count),
        ror32(0xe859_86b4, end_count),
        ror32(0xe19b_326e, end_count),
        ror32(0x71d1_d7d4, end_count),
    ];
    let mut m = [0u32; 16];
    for (i, slot) in m.iter_mut().enumerate() {
        let off = i * 4;
        *slot = u32::from_le_bytes([
            message[off],
            message[off + 1],
            message[off + 2],
            message[off + 3],
        ]);
    }
    let (mut a, mut b, mut c, mut d) = (start[0], start[1], start[2], start[3]);
    let rounds: [(u32, [u32; 16], usize); 4] = [
        (
            0,
            [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22],
            0,
        ),
        (
            1,
            [5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20],
            16,
        ),
        (
            2,
            [4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23],
            32,
        ),
        (
            3,
            [6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21],
            48,
        ),
    ];
    for (kind, shifts, offset) in rounds {
        for (i, &shift) in shifts.iter().enumerate() {
            let w = m[usize::from(orders[offset + i])];
            let k = sv[offset + i];
            match i & 3 {
                0 => a = md5_v3_step(kind, a, b, c, d, w, shift, k),
                1 => d = md5_v3_step(kind, d, a, b, c, w, shift, k),
                2 => c = md5_v3_step(kind, c, d, a, b, w, shift, k),
                _ => b = md5_v3_step(kind, b, c, d, a, w, shift, k),
            }
        }
    }
    let mut ret = Vec::with_capacity(20);
    ret.extend_from_slice(&(start[0].wrapping_add(a) ^ end[0]).to_le_bytes());
    ret.extend_from_slice(&(start[1].wrapping_add(b) ^ end[1]).to_le_bytes());
    ret.extend_from_slice(&(start[2].wrapping_add(c) ^ end[2]).to_le_bytes());
    ret.extend_from_slice(&(start[3].wrapping_add(d) ^ end[3]).to_le_bytes());
    let tail = sum_md5(&ret).to_le_bytes();
    ret.extend_from_slice(&tail);
    ret
}

fn branch2_f13(
    iv: u32,
    query_sm3: &[u8],
    body_md5: &[u8],
    ts: &[u8],
    khronos: u32,
) -> Result<Vec<u8>, CoreError> {
    let v = (iv & 13).wrapping_mul(86);
    let iv_v0 = ((v >> 15) & 255).wrapping_add((v >> 8) & 255);
    let n1s = [
        0x8980_f29b_u32,
        0xeb54_9c7f,
        0xb087_26db,
        0xd40c_b5e6,
        0xe8f5_59e4,
    ];
    let n1 = n1s[(iv_v0 as usize).min(n1s.len() - 1)];
    let count_v1 = n1.wrapping_add(khronos).wrapping_add(1) & 255;
    let count_v2 = n1.wrapping_add(khronos);
    let shift = count_v2.wrapping_add(5) & 7;
    let seed = [0x84_u8, 0x96, 0x77, 0x9d, 0xd4, 0x15, 0x0b, 0xf8];
    let mut pad = [0u8; 8];
    for (slot, &value) in pad.iter_mut().zip(seed.iter()) {
        let combined = u16::from(value) | (u16::from(value) << 8);
        *slot = ((combined >> shift) & 255) as u8;
    }
    let mut input = Vec::with_capacity(64);
    input.extend_from_slice(query_sm3);
    input.extend_from_slice(body_md5);
    input.extend_from_slice(ts);
    input.extend_from_slice(&pad);
    input.extend_from_slice(&[0xa0, 0x01, 0x00, 0x00]);
    static BRANCH2_ORDERS: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let all = BRANCH2_ORDERS
        .get_or_init(|| decode_hex(BRANCH2_ORDERS_HEX).ok())
        .as_deref()
        .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.f13.orders"))?;
    let begin = (iv_v0 as usize) << 6;
    let orders = all
        .get(begin..begin + 64)
        .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.f13.orders"))?;
    Ok(md5_sum_v3(&input, count_v2, orders, count_v1))
}

// ---------------------------------------------------------------------------
// Modified AES-V3 (Medusa & PlaybackV5)
// ---------------------------------------------------------------------------

struct AesV3 {
    sbox: &'static [u8; 256],
    con2: [usize; 4],
    order: [usize; 16],
    keys: [[u8; 4]; 12],
}

impl AesV3 {
    fn new(key: &[u8], khronos: u32) -> Result<Self, CoreError> {
        let word = (khronos & 3) as usize;
        static SBOX_TABLE: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        let all = SBOX_TABLE
            .get_or_init(|| decode_base64(SBOX_B64).ok())
            .as_deref()
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.aes.sbox"))?;
        let start = word * 256;
        let sbox: &'static [u8; 256] = all
            .get(start..start + 256)
            .and_then(|slice| slice.try_into().ok())
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.aes.sbox"))?;
        let keys = expand_aes_with(key, AES_INIT_WORD[word], sbox);
        Ok(Self {
            sbox,
            con2: AES_CON2[word],
            order: AES_ORDER[word],
            keys,
        })
    }

    fn sub(&self, state: &mut [[u8; 4]; 4]) {
        for row in state.iter_mut() {
            for byte in row.iter_mut() {
                *byte = self.sbox[usize::from(*byte)];
            }
        }
        let old = *state;
        for (i, &src) in self.con2.iter().enumerate() {
            state[i] = old[src];
        }
    }

    fn shift(&self, state: &mut [[u8; 4]; 4]) {
        let mut flat = [0u8; 16];
        for i in 0..4 {
            flat[i * 4..i * 4 + 4].copy_from_slice(&state[i]);
        }
        for (i, &src) in self.order.iter().enumerate() {
            state[i / 4][i % 4] = flat[src];
        }
    }

    fn block(&self, value: &[u8]) -> [u8; 16] {
        let mut state = [[0u8; 4]; 4];
        for (i, row) in state.iter_mut().enumerate() {
            row.copy_from_slice(&value[i * 4..i * 4 + 4]);
        }
        add_con(&mut state, &self.keys[0..4], self.con2);
        for round in 1..3 {
            self.sub(&mut state);
            self.shift(&mut state);
            if round == 1 {
                shift_con(&mut state, self.con2);
                mix_columns(&mut state);
            }
            add_con(&mut state, &self.keys[round * 4..round * 4 + 4], self.con2);
        }
        for (i, row) in state.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                *cell ^= self.keys[4 + i][j];
            }
        }
        let mut out = [0u8; 16];
        for i in 0..4 {
            out[i * 4..i * 4 + 4].copy_from_slice(&state[i]);
        }
        out
    }

    fn encrypt(&self, data: &[u8], iv: &[u8]) -> Result<Vec<u8>, CoreError> {
        if data.len() < 31 * 8 || iv.len() != 16 {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.aes.input_len",
            ));
        }
        let mut out = data.to_vec();
        let mut plaintext = [0u8; 32];
        for (i, plain_byte) in plaintext.iter_mut().enumerate().take(31) {
            let at = i * 8;
            let n0 = (out[at] >> 4) & 2;
            let n1 = n0 | (out[at + 1] & 64);
            let n2 = n1 | ((out[at + 2] >> 2) & 1);
            let n3 = n2 | ((out[at + 3] << 3) & 128);
            let n4 = n3 | ((out[at + 4] >> 1) & 4);
            let n5 = n4 | ((out[at + 5] << 3) & 16);
            let n6 = n5 | ((out[at + 6] << 5) & 32);
            *plain_byte = n6 | ((out[at + 7] >> 4) & 8);
        }
        plaintext[31] = 1;
        let first = self.block(&xor_bytes(&plaintext[0..16], iv));
        let second = self.block(&xor_bytes(&plaintext[16..32], &first));
        let mut blocks = [0u8; 32];
        blocks[0..16].copy_from_slice(&first);
        blocks[16..32].copy_from_slice(&second);
        for (i, &k) in blocks.iter().take(31).enumerate() {
            let at = i * 8;
            out[at] = (out[at] & 0xdf) | ((k << 4) & 32);
            out[at + 1] = (out[at + 1] & 0xbf) | (k & 64);
            out[at + 2] = (out[at + 2] & 0xfb) | ((k << 2) & 4);
            out[at + 3] = (out[at + 3] & 0xef) | ((k >> 3) & 16);
            out[at + 4] = (out[at + 4] & 0xf7) | (k.wrapping_add(k) & 8);
            out[at + 5] = (out[at + 5] & 0xfd) | ((k >> 3) & 2);
            out[at + 6] = (out[at + 6] & 0xfe) | ((k >> 5) & 1);
            out[at + 7] = (out[at + 7] & 0x7f) | ((k << 4) & 128);
        }
        let mut result = Vec::with_capacity(1 + out.len());
        result.push(blocks[31]);
        result.extend_from_slice(&out);
        Ok(result)
    }
}

fn expand_aes_with(key: &[u8], init: u32, sbox: &[u8]) -> [[u8; 4]; 12] {
    let le = init.to_le_bytes();
    let mut initial = [0u8; 16];
    for chunk in initial.chunks_exact_mut(4) {
        chunk.copy_from_slice(&le);
    }
    let mut expanded = xor_bytes(&initial, key);
    expanded.resize(48, 0);
    let mut rounds = 8u32;
    for i in 4..12 {
        let at = 4 * (i - 1);
        let (mut a, mut b, mut c, mut d) = (
            expanded[at],
            expanded[at + 1],
            expanded[at + 2],
            expanded[at + 3],
        );
        if i & 3 == 0 {
            let t = ((init >> (rounds & 24)) ^ u32::from(sbox[usize::from(b)])) & 255;
            b = sbox[usize::from(c)];
            c = sbox[usize::from(d)];
            d = sbox[usize::from(a)];
            a = t as u8;
        }
        rounds = rounds.wrapping_add(2);
        expanded[at + 4] = a ^ expanded[at - 12];
        expanded[at + 5] = b ^ expanded[at - 11];
        expanded[at + 6] = c ^ expanded[at - 10];
        expanded[at + 7] = d ^ expanded[at - 9];
    }
    let mut keys = [[0u8; 4]; 12];
    for (i, slot) in keys.iter_mut().enumerate() {
        slot.copy_from_slice(&expanded[i * 4..i * 4 + 4]);
    }
    keys
}

fn xor_bytes(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = a.to_vec();
    for (i, byte) in out.iter_mut().enumerate() {
        *byte ^= b[i % b.len()];
    }
    out
}

fn add_con(state: &mut [[u8; 4]; 4], keys: &[[u8; 4]], con2: [usize; 4]) {
    for (i, row) in state.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell ^= keys[i][con2[j]];
        }
    }
}

fn shift_con(state: &mut [[u8; 4]; 4], con2: [usize; 4]) {
    let old = *state;
    for (row, old_row) in state.iter_mut().zip(old.iter()) {
        for (cell, column) in row.iter_mut().zip(con2) {
            *cell = old_row[column];
        }
    }
}

fn mix_columns(state: &mut [[u8; 4]; 4]) {
    let xt = |x: u8| -> u8 {
        let v = x << 1;
        if x & 128 != 0 { v ^ 0x1b } else { v }
    };
    for i in 0..4 {
        let t = state[0][i] ^ state[1][i] ^ state[2][i] ^ state[3][i];
        let u = state[0][i];
        state[0][i] ^= t ^ xt(state[0][i] ^ state[1][i]);
        state[1][i] ^= t ^ xt(state[1][i] ^ state[2][i]);
        state[2][i] ^= t ^ xt(state[2][i] ^ state[3][i]);
        state[3][i] ^= t ^ xt(state[3][i] ^ u);
    }
}

fn encrypt_playback_v5(
    data: &[u8],
    key: &[u8],
    iv: &[u8],
    timestamp: u32,
) -> Result<Vec<u8>, CoreError> {
    let word = (timestamp & 3) as usize;
    static V5_SBOX_TABLE: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let all_sbox = V5_SBOX_TABLE
        .get_or_init(|| decode_hex(PLAYBACK_V5_SBOX_HEX).ok())
        .as_deref()
        .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.v5.sbox"))?;
    let sbox: &'static [u8; 256] = all_sbox
        .get(word * 256..(word + 1) * 256)
        .and_then(|slice| slice.try_into().ok())
        .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.v5.sbox"))?;
    let initial = [0xbbb5_de72_u32, 0xd463_8d5b, 0x92a5_f73b, 0x89f8_a1c9][word];
    let con2 = [[2, 0, 3, 1], [1, 3, 2, 0], [3, 2, 1, 0], [2, 3, 1, 0]][word];
    let order = [
        [0, 9, 14, 15, 4, 13, 2, 7, 8, 1, 6, 3, 12, 5, 10, 11],
        [0, 9, 14, 11, 4, 13, 2, 3, 8, 1, 6, 15, 12, 5, 10, 7],
        [0, 9, 14, 3, 4, 13, 2, 15, 8, 1, 6, 11, 12, 5, 10, 7],
        [0, 9, 14, 15, 4, 13, 2, 3, 8, 1, 6, 11, 12, 5, 10, 7],
    ][word];
    let keys = expand_aes_with(key, initial, sbox);
    let cipher = AesV3 {
        sbox,
        con2,
        order,
        keys,
    };
    let wire = [6u32, 5, 3, 4, 2, 7, 1, 0];
    let compact = [1u32, 7, 3, 6, 2, 0, 4, 5];
    let mut plain = [0u8; 32];
    for (i, plain_byte) in plain.iter_mut().enumerate().take(31) {
        for j in 0..8 {
            let at = i * 8 + j;
            if at < data.len() {
                *plain_byte |= ((data[at] >> wire[j]) & 1) << compact[j];
            }
        }
    }
    plain[31] = 1;
    let first = cipher.block(&xor_bytes(&plain[0..16], iv));
    let second = cipher.block(&xor_bytes(&plain[16..32], &first));
    let mut bits = [0u8; 32];
    bits[0..16].copy_from_slice(&first);
    bits[16..32].copy_from_slice(&second);
    let mut out = data.to_vec();
    for (i, &bit) in bits.iter().take(31).enumerate() {
        for j in 0..8 {
            let at = i * 8 + j;
            if at < out.len() {
                out[at] = (out[at] & !(1u8 << wire[j])) | (((bit >> compact[j]) & 1) << wire[j]);
            }
        }
    }
    let mut result = Vec::with_capacity(1 + out.len());
    result.push(bits[31]);
    result.extend_from_slice(&out);
    Ok(result)
}

// ---------------------------------------------------------------------------
// Gorgon, Helios, Ladon, Argus 551, Medusa
// ---------------------------------------------------------------------------

fn rc4_gorgon(data: &[u8], key: &[u8]) -> Vec<u8> {
    let mut s = [0u8; 256];
    for (i, slot) in s.iter_mut().enumerate() {
        *slot = i as u8;
    }
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + usize::from(s[i]) + usize::from(key[i % key.len()])) & 255;
        s[i] = s[j];
    }
    let mut out = Vec::with_capacity(data.len());
    let (mut i, mut j) = (0usize, 0usize);
    for &value in data {
        i = i.wrapping_add(1);
        let x = s[i & 255];
        j = j.wrapping_add(usize::from(x));
        let y = s[j & 255];
        s[i & 255] = y;
        out.push(value ^ s[(usize::from(y) + usize::from(y)) & 255]);
    }
    out
}

fn x_gorgon(query: &str, body: Option<&[u8]>, khronos: u32, random: u32) -> String {
    x_gorgon_with_flags(
        query,
        body,
        khronos,
        random,
        [0x40, 0x01],
        GORGON_SDK_VERSION,
    )
}

fn x_gorgon_with_flags(
    query: &str,
    body: Option<&[u8]>,
    khronos: u32,
    random: u32,
    flags: [u8; 2],
    sdk_code: u32,
) -> String {
    let query_md5 = md5_raw(query.as_bytes());
    let body_md5 = body.map(md5_raw).unwrap_or([0u8; 16]);
    let mut input = [0u8; 20];
    input[0..4].copy_from_slice(&query_md5[0..4]);
    input[4..8].copy_from_slice(&body_md5[0..4]);
    input[12..16].copy_from_slice(&sdk_code.to_le_bytes());
    input[16..20].copy_from_slice(&khronos.to_be_bytes());
    let key = [
        0x4a,
        flags[0],
        0x16,
        ((random >> 8) & 255) as u8,
        0x47,
        0x6c,
        flags[1],
        (random & 255) as u8,
    ];
    let mut out = rc4_gorgon(&input, &key);
    let n = out.len();
    for i in 0..n {
        let value = out[i];
        let swapped = value.rotate_left(4);
        let next = if i + 1 < n { out[i + 1] } else { out[0] };
        out[i] = !((next ^ swapped).reverse_bits() ^ 20);
    }
    let mut result = Vec::with_capacity(6 + out.len());
    result.extend_from_slice(&[
        0x84,
        0x04,
        (random & 255) as u8,
        ((random >> 8) & 255) as u8,
        flags[0],
        flags[1],
    ]);
    result.extend_from_slice(&out);
    hex_lower(&result)
}

fn diffuse(words: [u64; 4]) -> Vec<u64> {
    let mut table = Vec::with_capacity(35);
    table.push(words[0]);
    let mut b0 = words[0];
    let mut b8 = words[1];
    let mut queue = vec![words[2], words[3]];
    for i in 0..34u64 {
        let mut x8 = ror64(b8, 8).wrapping_add(b0);
        x8 ^= i;
        queue.push(x8);
        x8 ^= ror64(b0, 61);
        table.push(x8);
        b0 = x8;
        b8 = queue.remove(0);
    }
    table
}

fn assemble_helios_with_channel(khronos: u32, random: u32, license: &str) -> String {
    let mut seed = Vec::with_capacity(4 + APP_ID.len());
    seed.extend_from_slice(&random.to_le_bytes());
    seed.extend_from_slice(APP_ID.as_bytes());
    let digest = md5_raw(&seed);
    let ascii = hex_lower(&digest);
    let ascii_bytes = ascii.as_bytes();
    let mut words = [0u64; 4];
    for (i, slot) in words.iter_mut().enumerate() {
        let off = i * 8;
        *slot = u64::from_le_bytes([
            ascii_bytes[off],
            ascii_bytes[off + 1],
            ascii_bytes[off + 2],
            ascii_bytes[off + 3],
            ascii_bytes[off + 4],
            ascii_bytes[off + 5],
            ascii_bytes[off + 6],
            ascii_bytes[off + 7],
        ]);
    }
    let table = diffuse(words);
    let padded = pkcs7(format!("{khronos}-{license}-{APP_ID}").as_bytes());
    let mut result = Vec::with_capacity(4 + padded.len());
    result.extend_from_slice(&random.to_le_bytes());
    for chunk in padded.chunks_exact(16) {
        let mut a = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let mut b = u64::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15],
        ]);
        for &t in &table[..34] {
            b = t ^ a.wrapping_add(ror64(b, 8));
            a = b ^ ror64(a, 61);
        }
        result.extend_from_slice(&a.to_le_bytes());
        result.extend_from_slice(&b.to_le_bytes());
    }
    base64_standard_encode(&result)
}

fn assemble_helios(khronos: u32, random: u32) -> String {
    assemble_helios_with_channel(khronos, random, CHANNEL_ID)
}

fn playback_v5_helios(ts: u32, random: u32) -> String {
    assemble_helios_with_channel(ts, random, PLAYBACK_V5_LICENSE)
}

fn pkcs7(data: &[u8]) -> Vec<u8> {
    let pad = 16 - (data.len() % 16);
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.resize(data.len() + pad, pad as u8);
    out
}

fn ladon_header(ts: u32, nonce: u32, aid: &str) -> String {
    let seed = nonce.to_le_bytes();
    let mut input = Vec::with_capacity(4 + aid.len());
    input.extend_from_slice(&seed);
    input.extend_from_slice(aid.as_bytes());
    let digest = md5_raw(&input);
    let hex_key = hex_lower(&digest);
    let kb = hex_key.as_bytes();

    let mut keys = [0u64; 34];
    let mut k = u64::from_le_bytes([kb[0], kb[1], kb[2], kb[3], kb[4], kb[5], kb[6], kb[7]]);
    let mut pending = [
        u64::from_le_bytes([kb[8], kb[9], kb[10], kb[11], kb[12], kb[13], kb[14], kb[15]]),
        u64::from_le_bytes([
            kb[16], kb[17], kb[18], kb[19], kb[20], kb[21], kb[22], kb[23],
        ]),
        u64::from_le_bytes([
            kb[24], kb[25], kb[26], kb[27], kb[28], kb[29], kb[30], kb[31],
        ]),
    ];
    for (i, slot) in keys.iter_mut().enumerate() {
        *slot = k;
        let x = pending[0].rotate_right(8).wrapping_add(k) ^ (i as u64);
        pending = [pending[1], pending[2], x];
        k = x ^ k.rotate_left(3);
    }

    let mut plain = pkcs7(format!("{ts}-{PLAYBACK_LICENSE_ID}-{aid}").as_bytes());
    for chunk in plain.chunks_exact_mut(16) {
        let mut a = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let mut b = u64::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15],
        ]);
        for &rk in &keys {
            b = rk ^ a.wrapping_add(b.rotate_right(8));
            a = b ^ a.rotate_left(3);
        }
        chunk[0..8].copy_from_slice(&a.to_le_bytes());
        chunk[8..16].copy_from_slice(&b.to_le_bytes());
    }
    let mut out = Vec::with_capacity(4 + plain.len());
    out.extend_from_slice(&seed);
    out.extend_from_slice(&plain);
    base64_standard_encode(&out)
}

fn simon_key_schedule() -> Result<[u64; 72], CoreError> {
    static SCHEDULE: OnceLock<Option<[u64; 72]>> = OnceLock::new();
    SCHEDULE
        .get_or_init(|| {
            let raw = decode_hex(ARGUS_SIGN_KEY_HEX).ok()?;
            if raw.len() != 32 {
                return None;
            }
            let mut k = [0u64; 72];
            for (i, slot) in k.iter_mut().take(4).enumerate() {
                let off = i * 8;
                *slot = u64::from_le_bytes([
                    raw[off],
                    raw[off + 1],
                    raw[off + 2],
                    raw[off + 3],
                    raw[off + 4],
                    raw[off + 5],
                    raw[off + 6],
                    raw[off + 7],
                ]);
            }
            const Z: u64 = 0x3dc9_4c3a_046d_678b;
            for i in 4..72 {
                let mut x = k[i - 1].rotate_right(3) ^ k[i - 3];
                x ^= x.rotate_right(1);
                k[i] = !k[i - 4] ^ x ^ ((Z >> ((i - 4) % 62)) & 1) ^ 3;
            }
            Some(k)
        })
        .as_ref()
        .copied()
        .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.argus.sign_key"))
}

fn simon_encrypt(plain: &mut [u8]) -> Result<(), CoreError> {
    let keys = simon_key_schedule()?;
    for chunk in plain.chunks_exact_mut(16) {
        let mut a = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let mut b = u64::from_le_bytes([
            chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15],
        ]);
        for &rk in &keys {
            let next_b = a ^ (b.rotate_left(1) & b.rotate_left(8)) ^ b.rotate_left(2) ^ rk;
            a = b;
            b = next_b;
        }
        chunk[0..8].copy_from_slice(&a.to_le_bytes());
        chunk[8..16].copy_from_slice(&b.to_le_bytes());
    }
    Ok(())
}

fn aes_cbc_encrypt_in_place(key: &[u8], iv: &[u8], data: &mut [u8]) -> Result<(), CoreError> {
    let cipher = Aes128::new_from_slice(key)
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "signer.argus.aes_key"))?;
    if iv.len() != 16 || data.len() % 16 != 0 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.argus.aes_iv",
        ));
    }
    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);
    for chunk in data.chunks_exact_mut(16) {
        for (dst, &p) in chunk.iter_mut().zip(prev.iter()) {
            *dst ^= p;
        }
        let mut block = GenericArray::clone_from_slice(chunk);
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
        prev.copy_from_slice(chunk);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn argus_header(
    query: &str,
    body_md5: [u8; 16],
    ts: u32,
    nonce: u32,
    aid: &str,
    device_id: &str,
    install_id: &str,
) -> Result<String, CoreError> {
    let body_hash = sm3_sum(&body_md5);
    let query_hash = if query.is_empty() {
        sm3_sum(&[0u8; 16])
    } else {
        sm3_sum(query.as_bytes())
    };
    let mut counters = Vec::new();
    counters.extend_from_slice(&pb_varint(1, 1));
    counters.extend_from_slice(&pb_varint(2, 1));
    counters.extend_from_slice(&pb_varint(3, 1));
    counters.extend_from_slice(&pb_varint(7, 0xc792_eccc));

    let mut device_type = query_value(query, "device_type");
    if device_type.is_empty() {
        device_type = "NX551J".to_owned();
    }
    let mut device = Vec::new();
    device.extend_from_slice(&pb_string(1, &device_type));
    device.extend_from_slice(&pb_varint(2, 8196));
    device.extend_from_slice(&pb_varint(4, 0x80e0_d800));

    let version_name = query_value(query, "version_name");
    let mut bean = Vec::new();
    bean.extend_from_slice(&pb_varint(1, 1_077_940_818));
    bean.extend_from_slice(&pb_varint(2, 2));
    bean.extend_from_slice(&pb_varint(3, u64::from(nonce)));
    bean.extend_from_slice(&pb_string(4, aid));
    bean.extend_from_slice(&pb_string(5, device_id));
    bean.extend_from_slice(&pb_string(6, PLAYBACK_LICENSE_ID));
    bean.extend_from_slice(&pb_string(7, &version_name));
    bean.extend_from_slice(&pb_string(8, "v04.04.05-ov-android"));
    bean.extend_from_slice(&pb_varint(9, 134_744_640));
    bean.extend_from_slice(&pb_bytes(10, &[0u8; 8]));
    bean.extend_from_slice(&pb_varint(11, 0));
    bean.extend_from_slice(&pb_varint(12, u64::from(ts) << 1));
    bean.extend_from_slice(&pb_bytes(13, &body_hash[..6]));
    bean.extend_from_slice(&pb_bytes(14, &query_hash[..6]));
    bean.extend_from_slice(&pb_bytes(15, &counters));
    bean.extend_from_slice(&pb_string(16, install_id));
    bean.extend_from_slice(&pb_string(20, "none"));
    bean.extend_from_slice(&pb_varint(21, 738));
    bean.extend_from_slice(&pb_bytes(23, &device));
    bean.extend_from_slice(&pb_varint(25, 2));

    let mut plain = pkcs7(&bean);
    simon_encrypt(&mut plain)?;

    let mut frame = Vec::with_capacity(ARGUS_MASK.len() + plain.len() + ARGUS_TAIL.len() + 2);
    frame.extend_from_slice(&ARGUS_MASK);
    frame.extend_from_slice(&plain);
    frame.extend_from_slice(&ARGUS_TAIL);
    for i in ARGUS_MASK.len()..frame.len() {
        frame[i] ^= ARGUS_MASK[i % ARGUS_MASK.len()];
    }
    frame.reverse();
    frame.push(0x61);
    frame.push(0x6f);
    let mut padded = pkcs7(&frame);
    let aes_key = decode_hex(ARGUS_AES_KEY_HEX)?;
    let aes_iv = decode_hex(ARGUS_AES_IV_HEX)?;
    aes_cbc_encrypt_in_place(&aes_key, &aes_iv, &mut padded)?;

    let mut out = Vec::with_capacity(2 + padded.len());
    out.push(0xf2);
    out.push(0x81);
    out.extend_from_slice(&padded);
    Ok(base64_standard_encode(&out))
}

fn xmxor(data: &[u8], key: &[u8]) -> Result<Vec<u8>, CoreError> {
    let n = data.len();
    if n < 4 || key.len() < 32 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.medusa.xmxor",
        ));
    }
    let mut encoded = vec![0u8; n];
    for i in 0..n {
        let at = (i * 4) & 28;
        let d0 = key[at];
        let d1 = key[at + 1];
        let mut d2 = data[i].rotate_left(4).wrapping_add(d0);
        d2 = (!d2) ^ d1;
        d2 = d2.rotate_left(3);
        d2 = d2.wrapping_add(d1);
        d2 ^= d0;
        encoded[n - i - 1] = !d2;
    }
    let last = encoded[n - 1] ^ encoded[n - 2];
    let first = encoded[0];
    encoded[0] = (!last).wrapping_add(first);
    encoded[1] = (encoded[0] ^ encoded[n - 1] ^ 254).wrapping_add(encoded[1]);
    let shifted = encoded[1].rotate_left(3);
    let fix2 = last.wrapping_sub(first) ^ (shifted ^ 2);
    encoded[2] = encoded[2].wrapping_add(fix2);
    for i in 0..(n - 4) {
        let sh = encoded[i + 2].rotate_left(3);
        let temp = sh ^ encoded[i + 1] ^ ((i + 3) as u8);
        encoded[i + 3] = (!temp).wrapping_add(encoded[i + 3]);
    }
    encoded[n - 1] ^= encoded[n - 2];
    let sum = encoded[1..]
        .iter()
        .fold(0u8, |acc, &item| acc.wrapping_add(item));
    encoded[0] = (encoded[0] ^ encoded[1]).wrapping_add(sum);
    Ok(encoded)
}

fn key_hash(sign_key: &[u8], random: u32) -> ([u8; 32], [u8; 4]) {
    let mut buf = Vec::with_capacity(sign_key.len() * 2 + 4);
    buf.extend_from_slice(sign_key);
    buf.extend_from_slice(&random.to_le_bytes());
    buf.extend_from_slice(sign_key);
    let hash = sm3_sum(&buf);
    let d1 = ((random >> 16) & 255) as u8;
    let mut d2 = (u32::from(d1) << 11) | (random >> 24);
    d2 ^= u32::from(d1) >> 5;
    d2 ^= u32::from(d1);
    d2 = !d2;
    (hash, d2.to_le_bytes())
}

fn device_proto(device_id: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&proto_sint(1, 1));
    out.extend_from_slice(&proto_sint(2, 2));
    out.extend_from_slice(&proto_string(3, APP_ID));
    out.extend_from_slice(&proto_string(4, device_id));
    out.extend_from_slice(&proto_string(5, "Ai6svO3PyrwDOUSmO6ZcResxu"));
    out.extend_from_slice(&proto_string(6, "!noperm!"));
    out.extend_from_slice(&proto_sint(7, -888_888));
    out.extend_from_slice(&proto_sint(8, -888_888));
    out.extend_from_slice(&proto_sint(9, 3));
    out.extend_from_slice(&proto_sint(10, -888_888));
    out.extend_from_slice(&proto_string(11, "!notset!"));
    out.extend_from_slice(&proto_string(12, "Asia/Shanghai,8"));
    out.extend_from_slice(&proto_string(13, "zh_CN"));
    out.extend_from_slice(&proto_sint(14, 4));
    out.extend_from_slice(&proto_float(16, 255.24994));
    out.extend_from_slice(&proto_float(17, 35.58599));
    out.extend_from_slice(&proto_float(18, 3.4674492));
    out.extend_from_slice(&proto_float(19, 3.4674492));
    out.extend_from_slice(&proto_float(20, 255.17549));
    out.extend_from_slice(&proto_float(21, 42.17544));
    out.extend_from_slice(&proto_string(22, "16"));
    out.extend_from_slice(&proto_sint(23, 41));
    out.extend_from_slice(&proto_sint(24, 36));
    out.extend_from_slice(&proto_sint(25, 1_728_388_016_635));
    out.extend_from_slice(&proto_sint(26, 1_728_388_016_635));
    out.extend_from_slice(&proto_sint(27, 1_728_388_016_635));
    out.extend_from_slice(&proto_sint(28, 1_728_388_016_637));
    out.extend_from_slice(&proto_sint(29, -1));
    out.extend_from_slice(&proto_string(30, "25053RT47C"));
    out.extend_from_slice(&proto_string(31, "Redmi"));
    out.extend_from_slice(&proto_string(32, "25053RT47C"));
    out.extend_from_slice(&proto_string(33, "25053RT47C"));
    out.extend_from_slice(&proto_string(34, "Xiaomi"));
    out.extend_from_slice(&proto_string(35, "Redmi"));
    out.extend_from_slice(&proto_string(36, "Redmi"));
    out.extend_from_slice(&proto_sint(38, 31));
    out
}

#[allow(clippy::too_many_arguments)]
fn assemble_medusa_with_flags(
    raw_url: &str,
    body: Option<&[u8]>,
    khronos: u32,
    device_id: &str,
    version_name: &str,
    entropy: Entropy,
    risk_flags: [u8; 8],
) -> Result<String, CoreError> {
    let body_md5 = body.map(md5_raw).unwrap_or([0u8; 16]);
    let query_raw = raw_url.split_once('?').map_or("", |(_, q)| q);
    let query_sm3 = sm3_sum(query_raw.as_bytes());
    let ts = khronos.to_le_bytes();
    let query_body_ts = hash_f13(&query_sm3, &body_md5, &ts, khronos)?;
    let check = (u32::from(query_sm3[0] & 63) << 14)
        | 0x1800_0001
        | (u32::from(query_body_ts[0] & 63) << 8);

    let mut nested = Vec::new();
    nested.extend_from_slice(&proto_sint(1, 111));
    nested.extend_from_slice(&proto_sint(2, 10));
    nested.extend_from_slice(&proto_sint(3, 694_367));
    nested.extend_from_slice(&proto_sint(5, 586_952_199));

    let mut nested13 = Vec::new();
    nested13.extend_from_slice(&proto_sint(1, entropy.now_secs));
    nested13.extend_from_slice(&proto_sint(2, -2));
    nested13.extend_from_slice(&proto_sint(4, 200));

    let mut env = Vec::new();
    env.extend_from_slice(&proto_sint(1, entropy.env_launch));
    env.extend_from_slice(&proto_sint(2, 146_331_399));
    env.extend_from_slice(&proto_sint(3, 146_331_396));
    env.extend_from_slice(&proto_sint(5, 7));
    env.extend_from_slice(&proto_string(6, "v04.06.04.03-bugfix"));
    env.extend_from_slice(&proto_sint(7, entropy.env_pid));
    env.extend_from_slice(&proto_bytes(12, &device_proto(device_id)));
    env.extend_from_slice(&proto_bytes(13, &nested13));
    env.extend_from_slice(&proto_string(14, version_name));

    let mut qh = Vec::with_capacity(query_raw.len() + 20);
    qh.extend_from_slice(query_raw.as_bytes());
    qh.extend_from_slice(&body_md5);
    qh.extend_from_slice(b"none");
    let query_hash = sm3_sum(&qh);

    let fixed1 = decode_hex(MEDUSA_FIXED1_HEX)?;
    let mut message = Vec::new();
    message.extend_from_slice(&proto_bytes(1, &fixed1));
    message.extend_from_slice(&proto_sint(2, 3));
    message.extend_from_slice(&proto_sint(3, i64::from(entropy.message_random)));
    message.extend_from_slice(&proto_string(4, APP_ID));
    message.extend_from_slice(&proto_string(5, device_id));
    message.extend_from_slice(&proto_string(6, CHANNEL_ID));
    message.extend_from_slice(&proto_string(7, version_name));
    message.extend_from_slice(&proto_string(8, "v04.06.04-ml-android"));
    message.extend_from_slice(&proto_sint(9, 67_503_104));
    message.extend_from_slice(&proto_bytes(10, &risk_flags));
    message.extend_from_slice(&proto_sint(12, i64::from(khronos)));
    message.extend_from_slice(&proto_bytes(13, &query_body_ts));
    message.extend_from_slice(&proto_bytes(14, &query_sm3[..6]));
    message.extend_from_slice(&proto_bytes(15, &nested));
    message.extend_from_slice(&proto_string(16, "AXYQOS6n2m60x1fVZHIrH3iol"));
    message.extend_from_slice(&proto_sint(17, i64::from(khronos)));
    message.extend_from_slice(&proto_bytes(19, &query_hash));
    message.extend_from_slice(&proto_string(20, "none"));
    message.extend_from_slice(&proto_sint(21, 312));
    message.extend_from_slice(&proto_bytes(23, &env));
    message.extend_from_slice(&proto_string(
        24,
        r#"{"cmr":16777216,"cmr2":16777216,"un_h":1879194040,"vpn":0,"kd":0,"fkd":3672518972,"pd":-1872573247,"dyn":"","do":0,"tk":true}"#,
    ));

    let sign_key = decode_hex(MEDUSA_SIGN_KEY_HEX)?;
    let (hash, seed) = key_hash(&sign_key, entropy.random);
    let mut transformed = Vec::with_capacity(8 + message.len());
    transformed.extend_from_slice(&risk_flags);
    transformed.extend_from_slice(&xmxor(&message, &hash)?);
    transformed.reverse();
    for (i, byte) in transformed.iter_mut().enumerate() {
        *byte ^= seed[(!i) & 3];
    }

    let mut packed = Vec::with_capacity(11 + transformed.len());
    packed.push(0x35);
    packed.extend_from_slice(&entropy.packed_random.to_le_bytes());
    packed.extend_from_slice(&check.to_le_bytes());
    packed.extend_from_slice(&transformed);
    packed.push((entropy.random >> 16) as u8);
    packed.push((entropy.random >> 24) as u8);

    let aes_key = decode_hex(MEDUSA_AES_KEY_HEX)?;
    let aes_iv = decode_hex(MEDUSA_AES_IV_HEX)?;
    let encrypted = AesV3::new(&aes_key, khronos)?.encrypt(&packed, &aes_iv)?;

    let version = decode_hex(MEDUSA_VERSION_HEX)?;
    let mut prefix = [0u8; 20];
    for i in 0..5 {
        let v = u32::from_le_bytes([
            version[i * 4],
            version[i * 4 + 1],
            version[i * 4 + 2],
            version[i * 4 + 3],
        ]);
        prefix[i * 4..i * 4 + 4].copy_from_slice(&(v ^ khronos).to_le_bytes());
    }
    let mut out = Vec::with_capacity(24 + encrypted.len());
    out.extend_from_slice(&prefix);
    out.push((entropy.random & 255) as u8);
    out.push(((entropy.random >> 8) & 255) as u8);
    out.push(0);
    out.push(1);
    out.extend_from_slice(&encrypted);
    Ok(base64_standard_encode(&out))
}

fn playback_v5_hash(query: [u8; 32], body: [u8; 16], ts: u32) -> [u8; 20] {
    const SEED: u32 = 0x9d4a_97c2;
    let count = SEED.wrapping_add(ts);
    let mut table = [0u32; 64];
    for (slot, &v) in table.iter_mut().zip(BRANCH0_TT.iter()) {
        *slot = ror32(v, count.wrapping_add(1));
    }
    let mut pad = [0xfa_u8, 0x45, 0x61, 0xd7];
    let shift = count.wrapping_add(2) & 7;
    for byte in &mut pad {
        let v = *byte;
        *byte = ((u16::from(v) | (u16::from(v) << 8)) >> shift) as u8;
    }
    let mut input = Vec::with_capacity(64);
    input.extend_from_slice(&query);
    input.extend_from_slice(&body);
    input.extend_from_slice(&ts.to_le_bytes());
    input.extend_from_slice(&pad);
    input.extend_from_slice(&[0, 0, 0, 0, 0, 0, 1, 0xa0]);
    let words = expand_words(&input);
    let mut initial = [0u32; 8];
    for (slot, &v) in initial.iter_mut().zip(BRANCH0_INIT.iter()) {
        *slot = ror32(v, count);
    }
    let state = mix_rounds(
        initial,
        [96, 1, 3, 4, 0, 6, 5, 2, 0, 7, 7],
        &words,
        &table,
        SEED,
    );
    let mut result = [0u8; 32];
    for i in 0..8 {
        result[i * 4..i * 4 + 4].copy_from_slice(&state[i].wrapping_add(initial[i]).to_be_bytes());
    }
    for i in 0..16 {
        result[i] ^= result[i + 16];
    }
    let mut out = [0u8; 20];
    out[..16].copy_from_slice(&result[..16]);
    out[16..20].copy_from_slice(&(sum_md5(&result[..16]) | 0x20).to_le_bytes());
    out
}

fn playback_v5_sec_device_token(nonce: &str) -> String {
    if nonce.len() == 25 && nonce.starts_with('A') {
        return nonce.to_owned();
    }
    if nonce.len() >= 24 {
        return format!("A{}", &nonce[..24]);
    }
    format!("A{}{}", nonce, "A".repeat(24 - nonce.len()))
}

fn assemble_playback_v5_medusa(
    state: &PlaybackV5State,
    query: &str,
    query_hash: [u8; 32],
    body_md5: [u8; 16],
    ts: u32,
    now_millis: i64,
    entropy: Entropy,
) -> Result<String, CoreError> {
    let device_id = query_value(query, "device_id");
    let version = query_value(query, "version_name");
    let device_type = query_value(query, "device_type");
    let mut brand = query_value(query, "device_brand");
    if brand.is_empty() {
        brand = "HONOR".to_owned();
    }
    let os_version = query_value(query, "os_version");
    let channel = query_value(query, "channel");
    let sec_token = playback_v5_sec_device_token(&state.nonce);

    let mut device = Vec::new();
    device.extend_from_slice(&proto_sint(1, 1));
    device.extend_from_slice(&proto_sint(2, 2));
    device.extend_from_slice(&proto_string(3, APP_ID));
    device.extend_from_slice(&proto_string(4, &device_id));
    device.extend_from_slice(&proto_string(5, &sec_token));
    device.extend_from_slice(&proto_string(6, "!noperm!"));
    device.extend_from_slice(&proto_sint(7, -888_888));
    device.extend_from_slice(&proto_sint(8, -888_888));
    device.extend_from_slice(&proto_sint(9, 3));
    device.extend_from_slice(&proto_sint(10, -888_888));
    device.extend_from_slice(&proto_string(11, "!notset!"));
    device.extend_from_slice(&proto_string(12, "Asia/Shanghai,8"));
    device.extend_from_slice(&proto_string(13, "zh_CN"));
    device.extend_from_slice(&proto_sint(14, 4));
    for tag in 16..=21 {
        device.extend_from_slice(&proto_float(tag, 0.0));
    }
    device.extend_from_slice(&proto_string(22, &os_version));
    device.extend_from_slice(&proto_sint(23, 41));
    device.extend_from_slice(&proto_sint(24, 36));
    device.extend_from_slice(&proto_sint(25, state.started));
    device.extend_from_slice(&proto_sint(26, state.started));
    device.extend_from_slice(&proto_sint(27, state.started));
    device.extend_from_slice(&proto_sint(28, now_millis));
    device.extend_from_slice(&proto_sint(29, -1));
    device.extend_from_slice(&proto_string(30, &device_type));
    device.extend_from_slice(&proto_string(31, &brand));
    device.extend_from_slice(&proto_string(32, &device_type));
    device.extend_from_slice(&proto_string(33, &device_type));
    device.extend_from_slice(&proto_string(34, &brand));
    device.extend_from_slice(&proto_string(35, &brand));
    device.extend_from_slice(&proto_string(36, &brand));
    device.extend_from_slice(&proto_sint(38, 31));

    let mut env_sub13 = Vec::new();
    env_sub13.extend_from_slice(&proto_sint(1, i64::from(ts)));
    env_sub13.extend_from_slice(&proto_sint(2, -2));
    env_sub13.extend_from_slice(&proto_sint(4, 200));

    let mut env = Vec::new();
    env.extend_from_slice(&proto_sint(1, entropy.env_launch));
    env.extend_from_slice(&proto_sint(2, 247_235_599));
    env.extend_from_slice(&proto_sint(3, 247_235_596));
    env.extend_from_slice(&proto_sint(5, 7));
    env.extend_from_slice(&proto_string(6, "v04.10.03.04-bugfix"));
    env.extend_from_slice(&proto_sint(7, entropy.env_pid));
    env.extend_from_slice(&proto_string(8, &channel));
    env.extend_from_slice(&proto_bytes(12, &device));
    env.extend_from_slice(&proto_bytes(13, &env_sub13));
    env.extend_from_slice(&proto_string(14, &version));

    let mut nested = Vec::new();
    nested.extend_from_slice(&proto_sint(1, 305));
    nested.extend_from_slice(&proto_sint(2, 4));
    nested.extend_from_slice(&proto_sint(3, 694_367));
    nested.extend_from_slice(&proto_sint(5, 1_621_072_674));

    let digest = playback_v5_hash(query_hash, body_md5, ts);
    let flags = [0u8; 8];
    let magic = decode_hex(PLAYBACK_V5_MAGIC_HEX)?;
    let sign_key = decode_hex(PLAYBACK_V5_SIGN_KEY_HEX)?;
    let f24 =
        r#"{"cmr":16777216,"cmr2":16777216,"un_h":11,"vpn":0,"kd":0,"dyn":"","do":1,"tk":true}"#;

    let mut message = Vec::new();
    message.extend_from_slice(&proto_bytes(1, &magic));
    message.extend_from_slice(&proto_sint(2, 5));
    message.extend_from_slice(&proto_sint(3, i64::from(entropy.message_random)));
    message.extend_from_slice(&proto_string(4, APP_ID));
    message.extend_from_slice(&proto_string(5, &device_id));
    message.extend_from_slice(&proto_string(6, PLAYBACK_V5_LICENSE));
    message.extend_from_slice(&proto_string(7, &version));
    message.extend_from_slice(&proto_string(8, "v04.10.03-ml-android"));
    message.extend_from_slice(&proto_sint(9, 0x040a_0300));
    message.extend_from_slice(&proto_bytes(10, &flags));
    message.extend_from_slice(&proto_sint(12, i64::from(ts)));
    message.extend_from_slice(&proto_bytes(13, &digest));
    message.extend_from_slice(&proto_bytes(14, &query_hash[..6]));
    message.extend_from_slice(&proto_bytes(15, &nested));
    message.extend_from_slice(&proto_string(16, &sec_token));
    message.extend_from_slice(&proto_sint(17, i64::from(ts)));
    message.extend_from_slice(&proto_string(20, "none"));
    message.extend_from_slice(&proto_sint(21, 312));
    message.extend_from_slice(&proto_bytes(23, &env));
    message.extend_from_slice(&proto_string(24, f24));

    let (hash, mask) = key_hash(&sign_key, entropy.random);
    let mut transformed = Vec::with_capacity(8 + message.len());
    transformed.extend_from_slice(&flags);
    transformed.extend_from_slice(&xmxor(&message, &hash)?);
    transformed.reverse();
    for (i, byte) in transformed.iter_mut().enumerate() {
        *byte ^= mask[(!i) & 3];
    }

    let check =
        0x1800_0001_u32 | (u32::from(query_hash[0] & 63) << 14) | (u32::from(digest[0] & 63) << 8);
    let mut packed = Vec::with_capacity(11 + transformed.len());
    packed.push(0xca);
    packed.extend_from_slice(&entropy.packed_random.to_le_bytes());
    packed.extend_from_slice(&check.to_le_bytes());
    packed.extend_from_slice(&transformed);
    packed.push((entropy.random >> 16) as u8);
    packed.push((entropy.random >> 24) as u8);

    let key = md5_raw(&sign_key[..16]);
    let iv = md5_raw(&sign_key[16..]);
    let encrypted = encrypt_playback_v5(&packed, &key, &iv, ts)?;

    let mut prefix = Vec::with_capacity(4 + magic.len());
    prefix.extend_from_slice(&5u32.to_le_bytes());
    prefix.extend_from_slice(&magic);
    for (i, byte) in prefix.iter_mut().enumerate() {
        *byte ^= (ts >> ((i & 3) * 8)) as u8;
    }
    let mut result = Vec::with_capacity(prefix.len() + 4 + encrypted.len());
    result.extend_from_slice(&prefix);
    result.push(entropy.random as u8);
    result.push((entropy.random >> 8) as u8);
    result.push(0);
    result.push(1);
    result.extend_from_slice(&encrypted);
    Ok(base64_standard_encode(&result))
}

// ---------------------------------------------------------------------------
// Three Signing Families (Legacy, MobileSignV3, PlaybackV5)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn sign_legacy_request(
    path: &str,
    pairs: &[(String, String)],
    now_millis: i64,
    device_id: &str,
    version_name: &str,
    body: Option<&[u8]>,
    entropy: Option<Entropy>,
) -> Result<(String, BTreeMap<String, String>), CoreError> {
    if now_millis <= 0 || now_millis > i64::MAX - 32 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.legacy.timestamp",
        ));
    }
    if path.is_empty()
        || !path.starts_with('/')
        || path.contains(['?', '#', '\\'])
        || device_id.is_empty()
        || version_name.is_empty()
        || device_id.contains(['\r', '\n'])
        || version_name.contains(['\r', '\n'])
    {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.legacy.args",
        ));
    }
    if pairs.iter().any(|(k, _)| k == "ts" || k == "_rticket") {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.legacy.duplicate_ts",
        ));
    }

    let mut ent = match entropy {
        Some(value) => value,
        None => draw_entropy(now_millis)?,
    };
    let body_md5 = body.map(md5_raw).unwrap_or([0u8; 16]);

    let mut selected = None;
    for offset in 0..32u64 {
        let ticket = (now_millis as u64).wrapping_add(offset);
        let khronos = (ticket / 1000) as u32;
        let mut with_ticket = pairs.to_vec();
        with_ticket.push(("ts".to_owned(), khronos.to_string()));
        with_ticket.push(("_rticket".to_owned(), ticket.to_string()));
        let candidate = encode_query(&with_ticket);
        let query_hash = sm3_sum(candidate.as_bytes());
        if branch_of(&query_hash, &body_md5, &khronos.to_le_bytes()) != 1 {
            selected = Some((candidate, ticket, khronos));
            break;
        }
    }
    let Some((query, ticket, khronos)) = selected else {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.legacy.branch",
        ));
    };
    if ent.now_secs == 0 {
        ent.now_secs = i64::from(khronos);
    }

    let raw_url = format!("https://reading.snssdk.com{path}?{query}");
    let medusa = assemble_medusa_with_flags(
        &raw_url,
        body,
        khronos,
        device_id,
        version_name,
        ent,
        [0x40, 0x01, 0, 0, 0, 0, 0, 0],
    )?;

    let mut headers = BTreeMap::new();
    headers.insert(
        "Accept".to_owned(),
        "application/json; charset=utf-8,application/x-protobuf".to_owned(),
    );
    headers.insert("x-xs-from-web".to_owned(), "0".to_owned());
    headers.insert("x-ss-req-ticket".to_owned(), ticket.to_string());
    headers.insert("x-tt-request-tag".to_owned(), "t=0;n=0".to_owned());
    headers.insert("sdk-version".to_owned(), "2".to_owned());
    headers.insert("passport-sdk-version".to_owned(), "50561".to_owned());
    headers.insert(
        "x-vc-bdturing-sdk-version".to_owned(),
        "3.7.2.cn".to_owned(),
    );
    headers.insert("x-khronos".to_owned(), khronos.to_string());
    headers.insert(
        "x-ladon".to_owned(),
        base64_standard_encode(&khronos.to_be_bytes()),
    );
    headers.insert(
        "x-argus".to_owned(),
        base64_standard_encode(&khronos.to_le_bytes()),
    );
    headers.insert(
        "x-gorgon".to_owned(),
        x_gorgon(&query, body, khronos, ent.gorgon_random),
    );
    headers.insert(
        "x-helios".to_owned(),
        assemble_helios(khronos, ent.helios_random),
    );
    headers.insert("x-medusa".to_owned(), medusa);
    if body.is_some() {
        headers.insert(
            "Content-Type".to_owned(),
            "application/json; charset=UTF-8".to_owned(),
        );
        headers.insert("x-ss-stub".to_owned(), hex_upper(&body_md5));
    }
    Ok((query, headers))
}

#[allow(clippy::too_many_arguments)]
fn sign_request_v3(
    base_url: &str,
    pairs: &[(String, String)],
    now_millis: i64,
    device_id: &str,
    version_name: &str,
    body: Option<&[u8]>,
    entropy: Option<Entropy>,
) -> Result<(String, BTreeMap<String, String>), CoreError> {
    if now_millis <= 0 || now_millis > i64::MAX - 128 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.v3.timestamp",
        ));
    }
    let Some(base) = parse_absolute_url(base_url) else {
        return Err(CoreError::new(ErrorCode::SignatureInvalid, "signer.v3.url"));
    };
    if base.scheme != "https" || !base.query.is_empty() || base.path.is_empty() {
        return Err(CoreError::new(ErrorCode::SignatureInvalid, "signer.v3.url"));
    }

    let mut ent = match entropy {
        Some(value) => value,
        None => draw_entropy(now_millis)?,
    };
    let body_md5 = body.map(md5_raw).unwrap_or([0u8; 16]);
    let mut selected = None;
    for offset in 0..128u64 {
        let ticket = (now_millis as u64).wrapping_add(offset);
        let khronos = (ticket / 1000) as u32;
        let mut with_ticket = pairs.to_vec();
        set_v3_query_param(&mut with_ticket, "ts", khronos.to_string());
        set_v3_query_param(&mut with_ticket, "_rticket", ticket.to_string());
        let candidate = encode_v3_query(&with_ticket);
        let sum = sm3_sum(candidate.as_bytes());
        if branch_of(&sum, &body_md5, &khronos.to_le_bytes()) == 0 {
            selected = Some((candidate, ticket, khronos));
            break;
        }
    }
    let Some((query, ticket, khronos)) = selected else {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.v3.branch",
        ));
    };
    if ent.now_secs == 0 {
        ent.now_secs = i64::from(khronos);
    }

    let raw_url = format!("{base_url}?{query}");
    let aid = {
        let found = query_value(&query, "aid");
        if found.is_empty() {
            APP_ID.to_owned()
        } else {
            found
        }
    };
    let argus_nonce = ent.argus_nonce | 1;
    let ladon_nonce = ent.ladon_nonce | 1;
    let iid = query_value(&query, "iid");
    let argus = argus_header(
        &query,
        body_md5,
        khronos,
        argus_nonce,
        &aid,
        device_id,
        &iid,
    )?;
    let ladon = ladon_header(khronos, ladon_nonce, &aid);
    let medusa = assemble_medusa_with_flags(
        &raw_url,
        body,
        khronos,
        device_id,
        version_name,
        ent,
        [0u8; 8],
    )?;

    let mut headers = BTreeMap::new();
    headers.insert(
        "Accept".to_owned(),
        "application/json; charset=utf-8,application/x-protobuf".to_owned(),
    );
    headers.insert("x-xs-from-web".to_owned(), "0".to_owned());
    headers.insert("x-ss-req-ticket".to_owned(), ticket.to_string());
    headers.insert("x-tt-request-tag".to_owned(), "t=0;n=0".to_owned());
    headers.insert("sdk-version".to_owned(), "2".to_owned());
    headers.insert("passport-sdk-version".to_owned(), "50561".to_owned());
    headers.insert(
        "x-vc-bdturing-sdk-version".to_owned(),
        "3.7.2.cn".to_owned(),
    );
    headers.insert("x-khronos".to_owned(), khronos.to_string());
    headers.insert("x-ladon".to_owned(), ladon);
    headers.insert("x-argus".to_owned(), argus);
    headers.insert(
        "x-gorgon".to_owned(),
        x_gorgon_with_flags(
            &query,
            body,
            khronos,
            ent.gorgon_random,
            [0, 0],
            GORGON_SDK_VERSION,
        ),
    );
    headers.insert(
        "x-helios".to_owned(),
        assemble_helios(khronos, ent.gorgon_random),
    );
    headers.insert("x-medusa".to_owned(), medusa);
    headers.insert("x-tt-dt".to_owned(), String::new());
    if body.is_some() {
        headers.insert(
            "Content-Type".to_owned(),
            "application/json; charset=UTF-8".to_owned(),
        );
        headers.insert("x-ss-stub".to_owned(), hex_upper(&body_md5));
    }
    Ok((query, headers))
}

fn sign_playback_v5(
    state: &PlaybackV5State,
    pairs: &[(String, String)],
    now_millis: i64,
    body: Option<&[u8]>,
    entropy: Option<Entropy>,
) -> Result<(String, BTreeMap<String, String>), CoreError> {
    if now_millis <= 0 || now_millis > i64::MAX - 1024 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.v5.timestamp",
        ));
    }
    let body_md5 = body.map(md5_raw).unwrap_or([0u8; 16]);

    let mut with_ticket = pairs.to_vec();
    let slot = match with_ticket.iter().position(|(k, _)| k == "_rticket") {
        Some(idx) => idx,
        None => {
            with_ticket.push(("_rticket".to_owned(), String::new()));
            with_ticket.len() - 1
        }
    };

    for offset in 0..1024i64 {
        let ticket = now_millis.wrapping_add(offset);
        with_ticket[slot].1 = ticket.to_string();
        let query = encode_query(&with_ticket);
        let query_hash = sm3_sum(query.as_bytes());
        let ts = (ticket / 1000) as u32;
        let iv = get_iv(
            get_iv(get_iv(0x2023_0928, &query_hash), &body_md5),
            &ts.to_le_bytes(),
        );
        if iv & 15 != 12 {
            continue;
        }
        let ent = match entropy {
            Some(value) => value,
            None => draw_entropy(now_millis)?,
        };
        let aid = {
            let found = query_value(&query, "aid");
            if found.is_empty() {
                "1967".to_owned()
            } else {
                found
            }
        };
        let argus_nonce = if ent.argus_nonce != 0 {
            ent.argus_nonce
        } else {
            rand_u32()?
        };
        let ladon_nonce = if ent.ladon_nonce != 0 {
            ent.ladon_nonce
        } else {
            rand_u32()?
        };
        let device_id = query_value(&query, "device_id");
        let iid = query_value(&query, "iid");
        let argus = argus_header(&query, body_md5, ts, argus_nonce, &aid, &device_id, &iid)?;
        let ladon = ladon_header(ts, ladon_nonce, &aid);
        let medusa =
            assemble_playback_v5_medusa(state, &query, query_hash, body_md5, ts, now_millis, ent)?;

        let mut headers = BTreeMap::new();
        headers.insert("x-khronos".to_owned(), ts.to_string());
        headers.insert("x-ss-req-ticket".to_owned(), ticket.to_string());
        headers.insert(
            "x-gorgon".to_owned(),
            x_gorgon_with_flags(&query, body, ts, ent.gorgon_random, [0, 0], 0x040a_0300),
        );
        headers.insert("x-argus".to_owned(), argus);
        headers.insert("x-ladon".to_owned(), ladon);
        headers.insert(
            "x-helios".to_owned(),
            playback_v5_helios(ts, ent.helios_random),
        );
        headers.insert("x-medusa".to_owned(), medusa);
        headers.insert("x-xs-from-web".to_owned(), "0".to_owned());
        if body.is_some() {
            headers.insert(
                "Content-Type".to_owned(),
                "application/json; charset=utf-8".to_owned(),
            );
            headers.insert("x-ss-stub".to_owned(), hex_upper(&body_md5));
        }
        return Ok((query, headers));
    }

    Err(CoreError::new(
        ErrorCode::SignatureInvalid,
        "signer.v5.branch",
    ))
}

// ---------------------------------------------------------------------------
// Query Parsing, Escaping & Helpers
// ---------------------------------------------------------------------------

fn split_v103_playback_query(raw: &str) -> Result<(Vec<(String, String)>, i64), CoreError> {
    let parts: Vec<&str> = raw.split('&').collect();
    if parts.len() < 2 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.v5.query",
        ));
    }
    let mut pairs = Vec::with_capacity(parts.len());
    let mut ticket = 0i64;
    let mut ticket_count = 0usize;
    for part in parts {
        let (k, v) = part
            .split_once('=')
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.v5.query_pair"))?;
        let key = query_unescape(k)?;
        let value = query_unescape(v)?;
        if key == "ts" {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.v5.query_ts",
            ));
        }
        if key == "_rticket" {
            ticket_count += 1;
            ticket = value.parse::<i64>().map_err(|_| {
                CoreError::new(ErrorCode::SignatureInvalid, "signer.v5.query_ticket")
            })?;
            if ticket <= 0 {
                return Err(CoreError::new(
                    ErrorCode::SignatureInvalid,
                    "signer.v5.query_ticket",
                ));
            }
        }
        pairs.push((key, value));
    }
    if ticket_count != 1 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.v5.query_ticket_count",
        ));
    }
    Ok((pairs, ticket))
}

fn split_v103_signing_query(raw: &str) -> Result<(Vec<(String, String)>, i64), CoreError> {
    let parts: Vec<&str> = raw.split('&').collect();
    if parts.len() < 2 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.legacy.query",
        ));
    }
    let decode_pair = |part: &str| -> Result<(String, String), CoreError> {
        let (k, v) = part.split_once('=').ok_or_else(|| {
            CoreError::new(ErrorCode::SignatureInvalid, "signer.legacy.query_pair")
        })?;
        Ok((query_unescape(k)?, query_unescape(v)?))
    };
    let (ts_key, ts_val) = decode_pair(parts[parts.len() - 2])?;
    let (rt_key, rt_val) = decode_pair(parts[parts.len() - 1])?;
    if ts_key != "ts" || rt_key != "_rticket" {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.legacy.query_order",
        ));
    }
    let ts = ts_val
        .parse::<i64>()
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "signer.legacy.query_ts"))?;
    let ticket = rt_val
        .parse::<i64>()
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "signer.legacy.query_ticket"))?;
    if ts <= 0 || ticket <= 0 || ticket / 1000 != ts {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.legacy.query_timestamp_mismatch",
        ));
    }
    let mut pairs = Vec::with_capacity(parts.len() - 2);
    for &part in &parts[..parts.len() - 2] {
        let (k, v) = decode_pair(part)?;
        if k == "ts" || k == "_rticket" {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.legacy.query_duplicate_ts",
            ));
        }
        pairs.push((k, v));
    }
    Ok((pairs, ticket))
}

fn set_v3_query_param(pairs: &mut Vec<(String, String)>, key: &str, value: String) {
    if let Some((_, existing)) = pairs.iter_mut().find(|(k, _)| k == key) {
        *existing = value;
    } else {
        pairs.push((key.to_owned(), value));
    }
}

fn encode_v3_query(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode_v3_component(k), encode_v3_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn encode_v3_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~' | b'*') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

fn encode_query(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn encode_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

fn query_unescape(raw: &str) -> Result<String, CoreError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(CoreError::new(
                        ErrorCode::SignatureInvalid,
                        "signer.query_unescape",
                    ));
                }
                let hi = hex_nibble(bytes[i + 1]).ok_or_else(|| {
                    CoreError::new(ErrorCode::SignatureInvalid, "signer.query_unescape")
                })?;
                let lo = hex_nibble(bytes[i + 2]).ok_or_else(|| {
                    CoreError::new(ErrorCode::SignatureInvalid, "signer.query_unescape")
                })?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out)
        .map_err(|_| CoreError::new(ErrorCode::SignatureInvalid, "signer.query_utf8"))
}

fn query_value(query: &str, name: &str) -> String {
    for part in query.split('&') {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        if let (Ok(dk), Ok(dv)) = (query_unescape(k), query_unescape(v)) {
            if dk == name {
                return dv;
            }
        }
    }
    String::new()
}

fn draw_entropy(now_millis: i64) -> Result<Entropy, CoreError> {
    let mut buf = [0u8; 24];
    getrandom::getrandom(&mut buf)
        .map_err(|_| CoreError::new(ErrorCode::SignerUnavailable, "signer.entropy"))?;
    let n = u64::from_le_bytes([
        buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
    ]);
    Ok(Entropy {
        env_launch: 100 + (n % 21) as i64,
        env_pid: 10_001 + i64::from(u16::from_le_bytes([buf[8], buf[9]]) % 2000),
        now_secs: now_millis / 1000,
        message_random: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
        random: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
        packed_random: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        gorgon_random: u32::from(u16::from_le_bytes([buf[12], buf[13]])),
        helios_random: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
        argus_nonce: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
        ladon_nonce: u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
    })
}

fn rand_u32() -> Result<u32, CoreError> {
    let mut b = [0u8; 4];
    getrandom::getrandom(&mut b)
        .map_err(|_| CoreError::new(ErrorCode::SignerUnavailable, "signer.entropy"))?;
    Ok(u32::from_le_bytes(b))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_hex(value: &str) -> Result<Vec<u8>, CoreError> {
    if value.len() % 2 != 0 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.hex_len",
        ));
    }
    let mut out = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let hi = hex_nibble(pair[0])
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.hex"))?;
        let lo = hex_nibble(pair[1])
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.hex"))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_lower(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(TABLE[usize::from(b >> 4)]));
        out.push(char::from(TABLE[usize::from(b & 0x0f)]));
    }
    out
}

fn hex_upper(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(TABLE[usize::from(b >> 4)]));
        out.push(char::from(TABLE[usize::from(b & 0x0f)]));
    }
    out
}

fn base64_standard_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        out.push(char::from(TABLE[usize::from(a >> 2)]));
        out.push(char::from(TABLE[usize::from(((a & 0x03) << 4) | (b >> 4))]));
        out.push(if chunk.len() > 1 {
            char::from(TABLE[usize::from(((b & 0x0f) << 2) | (c >> 6))])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(TABLE[usize::from(c & 0x3f)])
        } else {
            '='
        });
    }
    out
}

fn base64_raw_url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    for chunk in input.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied();
        let c = chunk.get(2).copied();
        out.push(char::from(TABLE[usize::from(a >> 2)]));
        out.push(char::from(
            TABLE[usize::from(((a & 0x03) << 4) | b.map_or(0, |v| v >> 4))],
        ));
        if let Some(b) = b {
            out.push(char::from(
                TABLE[usize::from(((b & 0x0f) << 2) | c.map_or(0, |v| v >> 6))],
            ));
        }
        if let Some(c) = c {
            out.push(char::from(TABLE[usize::from(c & 0x3f)]));
        }
    }
    out
}

fn decode_base64(input: &str) -> Result<Vec<u8>, CoreError> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return Err(CoreError::new(
            ErrorCode::SignatureInvalid,
            "signer.b64_len",
        ));
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0])
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.b64"))?;
        let b = val(chunk[1])
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.b64"))?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        let c = if c_pad {
            0
        } else {
            val(chunk[2])
                .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.b64"))?
        };
        let d = if d_pad {
            0
        } else {
            val(chunk[3])
                .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.b64"))?
        };
        out.push((a << 2) | (b >> 4));
        if !c_pad {
            out.push((b << 4) | (c >> 2));
        }
        if !d_pad {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_v3_entropy() -> Entropy {
        Entropy {
            env_launch: 103,
            env_pid: 11_691,
            now_secs: 1_800_000_000,
            message_random: 0x1234_5678,
            random: 0x8765_4321,
            packed_random: 0x1122_3344,
            gorgon_random: 0x1234,
            helios_random: 0x5566_7788,
            argus_nonce: 0x1020_3040,
            ladon_nonce: 0x5060_7080,
        }
    }

    #[test]
    fn v3_ticket_ts_aligned() -> Result<(), Box<dyn std::error::Error>> {
        let now = 1_800_000_000_999i64;
        let base_pairs = vec![
            ("aid".to_owned(), "1233".to_owned()),
            ("device_id".to_owned(), "12345".to_owned()),
            ("iid".to_owned(), "67890".to_owned()),
        ];
        let mut observed_crossing = false;
        for salt in 0..32 {
            let mut pairs = base_pairs.clone();
            pairs.push(("test_salt".to_owned(), salt.to_string()));
            let (query, headers) = sign_request_v3(
                "https://example.test/aweme/v1/feed/",
                &pairs,
                now,
                "12345",
                "99.9.9",
                None,
                Some(test_v3_entropy()),
            )
            .map_err(|error| std::io::Error::other(format!("v3 signature failed: {error:?}")))?;
            let ticket = query_value(&query, "_rticket").parse::<u64>()?;
            let query_ts = query_value(&query, "ts").parse::<u64>()?;
            assert_eq!(query_ts, ticket / 1000);
            assert_eq!(
                headers
                    .get("x-khronos")
                    .and_then(|value| value.parse::<u64>().ok()),
                Some(ticket / 1000)
            );
            assert_eq!(
                headers
                    .get("x-ss-req-ticket")
                    .and_then(|value| value.parse::<u64>().ok()),
                Some(ticket)
            );
            if ticket / 1000 > (now as u64 / 1000) {
                observed_crossing = true;
                break;
            }
        }
        assert!(
            observed_crossing,
            "test inputs must force a cross-second ticket"
        );
        Ok(())
    }

    #[test]
    fn v5_ticket_ts_aligned() -> Result<(), Box<dyn std::error::Error>> {
        let now = 1_800_000_000_999i64;
        let state = PlaybackV5State {
            started: 1_799_999_000_000,
            nonce: "ABCDEFGHIJKLMNOPQRSTUVWX".to_owned(),
        };
        let mut observed_crossing = false;
        for salt in 0..32 {
            let pairs = vec![
                ("aid".to_owned(), "1967".to_owned()),
                ("device_id".to_owned(), "12345".to_owned()),
                ("iid".to_owned(), "67890".to_owned()),
                ("_rticket".to_owned(), now.to_string()),
                ("test_salt".to_owned(), salt.to_string()),
            ];
            let (query, headers) =
                sign_playback_v5(&state, &pairs, now, None, Some(test_v3_entropy())).map_err(
                    |error| {
                        std::io::Error::other(format!("playback v5 signature failed: {error:?}"))
                    },
                )?;
            let ticket = query_value(&query, "_rticket").parse::<u64>()?;
            assert_eq!(
                headers
                    .get("x-khronos")
                    .and_then(|value| value.parse::<u64>().ok()),
                Some(ticket / 1000)
            );
            assert_eq!(
                headers
                    .get("x-ss-req-ticket")
                    .and_then(|value| value.parse::<u64>().ok()),
                Some(ticket)
            );
            if ticket / 1000 > (now as u64 / 1000) {
                observed_crossing = true;
                break;
            }
        }
        assert!(
            observed_crossing,
            "test inputs must force a cross-second ticket"
        );
        Ok(())
    }

    #[test]
    fn v3_signer_rejects_timestamp_overflow() {
        let pairs = vec![
            ("aid".to_owned(), "1233".to_owned()),
            ("device_id".to_owned(), "12345".to_owned()),
            ("iid".to_owned(), "67890".to_owned()),
        ];
        let result = sign_request_v3(
            "https://example.test/aweme/v1/feed/",
            &pairs,
            i64::MAX,
            "12345",
            "99.9.9",
            None,
            Some(test_v3_entropy()),
        );
        assert!(result.is_err());
    }

    #[test]
    fn playback_v5_signer_rejects_timestamp_overflow() {
        let state = PlaybackV5State {
            started: 1_799_999_000_000,
            nonce: "ABCDEFGHIJKLMNOPQRSTUVWX".to_owned(),
        };
        let pairs = vec![
            ("aid".to_owned(), "1967".to_owned()),
            ("device_id".to_owned(), "12345".to_owned()),
            ("iid".to_owned(), "67890".to_owned()),
        ];
        let result = sign_playback_v5(&state, &pairs, i64::MAX, None, Some(test_v3_entropy()));
        assert!(result.is_err());
    }

    #[test]
    #[ignore = "runs against pinned Go Core through tools/verify-v103-registration-parity.sh"]
    fn pinned_go_playback_v5_reference_matches_fixed_entropy_vectors()
    -> Result<(), Box<dyn std::error::Error>> {
        let oracle_path = std::env::var_os("BXG_GO_V103_ORACLE_JSON")
            .ok_or_else(|| std::io::Error::other("missing Go oracle output path"))?;
        let oracle_bytes = std::fs::read(oracle_path)?;
        let oracle: serde_json::Value = serde_json::from_slice(&oracle_bytes)?;
        let source_sha = oracle
            .get("source_sha")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| std::io::Error::other("Go oracle source SHA is missing"))?;
        if source_sha != "b4e4685d1f41246b2d418c68322853c4b88a3541" {
            return Err(std::io::Error::other(
                "Go oracle source SHA does not match pinned reference",
            )
            .into());
        }
        let vectors = oracle
            .get("playback_v5")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| std::io::Error::other("Go PlaybackV5 vectors are missing"))?;
        if vectors.len() != 3 {
            return Err(std::io::Error::other(
                "Go PlaybackV5 oracle must contain exactly three vectors",
            )
            .into());
        }
        let state = PlaybackV5State {
            started: 1_799_999_000_000,
            nonce: "ABCDEFGHIJKLMNOPQRSTUVWX".to_owned(),
        };
        let common = vec![
            ("aid".to_owned(), "8662".to_owned()),
            ("device_id".to_owned(), "7100000000000011".to_owned()),
            ("iid".to_owned(), "7200000000000022".to_owned()),
            ("device_type".to_owned(), "25053RT47C".to_owned()),
            ("device_brand".to_owned(), "Redmi".to_owned()),
            ("os_version".to_owned(), "16".to_owned()),
            ("version_name".to_owned(), "7.4.3.32".to_owned()),
            ("channel".to_owned(), "update_64".to_owned()),
            ("_rticket".to_owned(), String::new()),
        ];
        let short_rank = vec![
            ("aid".to_owned(), "8662".to_owned()),
            ("device_id".to_owned(), "7100000000000011".to_owned()),
            ("iid".to_owned(), "7200000000000022".to_owned()),
            ("cell_id".to_owned(), "7470092475068071998".to_owned()),
            ("_rticket".to_owned(), String::new()),
        ];
        let post_body = br#"{"video_id":"123"}"#;
        struct PlaybackV5Case<'a> {
            name: &'a str,
            pairs: &'a [(String, String)],
            body: Option<&'a [u8]>,
        }
        let cases = [
            PlaybackV5Case {
                name: "video_tab_empty_body",
                pairs: &common,
                body: Some(&[]),
            },
            PlaybackV5Case {
                name: "single_v5_post",
                pairs: &common,
                body: Some(post_body),
            },
            PlaybackV5Case {
                name: "short_rank_bodyless",
                pairs: &short_rank,
                body: None,
            },
        ];
        let entropy = test_v3_entropy();
        for (index, case) in cases.into_iter().enumerate() {
            let vector = vectors
                .get(index)
                .ok_or_else(|| std::io::Error::other("missing Go PlaybackV5 vector"))?;
            let go_name = vector
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| std::io::Error::other("Go PlaybackV5 vector name is missing"))?;
            if go_name != case.name {
                return Err(std::io::Error::other(format!(
                    "Go PlaybackV5 vector order/name mismatch: expected {}, got {go_name}",
                    case.name
                ))
                .into());
            }
            let (query, headers) = sign_playback_v5(
                &state,
                case.pairs,
                1_800_000_000_123,
                case.body,
                Some(entropy),
            )?;
            let go_query = vector
                .get("query")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| std::io::Error::other("Go PlaybackV5 query is missing"))?;
            assert_eq!(
                query, go_query,
                "{}: query string differs from Go",
                case.name
            );
            let go_headers = vector
                .get("headers")
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| std::io::Error::other("Go PlaybackV5 headers are missing"))?;
            for header in ["x-khronos", "x-gorgon", "x-helios", "x-xs-from-web"] {
                let expected = go_headers
                    .get(header)
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        std::io::Error::other(format!(
                            "Go {} header {header} is missing",
                            case.name
                        ))
                    })?;
                assert_eq!(
                    headers.get(header).map(String::as_str),
                    Some(expected),
                    "{}: {header} differs from pinned Go",
                    case.name
                );
            }
            match go_headers
                .get("x-ss-stub")
                .and_then(serde_json::Value::as_str)
            {
                Some(expected) => assert_eq!(
                    headers.get("x-ss-stub").map(String::as_str),
                    Some(expected),
                    "{}: x-ss-stub differs from pinned Go",
                    case.name
                ),
                None => assert!(
                    !headers.contains_key("x-ss-stub"),
                    "{}: Rust emitted x-ss-stub for a bodyless request",
                    case.name
                ),
            }
        }
        Ok(())
    }

    #[test]
    fn sm3_abc_matches_standard_vector() {
        assert_eq!(
            hex_lower(&sm3_sum(b"abc")),
            "66c7f0f462eeedd9d1f2d46bdc10e4e24167c4875cf2f7a2297da02b8f4ba8e0"
        );
    }

    #[test]
    fn legacy_gorgon_helios_xmxor_and_medusa_match_go_reference_vectors()
    -> Result<(), Box<dyn std::error::Error>> {
        const QUERY: &str = "iid=7100000000000012&device_id=7100000000000011&ac=wifi&channel=update_64&aid=8662&app_name=novelread&version_code=71332&version_name=7.1.3.32&device_platform=android&os=android&ssmix=a&device_type=25053RT47C&device_brand=Redmi&language=zh&os_api=36&os_version=16&manifest_version_code=71332&resolution=1280*2772&dpi=520&update_version_code=71332&host_abi=arm64-v8a&dragon_device_type=phone&pv_player=71332&compliance_status=0&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&ts=1700000000&_rticket=1700000000123";
        assert_eq!(
            x_gorgon(QUERY, Some(br#"{"a":1}"#), 1_700_000_000, 0x1234),
            "84043412400154ed198c3230d5ff1364e71df6105a46126993c0"
        );
        assert_eq!(
            assemble_helios(1_700_000_000, 2_028_160_147),
            "k0TjeBWFFnRXfkeKlh3Hmx1jLjrfhgCasqsF4XvB1+0eB1Mw"
        );
        let sign_key = decode_hex(MEDUSA_SIGN_KEY_HEX)?;
        let (hash, seed) = key_hash(&sign_key, 2_378_451_149);
        assert_eq!(
            hex_lower(&hash),
            "1b35023431b99a949ab7b70fc50a30216076492a6229d102a7a33fa3a1104170"
        );
        assert_eq!(hex_lower(&seed), "b0dff9ff");
        assert_eq!(
            hex_lower(&xmxor(b"0123456789abcdefghij", &hash)?),
            "5c69c37694106e8cbdb2e074619a1dda6c5a5a65"
        );
        let medusa = assemble_medusa_with_flags(
            "https://api5-normal-sinfonlineb.fqnovel.com/x/v1?aid=8662&device_id=7100000000000011&ts=1700000000",
            Some(br#"{"a":1}"#),
            1_700_000_000,
            "7100000000000011",
            "7.1.3.32",
            Entropy {
                env_launch: 103,
                env_pid: 11_691,
                now_secs: 1_700_000_000,
                message_random: 1_273_073_252,
                random: 2_378_451_149,
                packed_random: 2_253_366_658,
                ..Entropy::default()
            },
            [0x40, 0x01, 0, 0, 0, 0, 0, 0],
        )?;
        assert_eq!(
            medusa,
            "A/FTZfcZDJ/XJo9e1tubFVc+Mn3NSAABthXCoU+OAdYPONbwm9+RyUZ1cbOs05Yl1aeIPCOGtW+GK2b4gMoFqK69oa1CtJNpHvFQ90KOznW75N3Iac3SIC2SIL/AEUa1LqRKHJc0OVAOzCUSF1PpwjNvKQMxteguS4MtQqRWQiRv25xZVCxPuR4K155Yu2XGsfoblNT6sUx3M9mDqh8WhMpoRbPjSwAij42sVoYMhYUMcyYL73j0agwgsSu/bMNgpLXppp9Hd7KwpiRPFCyDMGP892DPSagFV+ndwVa0M9GGxB3ksAgAUUr91XV5uEUA6/MJpv7AUUEpFfk101bKFHLmflVjL4B9K4OEos6OgkIx2gloIAOULcEBroYDODhlyRqqKT7TX53G09xaFF/YpqtuOC6ZkfG6MOBtYCrCeqgLtoubTaE/xh0VOVRVS/mQWvXYhS00Tqcb/ywQaQzDm1eBAxc1SgDLnzwzLAPLrmDI4rDLqaAWcL6yhsqXydzBShsdZOwreQE9pHzhm3Kaw1ZdV/FLHMqIKnuGoGOOAv19acvxPext43+ckznl5fV5pIj1txHIxcgg8/fQMx0xYM9ubLBnL3lZr+x7226u1kUngjM/IFDSCsVcs3QRzyjAGo+2SWLa8Sicyiq1QsQB5Xw0KWMNlA7lA8dRmxrs2ANytt9GeELT6TZqAWwwoCRbae6aXm+j2qgybmCrmffHBE3gZWgQ8pTjpWWRedesWrwwfioLmyWqRmZRl9TgaWiJpFQZwLFz9WnDhbk8/rFeQjtPH+/my02pcdEXl2Onwwg7/iS5nhWwmKn/k378VIdufE0rFeIAKs9npH8SwAuxaT0GEiWv0AZuXppB6clslZlunKcJHHZK2g/UtbSWEodVLcYPhnFt7cZe46GeFxdSUxNb26BpkjTtwLQGqVFFlFqGb5ijjxz6BVEBpXbZVpLW0+OKFDlfKj166UTiQdk4GfWp28mwvGYFiVqlBOew//nfsP/4n8SN"
        );
        Ok(())
    }

    #[test]
    fn mobile_sign_v3_matches_all_go_golden_vectors() -> Result<(), Box<dyn std::error::Error>> {
        let pairs = vec![
            ("aid".to_owned(), "8662".to_owned()),
            ("device_id".to_owned(), "7100000000000011".to_owned()),
            ("iid".to_owned(), "7100000000000012".to_owned()),
            ("device_type".to_owned(), "25053RT47C".to_owned()),
            ("version_name".to_owned(), "7.4.3.32".to_owned()),
            ("channel".to_owned(), "update_64".to_owned()),
        ];
        let (query, headers) = sign_request_v3(
            "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v",
            &pairs,
            1_800_000_000_123,
            "7100000000000011",
            "7.4.3.32",
            None,
            Some(test_v3_entropy()),
        )?;
        assert_eq!(
            query,
            "aid=8662&device_id=7100000000000011&iid=7100000000000012&device_type=25053RT47C&version_name=7.4.3.32&channel=update_64&ts=1800000000&_rticket=1800000000124"
        );
        assert_eq!(
            headers.get("x-gorgon").map(String::as_str),
            Some("8404341200006054f1d3bfe2dd90abd52ffdaa16feece34d7db2")
        );
        assert_eq!(
            headers.get("x-helios").map(String::as_str),
            Some("NBIAAOoj5BKaVw1SCQR0PFpCv0mAvv9JmCn+a0B0j+sA/7fW")
        );
        assert_eq!(
            headers.get("x-ladon").map(String::as_str),
            Some("gXBgUBkBaiNZvzaaX2KYEYijNaSZDPiiR8mfARpcw4Gb+gua")
        );
        assert_eq!(
            headers.get("x-argus").map(String::as_str),
            Some(
                "8oHyrVYEy1xDCDlx64ko40qCRBT7y6Vm3AX5Xs2tZKMmCNm8AzF4ltbVVIXixOtUjPsEdEpAlsim6MyfPyOBUyQWZHb1uUC+GQiTaj+Fh2e8Bccl5y0vG5IlU6kzTU2YMOIDLI7MlYSnGu/yI7yyXg743C8AsuX1j34tSNSiPOEE/s1OKdbiH2lfVPwCd9JBzCSoOL6569Gb28zXFDrpw/tOZQ2Tm36ig9zGrtHdTs4SECgxJ67Xf0AhqcpzOmLZX4ZFuj/h4rriV1j45uJyTr4aBMEYA5moghhIvFBpvsagX/uQ24588rhHXNO8BkCMhCU="
            )
        );
        assert_eq!(
            headers.get("x-medusa").map(String::as_str),
            Some(
                "A9JJa/c6FpHXBZVQ1viBG1cdKHMhQwAB8jVENyIZA3KNGK+EMBCB0361tJQR/3jEZFFxFJPxLxN4qxWX4vh1ykdPu5URgrsA2UDKPtQdARSJzjdd11NVQEF1h6srymcVaOZHKgMYjpvxqk9Fz2ZUy8SqOzzqNvY152+GvvsWcY8hEAwHaySxpCekFmDK01cAnFp9HPntP0zwijH3nRb9yQcuW68PsDgKYcIaprZcSNda3xwlAJhObE5jhvsq/Qaq9hqY6QiE8ACs19VAJaDCzBdd741aBxNYSBZvzguvbMG5ckedutB2Svacg8LbE40f6LSmuPaBOT59He2NJY87vv09fegCC/Kgx8cvnjG7YfpJV1SstoVdFtWLjGvr5NWdI45hqC3RWAj19m46Ta+Uy8wr/19FainodrMwJHHqWhLCvQDBcRaUr96tMZZDY31/U4EmEI3Yrl9gM3tQuKRQxEZv3AzCQllKBkED6V9s2d9yIXnNDJuiYQjQu9rukfUzUXYBuKHP3Rf9g5nSsNLU6lHxWUY2D108eX4BuOdYOgEGuTm1L5x6EG8ennQmkCu3VX4XFZmKHV9eglSLZ45nxkYCzwOieAlgOphCAV3F9kJt98KyGDxSubKiJsnpTVHqHsbZsz1S9Tv01/SVSNz7oXy7m3IkYlrur3g8hPimSCLD19R8gW3XixEmCWtnefUnU6g6HsOA6Heslnhgvqn8GC4VP0Fbj+hwhdS+Rh0/Lhfi2HUUuFNGxH6U/B+WW6L69XnehISb1LdYZ1+SvSh2K+I+S+MSszf5u9CF0WL1Wg3BY7r7x0RQrd+CsCsN6lhd2kWcjN3U4cYEG8OpS5BFMBGHKIAgFrS+5ARLiNrrfbit2kaDamf0/Q6ifas+IrrfyCwz5T4vbo8utsmw9lybpQ26hss0J3qpRnMCf/u6RwJXIoc+VLwWcTSl1Bf/cBtTnrNjHFQKk4xq99AUiutVU84JU6OpdvWo2CJdBCQe//zXHv/812WH"
            )
        );
        Ok(())
    }
    #[test]
    fn playback_v5_signing_is_deterministic_and_satisfies_wire_invariants()
    -> Result<(), Box<dyn std::error::Error>> {
        let state = PlaybackV5State {
            started: 1_799_999_000_000,
            nonce: "ABCDEFGHIJKLMNOPQRSTUVWX".to_owned(),
        };
        let pairs = vec![
            ("aid".to_owned(), "8662".to_owned()),
            ("device_id".to_owned(), "7100000000000011".to_owned()),
            ("iid".to_owned(), "7100000000000012".to_owned()),
            ("device_type".to_owned(), "25053RT47C".to_owned()),
            ("device_brand".to_owned(), "Redmi".to_owned()),
            ("os_version".to_owned(), "16".to_owned()),
            ("version_name".to_owned(), "7.4.3.32".to_owned()),
            ("channel".to_owned(), "update_64".to_owned()),
            ("_rticket".to_owned(), "1800000000123".to_owned()),
        ];
        let entropy = test_v3_entropy();
        let (query_a, headers_a) =
            sign_playback_v5(&state, &pairs, 1_800_000_000_123, Some(&[]), Some(entropy))?;
        let (query_b, headers_b) =
            sign_playback_v5(&state, &pairs, 1_800_000_000_123, Some(&[]), Some(entropy))?;
        assert_eq!(query_a, query_b);
        assert_eq!(headers_a, headers_b);
        assert!(!query_a.contains("ts="));
        let query_hash = sm3_sum(query_a.as_bytes());
        let empty_md5 = md5_raw(&[]);
        let ts = 1_800_000_000u32;
        let iv = get_iv(
            get_iv(get_iv(0x2023_0928, &query_hash), &empty_md5),
            &ts.to_le_bytes(),
        );
        assert_eq!(iv & 15, 12);
        assert_eq!(
            headers_a.get("x-khronos").map(String::as_str),
            Some("1800000000")
        );
        assert_eq!(
            headers_a.get("x-ss-stub").map(String::as_str),
            Some("D41D8CD98F00B204E9800998ECF8427E")
        );
        let gorgon = headers_a.get("x-gorgon").ok_or("missing x-gorgon")?;
        assert_eq!(gorgon.len(), 52);
        assert!(gorgon.starts_with("840434120000"));
        let argus_raw = decode_base64(headers_a.get("x-argus").ok_or("missing x-argus")?)?;
        assert!(argus_raw.len() > 2 && (argus_raw.len() - 2) % 16 == 0);
        assert_eq!(&argus_raw[..2], &[0xf2, 0x81]);
        let medusa_raw = decode_base64(headers_a.get("x-medusa").ok_or("missing x-medusa")?)?;
        assert!(medusa_raw.len() > 24);
        let mut expected_prefix = Vec::with_capacity(20);
        expected_prefix.extend_from_slice(&5u32.to_le_bytes());
        expected_prefix.extend_from_slice(&decode_hex(PLAYBACK_V5_MAGIC_HEX)?);
        for (i, byte) in expected_prefix.iter_mut().enumerate() {
            *byte ^= (ts >> ((i & 3) * 8)) as u8;
        }
        assert_eq!(&medusa_raw[..20], expected_prefix.as_slice());
        assert_eq!(&medusa_raw[22..24], &[0, 1]);

        let (_, headers_nil) =
            sign_playback_v5(&state, &pairs, 1_800_000_000_123, None, Some(entropy))?;
        assert!(!headers_nil.contains_key("x-ss-stub"));
        let (_, headers_post) = sign_playback_v5(
            &state,
            &pairs,
            1_800_000_000_123,
            Some(br#"{"video_id":"123"}"#),
            Some(entropy),
        )?;
        assert_eq!(
            headers_post.get("x-ss-stub").map(String::as_str),
            Some(hex_upper(&md5_raw(br#"{"video_id":"123"}"#)).as_str())
        );
        Ok(())
    }

    #[test]
    fn builtin_signature_backend_signs_all_three_families_through_v103_signer()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::signing::V103Signer;
        use core_model::DeviceProfile;
        let profile: DeviceProfile = serde_json::from_str(include_str!(
            "../../../fixtures/m3/registered_device_profile.json"
        ))?;
        let signer = V103Signer::new(V103BuiltinSignatureBackend::new());
        let cancel = CancellationToken::default();
        let cases = [
            (
                SigningFamily::Legacy,
                "GET",
                "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/tab/v?aid=8662&device_id=7100000000000011&iid=7200000000000022&query=test&ts=1796292672&_rticket=1796292672345",
                None,
            ),
            (
                SigningFamily::MobileSignV3,
                "GET",
                "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/search/suggest/v1/?aid=8662&device_id=7100000000000011&iid=7200000000000022&q=test&ts=1796292672&_rticket=1796292672345",
                None,
            ),
            (
                SigningFamily::PlaybackV5,
                "GET",
                "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/video_tab/video_model/v1/?aid=8662&device_id=7100000000000011&iid=7200000000000022&_rticket=1796292672345",
                Some(Vec::new()),
            ),
            (
                SigningFamily::PlaybackV5,
                "POST",
                "https://api5-normal-sinfonlinea.fqnovel.com/novel/player/video_model/v1/?aid=8662&device_id=7100000000000011&iid=7200000000000022&_rticket=1796292672345",
                Some(br#"{"video_id":"123"}"#.to_vec()),
            ),
            (
                SigningFamily::PlaybackV5,
                "GET",
                "https://api5-normal-sinfonlinea.fqnovel.com/reading/bookapi/bookmall/cell/change/v1/?aid=8662&device_id=7100000000000011&iid=7200000000000022&cell_id=7470092475068071998&_rticket=1796292672345",
                None,
            ),
        ];
        for (family, method, url, body) in cases {
            let signature = signer.sign(
                &SigningInput {
                    method: method.to_owned(),
                    url: url.to_owned(),
                    body,
                    profile: profile.clone(),
                    family,
                },
                &cancel,
            )?;
            for required in [
                "x-gorgon",
                "x-helios",
                "x-medusa",
                "x-khronos",
                "x-ladon",
                "x-argus",
            ] {
                assert!(signature.headers.iter().any(|(key, value)|
                    key.eq_ignore_ascii_case(required) && !value.is_empty()),
                    "{family:?} missing {required}");
            }
            for forbidden in ["accept", "content-type", "x-ss-stub"] {
                assert!(
                    !signature
                        .headers
                        .iter()
                        .any(|(key, _)| key.eq_ignore_ascii_case(forbidden)),
                    "{family:?} leaked non-signature header {forbidden}"
                );
            }
        }
        Ok(())
    }
}
