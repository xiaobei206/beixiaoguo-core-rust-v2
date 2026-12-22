//! Endpoint-scoped signing contracts; algorithms remain injected backends.

use core_model::{CoreError, DeviceProfile, ErrorCode};

use crate::transport::{
    CancellationToken, HttpClient, HttpRequest, HttpResponse, RedirectPolicy, RequestBudget,
    RoundTripper, parse_absolute_url,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SigningFamily {
    Legacy,
    MobileSignV3,
    PlaybackV5,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SigningInput {
    pub method: String,
    pub url: String,
    /// Preserves nil vs empty, matching Go []byte request bodies.
    pub body: Option<Vec<u8>>,
    pub profile: DeviceProfile,
    pub family: SigningFamily,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Signature {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

pub trait SignatureBackend: Send + Sync {
    fn sign(
        &self,
        input: &SigningInput,
        cancel: &CancellationToken,
    ) -> Result<Signature, CoreError>;
}

pub struct V103Signer<B: SignatureBackend> {
    backend: B,
}

fn family_for_path(method: &str, path: &str) -> Option<SigningFamily> {
    match (method, path) {
        ("GET", "/reading/bookapi/video_tab/video_model/v1/")
        | ("POST", "/novel/player/video_model/v1/")
        | ("POST", "/novel/player/multi_video_model/v1/")
        | ("POST", "/novel/player/multi_video_model/player/v1/") => Some(SigningFamily::PlaybackV5),
        ("GET", "/reading/bookapi/search/suggest/v1/") => Some(SigningFamily::MobileSignV3),
        (
            "GET",
            "/reading/bookapi/search/tab/v"
            | "/reading/bookapi/search/cue/v1/"
            | "/reading/bookapi/plan/v1/"
            | "/reading/bookapi/bookmall/cell/change/v1/"
            | "/reading/bookapi/bookmall/tab/v1/"
            | "/reading/user/subscribe/list/v1/"
            | "/reading/bookapi/new_category/front/v1/"
            | "/reading/bookapi/new_category/landing/v1/"
            | "/reading/user/profile/get/v1/",
        ) => Some(SigningFamily::Legacy),
        ("POST", "/novel/player/album_detail/v1/")
        | ("POST", "/reading/distribution/category/landpage/v1/") => Some(SigningFamily::Legacy),
        _ => None,
    }
}

/// Classifies a V103 request using decoded Go QueryUnescape semantics.
/// Invalid percent escapes or malformed query components are not signable.
pub fn classify_signing_family(method: &str, url: &str) -> Option<SigningFamily> {
    let parsed = parse_signing_url(url)?;
    // Go net/url.URL.Path is percent-decoded; keep parsed.path untouched for
    // signature-target comparison and for the original outgoing URL.
    let path = decode_url_path(&parsed.path)?;
    let query_pairs = decode_query_pairs(&parsed.query)?;
    if method != "GET" && method != "POST" {
        return None;
    }

    if method == "POST" && path == "/novel/player/video_model/v1/" {
        return Some(if query_has_key(&query_pairs, "ts") {
            SigningFamily::Legacy
        } else {
            SigningFamily::PlaybackV5
        });
    }

    if method == "POST"
        && (path == "/novel/player/video_detail/v1/"
            || path == "/novel/player/multi_video_detail/player/v1")
    {
        return Some(if query_has_key(&query_pairs, "ts") {
            SigningFamily::Legacy
        } else {
            SigningFamily::PlaybackV5
        });
    }

    if method == "GET" && path == "/reading/bookapi/bookmall/cell/change/v1/" {
        let short_rank = query_has_pair(&query_pairs, "cell_id", "7470092475068071998")
            && !query_has_key(&query_pairs, "ts");
        return Some(if short_rank {
            SigningFamily::PlaybackV5
        } else {
            SigningFamily::Legacy
        });
    }

    if method == "POST" && is_person_works_path(&path) {
        return Some(SigningFamily::Legacy);
    }
    if method == "POST" && is_danmaku_path(&path) {
        return Some(SigningFamily::PlaybackV5);
    }

    family_for_path(method, &path)
}

impl<B: SignatureBackend> V103Signer<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    pub fn family_for(method: &str, path: &str) -> Option<SigningFamily> {
        family_for_path(method, path)
    }

    pub fn family_for_request(method: &str, url: &str) -> Option<SigningFamily> {
        classify_signing_family(method, url)
    }
    pub fn sign(
        &self,
        input: &SigningInput,
        cancel: &CancellationToken,
    ) -> Result<Signature, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::new(ErrorCode::Canceled, "signer.sign"));
        }
        if input.method == "GET" && input.body.as_ref().is_some_and(|body| !body.is_empty()) {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.get_body_forbidden",
            ));
        }
        if parse_signing_url(&input.url).is_none() {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.https_url",
            ));
        }
        let device_id = input.profile.device_id.as_str();
        if device_id.is_empty()
            || device_id.trim() != device_id
            || device_id.len() > 128
            || device_id.chars().any(char::is_control)
        {
            return Err(CoreError::new(
                ErrorCode::SignatureInvalid,
                "signer.device_id",
            ));
        }
        let routed_family = Self::family_for_request(&input.method, &input.url)
            .ok_or_else(|| CoreError::new(ErrorCode::SignatureInvalid, "signer.route"))?;
        if routed_family != input.family {
            return Err(CoreError::new(ErrorCode::SignatureInvalid, "signer.family"));
        }
        validate_timestamp_query(input.family, &input.url)?;
        self.backend.sign(input, cancel)
    }
}

/// Legacy and SignV3 requests end in ts then _rticket; PlaybackV5 has one
/// positive _rticket and forbids ts. Query parameter order is not rewritten.
pub fn validate_timestamp_query(family: SigningFamily, url: &str) -> Result<(), CoreError> {
    let invalid = || CoreError::new(ErrorCode::SignatureInvalid, "signer.timestamp");
    let parsed = parse_signing_url(url).ok_or_else(invalid)?;
    let pairs = decode_query_pairs(&parsed.query).ok_or_else(invalid)?;

    match family {
        SigningFamily::Legacy | SigningFamily::MobileSignV3 => {
            if pairs.len() < 2 {
                return Err(invalid());
            }
            let timestamp_index = pairs.len() - 2;
            let Some((timestamp_key, timestamp_value)) = pairs.get(timestamp_index) else {
                return Err(invalid());
            };
            let Some((ticket_key, ticket_value)) = pairs.get(timestamp_index + 1) else {
                return Err(invalid());
            };
            if timestamp_key.as_slice() != b"ts" || ticket_key.as_slice() != b"_rticket" {
                return Err(invalid());
            }
            if pairs[..timestamp_index]
                .iter()
                .any(|(key, _)| key.as_slice() == b"ts" || key.as_slice() == b"_rticket")
            {
                return Err(invalid());
            }
            let timestamp = positive_query_integer(timestamp_value);
            let ticket = positive_query_integer(ticket_value);
            if !matches!((timestamp, ticket), (Some(ts), Some(rt)) if rt / 1000 == ts) {
                return Err(invalid());
            }
        }
        SigningFamily::PlaybackV5 => {
            // Match Go splitV103PlaybackQuery: even a single positive _rticket
            // is invalid unless the query contains at least two components.
            if pairs.len() < 2 {
                return Err(invalid());
            }
            let tickets: Vec<&[u8]> = pairs
                .iter()
                .filter(|(key, _)| key.as_slice() == b"_rticket")
                .map(|(_, value)| value.as_slice())
                .collect();
            if tickets.len() != 1 || pairs.iter().any(|(key, _)| key.as_slice() == b"ts") {
                return Err(invalid());
            }
            if tickets
                .first()
                .and_then(|value| positive_query_integer(value))
                .is_none()
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

pub fn execute_signed<T: RoundTripper, B: SignatureBackend>(
    client: &HttpClient<T>,
    signer: &V103Signer<B>,
    input: &SigningInput,
    cancel: &CancellationToken,
    budget: &RequestBudget,
) -> Result<HttpResponse, CoreError> {
    let request = HttpRequest {
        method: input.method.clone(),
        url: input.url.clone(),
        headers: Vec::new(),
        body: input.body.clone(),
        signed: false,
    };
    execute_signed_request(
        client,
        signer,
        &request,
        &input.profile,
        input.family,
        cancel,
        budget,
    )
}

/// Signs a request without exposing its original headers to the signing backend.
/// Protocol-owned headers (including Cookie, User-Agent and Content-Type) survive;
/// signature-owned non-sensitive headers replace matching names case-insensitively.
pub fn execute_signed_request<T: RoundTripper, B: SignatureBackend>(
    client: &HttpClient<T>,
    signer: &V103Signer<B>,
    request: &HttpRequest,
    profile: &DeviceProfile,
    family: SigningFamily,
    cancel: &CancellationToken,
    budget: &RequestBudget,
) -> Result<HttpResponse, CoreError> {
    let input = SigningInput {
        method: request.method.clone(),
        url: request.url.clone(),
        body: request.body.clone(),
        profile: profile.clone(),
        family,
    };
    let signature = signer.sign(&input, cancel)?;
    if !same_target(&request.url, &signature.url) {
        return Err(CoreError::new(ErrorCode::SignatureInvalid, "signer.target"));
    }

    let mut signed_request = request.clone();
    signed_request.url = signature.url;
    signed_request.signed = true;
    merge_signature_headers(&mut signed_request.headers, signature.headers)?;
    client.execute(&signed_request, cancel, budget, RedirectPolicy::Deny)
}

fn merge_signature_headers(
    request_headers: &mut Vec<(String, String)>,
    signature_headers: Vec<(String, String)>,
) -> Result<(), CoreError> {
    let mut signature_names: Vec<String> = Vec::with_capacity(signature_headers.len());
    for (name, value) in signature_headers {
        let key = name.to_ascii_lowercase();
        if name.is_empty()
            || value.trim().is_empty()
            || key.contains(['\r', '\n'])
            || matches!(
                key.as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "cookie"
                    | "set-cookie"
                    | "host"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
            )
            || signature_names.iter().any(|existing| existing == &key)
        {
            return Err(CoreError::new(ErrorCode::SignatureInvalid, "signer.header"));
        }
        signature_names.push(key);
        if let Some((_, existing_value)) = request_headers
            .iter_mut()
            .find(|(existing_name, _)| existing_name.eq_ignore_ascii_case(&name))
        {
            *existing_value = value;
        } else {
            request_headers.push((name, value));
        }
    }
    Ok(())
}

fn decode_url_path(raw: &str) -> Option<String> {
    fn hex_value(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }

    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            // Unlike query decoding, '+' is an ordinary path character.
            decoded.push(bytes[index]);
            index += 1;
        }
    }

    String::from_utf8(decoded).ok()
}

fn parse_signing_url(value: &str) -> Option<crate::transport::ParsedHttpUrl> {
    // Match the Go signer: exact lowercase HTTPS, absolute authority, no userinfo,
    // opaque form, fragment, whitespace, backslash or malformed authority.
    let (scheme, _) = value.split_once("://")?;
    if scheme != "https" {
        return None;
    }
    let parsed = parse_absolute_url(value)?;
    // Validate escapes once here. Routing decodes the path separately, while
    // ParsedHttpUrl.path remains the original escaped form for target equality.
    decode_url_path(&parsed.path)?;
    (parsed.scheme == "https").then_some(parsed)
}

fn same_target(original: &str, signed: &str) -> bool {
    let Some(original) = parse_signing_url(original) else {
        return false;
    };
    let Some(signed) = parse_signing_url(signed) else {
        return false;
    };
    original.authority.eq_ignore_ascii_case(&signed.authority) && original.path == signed.path
}

fn decode_query_component(raw: &str) -> Option<Vec<u8>> {
    fn hex_value(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }

    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                let high = hex_value(*bytes.get(index + 1)?)?;
                let low = hex_value(*bytes.get(index + 2)?)?;
                decoded.push((high << 4) | low);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    Some(decoded)
}

fn decode_query_pairs(query: &str) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    if query.is_empty() {
        return Some(Vec::new());
    }
    query
        .split('&')
        .map(|part| {
            let (key, value) = part.split_once('=')?;
            Some((decode_query_component(key)?, decode_query_component(value)?))
        })
        .collect()
}

fn positive_query_integer(value: &[u8]) -> Option<i64> {
    let value = std::str::from_utf8(value).ok()?.parse::<i64>().ok()?;
    (value > 0).then_some(value)
}

fn query_has_key(query: &[(Vec<u8>, Vec<u8>)], expected: &str) -> bool {
    query
        .iter()
        .any(|(key, _)| key.as_slice() == expected.as_bytes())
}

fn query_has_pair(query: &[(Vec<u8>, Vec<u8>)], expected_key: &str, expected_value: &str) -> bool {
    query
        .iter()
        .filter(|(key, value)| {
            key.as_slice() == expected_key.as_bytes()
                && value.as_slice() == expected_value.as_bytes()
        })
        .count()
        == 1
}

fn is_person_works_path(path: &str) -> bool {
    const PREFIX: &str = "/novel/commentapi/user/profile/";
    const SUFFIX: &str = "/v1";
    let Some(id) = path
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(SUFFIX))
    else {
        return false;
    };
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_danmaku_path(path: &str) -> bool {
    if path.starts_with("/reading/danmaku/") || path.starts_with("/novel/danmaku/") {
        return true;
    }

    // Go Core classifies the V103 comment-list endpoint as PlaybackV5
    // despite its commentapi path family. Accept only a numeric content ID
    // and the exact versioned route to avoid broad prefix matches.
    const PREFIX: &str = "/novel/commentapi/comment/list/";
    const SUFFIX: &str = "/v1/";
    let Some(id) = path
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(SUFFIX))
    else {
        return false;
    };
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_minimal_legacy_timestamp_pair() {
        assert!(
            validate_timestamp_query(
                SigningFamily::Legacy,
                "https://api.example.invalid/a?ts=1796292672&_rticket=1796292672345"
            )
            .is_ok()
        );
    }

    #[test]
    fn playback_v5_requires_at_least_two_query_components() {
        assert!(
            validate_timestamp_query(
                SigningFamily::PlaybackV5,
                "https://api.example.invalid/video?_rticket=2000"
            )
            .is_err()
        );
        assert!(
            validate_timestamp_query(
                SigningFamily::PlaybackV5,
                "https://api.example.invalid/video?aid=42&_rticket=2000"
            )
            .is_ok()
        );
    }

    #[test]
    fn rejects_inconsistent_duplicate_and_playback_ts() {
        assert!(
            validate_timestamp_query(
                SigningFamily::Legacy,
                "https://api.example.invalid/a?ts=1&_rticket=2000"
            )
            .is_err()
        );
        assert!(
            validate_timestamp_query(
                SigningFamily::PlaybackV5,
                "https://api.example.invalid/a?ts=2&_rticket=2000"
            )
            .is_err()
        );
        assert!(
            validate_timestamp_query(
                SigningFamily::PlaybackV5,
                "https://api.example.invalid/a?_rticket=2000&_rticket=3000"
            )
            .is_err()
        );
    }
    #[test]
    fn signed_request_preserves_protocol_headers_and_merges_signature_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{Arc, Mutex};
        use std::time::Instant;

        struct CaptureBackend;
        impl SignatureBackend for CaptureBackend {
            fn sign(
                &self,
                input: &SigningInput,
                _cancel: &CancellationToken,
            ) -> Result<Signature, CoreError> {
                Ok(Signature {
                    url: input.url.clone(),
                    headers: vec![("x-ss-req-ticket".to_owned(), "signed-ticket".to_owned())],
                })
            }
        }

        struct CaptureTransport(Arc<Mutex<Option<HttpRequest>>>);
        impl RoundTripper for CaptureTransport {
            fn round_trip(
                &self,
                request: &HttpRequest,
                _cancel: &CancellationToken,
                _deadline: Instant,
                _limits: crate::transport::TransportLimits,
            ) -> Result<HttpResponse, CoreError> {
                *self
                    .0
                    .lock()
                    .map_err(|_| CoreError::new(ErrorCode::Transport, "test.capture.lock"))? =
                    Some(request.clone());
                Ok(HttpResponse {
                    status: 200,
                    final_url: request.url.clone(),
                    headers: Vec::new(),
                    body: br#"{"ok":true}"#.to_vec(),
                })
            }
        }

        let mut profile = valid_anonymous_profile()?;
        profile.device_id = "synthetic-device-id".to_owned();
        profile.install_id = "synthetic-install-id".to_owned();
        let request = HttpRequest {
            method: "POST".to_owned(),
            url: "https://api.example.invalid/reading/distribution/category/landpage/v1/?ts=1796382733&_rticket=1796382733456".to_owned(),
            headers: vec![
                ("User-Agent".to_owned(), "synthetic-agent".to_owned()),
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("x-ss-stub".to_owned(), "synthetic-stub".to_owned()),
                ("Cookie".to_owned(), "ttreq=synthetic-cookie".to_owned()),
            ],
            body: Some(b"{}".to_vec()),
            signed: true,
        };
        let captured = Arc::new(Mutex::new(None));
        let transport = Arc::new(CaptureTransport(Arc::clone(&captured)));
        let client = HttpClient::new(transport, crate::transport::TransportLimits::default())?;
        let budget = RequestBudget::new(2);
        let response = execute_signed_request(
            &client,
            &V103Signer::new(CaptureBackend),
            &request,
            &profile,
            SigningFamily::Legacy,
            &CancellationToken::default(),
            &budget,
        )?;
        assert_eq!(response.status, 200);
        let sent = captured
            .lock()
            .map_err(|_| std::io::Error::other("capture lock"))?
            .clone()
            .ok_or("request was not captured")?;
        assert!(sent.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("x-ss-req-ticket") && value == "signed-ticket"
        }));
        for required in ["user-agent", "content-type", "x-ss-stub", "cookie"] {
            assert!(
                sent.headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(required)),
                "missing protocol header {required}"
            );
        }
        Ok(())
    }

    #[test]
    fn short_filter_post_uses_legacy_signing_family() {
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/reading/distribution/category/landpage/v1/?ts=1796382733&_rticket=1796382733456"
            ),
            Some(SigningFamily::Legacy)
        );
    }

    #[test]
    fn album_detail_post_uses_legacy_signing_family() {
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/player/album_detail/v1/?aid=8662&ts=1796382733&_rticket=1796382733456"
            ),
            Some(SigningFamily::Legacy)
        );
    }

    #[test]
    fn video_model_post_uses_legacy_family_only_after_ts_is_added() {
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/player/video_model/v1/?aid=8662&ts=1796382733&_rticket=1796382733456"
            ),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/player/video_model/v1/?aid=8662&_rticket=1796382733456"
            ),
            Some(SigningFamily::PlaybackV5)
        );
    }

    struct NoopBackend;

    impl SignatureBackend for NoopBackend {
        fn sign(
            &self,
            input: &SigningInput,
            _cancel: &CancellationToken,
        ) -> Result<Signature, CoreError> {
            Ok(Signature {
                url: input.url.clone(),
                headers: Vec::new(),
            })
        }
    }

    #[test]
    fn decodes_go_query_escape_semantics_for_signing_routes() {
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/player/video_detail/v1/?%74s=1&_rticket=1000"
            ),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            classify_signing_family(
                "GET",
                "https://api.example.invalid/reading/bookapi/bookmall/cell/change/v1/?%63ell_id=7470092475068071998&_rticket=2000"
            ),
            Some(SigningFamily::PlaybackV5)
        );
        assert_eq!(
            classify_signing_family(
                "GET",
                "https://api.example.invalid/reading/bookapi/bookmall/cell/change/v1/?cell_id=%37%34%37%30%30%39%32%34%37%35%30%36%38%30%37%31%39%39%38&_rticket=2000"
            ),
            Some(SigningFamily::PlaybackV5)
        );
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/player/video_detail/v1/?%74s%ZZ=1&_rticket=1000"
            ),
            None
        );
    }

    #[test]
    fn rejects_duplicate_or_malformed_decoded_legacy_timestamp_fields() {
        for url in [
            "https://api.example.invalid/a?ts=2&ts=1796292672&_rticket=1796292672345",
            "https://api.example.invalid/a?ts=2&%74s=1796292672&_rticket=1796292672345",
            "https://api.example.invalid/a?ts=1796292672&_rticket=1796292672345&_rticket=1796292672345",
            "https://api.example.invalid/a?ts=1796292672&malformed&_rticket=1796292672345",
            "https://api.example.invalid/a?%ZZ=1796292672&_rticket=1796292672345",
        ] {
            assert!(
                validate_timestamp_query(SigningFamily::Legacy, url).is_err(),
                "{url}"
            );
        }
        assert!(
            validate_timestamp_query(
                SigningFamily::Legacy,
                "https://api.example.invalid/a?%74s=1796292672&_rticket=1796292672345"
            )
            .is_ok()
        );
    }

    #[test]
    fn rejects_noncanonical_method_case() {
        let url = "https://api.example.invalid/reading/bookapi/search/cue/v1/?ts=1796292672&_rticket=1796292672345";
        for method in ["get", "Get", "post", "pOSt"] {
            assert_eq!(classify_signing_family(method, url), None, "{method}");
        }
    }

    #[test]
    fn query_slashes_do_not_change_route_or_target_path() {
        let query_slash = "https://api.example.invalid?redirect=/reading/bookapi/search/cue/v1/";
        assert_eq!(classify_signing_family("GET", query_slash), None);
        assert!(!same_target(
            query_slash,
            "https://api.example.invalid/reading/bookapi/search/cue/v1/"
        ));
    }

    #[test]
    fn percent_escaped_path_matches_go_decoded_route_without_rewriting_target() {
        let literal = "https://api.example.invalid/reading/bookapi/search/cue/v1/?ts=1796292672&_rticket=1796292672345";
        let escaped = "https://api.example.invalid/reading/bookapi/search/cue/v%31/?ts=1796292672&_rticket=1796292672345";
        assert_eq!(
            classify_signing_family("GET", literal),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            classify_signing_family("GET", escaped),
            Some(SigningFamily::Legacy)
        );
        assert!(same_target(escaped, escaped));
        assert!(!same_target(escaped, literal));

        // Percent-decoding is exactly one pass; %25 is not decoded recursively.
        assert_eq!(
            classify_signing_family(
                "GET",
                "https://api.example.invalid/reading/bookapi/search/cue/v%2531/?ts=1796292672&_rticket=1796292672345"
            ),
            None
        );
    }

    #[test]
    fn rejects_malformed_percent_escapes_in_route_paths() {
        for url in [
            "https://api.example.invalid/reading/bookapi/search/cue/v%ZZ/?ts=1796292672&_rticket=1796292672345",
            "https://api.example.invalid/reading/bookapi/search/cue/v%1/?ts=1796292672&_rticket=1796292672345",
        ] {
            assert_eq!(classify_signing_family("GET", url), None, "{url}");
            assert!(
                validate_timestamp_query(SigningFamily::Legacy, url).is_err(),
                "{url}"
            );
        }
    }

    #[test]
    fn decoded_path_drives_person_and_danmaku_numeric_route_shapes() {
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/commentapi/user/profile/%31%32%33/v1?ts=1796292672&_rticket=1796292672345"
            ),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/commentapi/comment/list/%31%32%33/v1/?aid=42&_rticket=2000"
            ),
            Some(SigningFamily::PlaybackV5)
        );
        assert_eq!(
            classify_signing_family(
                "POST",
                "https://api.example.invalid/novel/commentapi/comment/list/%31%2F%32/v1/?aid=42&_rticket=2000"
            ),
            None
        );
    }

    #[test]
    fn short_rank_requires_exactly_one_decoded_cell_id_pair() {
        let one = "https://api.example.invalid/reading/bookapi/bookmall/cell/change/v1/?cell_id=7470092475068071998&_rticket=2000";
        let duplicate = "https://api.example.invalid/reading/bookapi/bookmall/cell/change/v1/?cell_id=7470092475068071998&%63ell_id=7470092475068071998&_rticket=2000";
        assert_eq!(
            classify_signing_family("GET", one),
            Some(SigningFamily::PlaybackV5)
        );
        assert_eq!(
            classify_signing_family("GET", duplicate),
            Some(SigningFamily::Legacy)
        );
    }

    struct CountingBackend(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl SignatureBackend for CountingBackend {
        fn sign(
            &self,
            input: &SigningInput,
            _cancel: &CancellationToken,
        ) -> Result<Signature, CoreError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            Ok(Signature {
                url: input.url.clone(),
                headers: Vec::new(),
            })
        }
    }

    #[test]
    fn signer_rejects_http_before_backend_invocation() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let signer = V103Signer::new(CountingBackend(std::sync::Arc::clone(&calls)));
        let input = SigningInput {
            method: "GET".to_owned(),
            url: "http://api.example.invalid/reading/bookapi/search/cue/v1/?ts=1796292672&_rticket=1796292672345".to_owned(),
            body: None,
            profile: DeviceProfile::default(),
            family: SigningFamily::Legacy,
        };
        assert!(signer.sign(&input, &CancellationToken::default()).is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 0);
    }

    fn valid_anonymous_profile() -> Result<DeviceProfile, serde_json::Error> {
        serde_json::from_str(
            r#"{
                "schema_version": 1,
                "device": {
                    "brand": "Synthetic", "model": "Model-X", "os_version": "17",
                    "os_api": 35, "build": "BUILD.123", "resolution": "2400*1080",
                    "dpi": 420, "channel": "demo"
                },
                "cdid": "synthetic-cdid", "openudid": "synthetic-openudid",
                "clientudid": "synthetic-clientudid", "oaid": "synthetic-oaid",
                "req_id": "synthetic-request-id", "created_at": "2026-12-06T06:00:00Z"
            }"#,
        )
    }

    fn signing_input(profile: DeviceProfile) -> SigningInput {
        SigningInput {
            method: "GET".to_owned(),
            url: "https://api.example.invalid/reading/bookapi/search/cue/v1/?ts=1796292672&_rticket=1796292672345".to_owned(),
            body: None,
            profile,
            family: SigningFamily::Legacy,
        }
    }

    #[test]
    fn signer_rejects_valid_anonymous_profile_before_backend_invocation()
    -> Result<(), Box<dyn std::error::Error>> {
        let profile = valid_anonymous_profile()?;
        assert!(profile.validate().is_ok());
        assert!(profile.device_id.is_empty());
        assert!(profile.install_id.is_empty());

        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let signer = V103Signer::new(CountingBackend(std::sync::Arc::clone(&calls)));
        assert!(
            signer
                .sign(&signing_input(profile), &CancellationToken::default())
                .is_err()
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 0);
        Ok(())
    }

    #[test]
    fn signer_rejects_invalid_registered_device_ids_before_backend_invocation()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = valid_anonymous_profile()?;
        let invalid_ids = [
            " leading-space".to_owned(),
            "trailing-space ".to_owned(),
            "line\nbreak".to_owned(),
            "tab\tcharacter".to_owned(),
            "x".repeat(129),
            "界".repeat(43),
        ];
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let signer = V103Signer::new(CountingBackend(std::sync::Arc::clone(&calls)));

        for device_id in invalid_ids {
            let mut profile = base.clone();
            profile.device_id = device_id;
            profile.install_id = "synthetic-install-id".to_owned();
            assert!(
                signer
                    .sign(&signing_input(profile), &CancellationToken::default())
                    .is_err()
            );
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 0);
        Ok(())
    }

    #[test]
    fn signer_accepts_valid_registered_profile_and_invokes_backend()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut profile = valid_anonymous_profile()?;
        profile.device_id = "synthetic-device-id".to_owned();
        profile.install_id = "synthetic-install-id".to_owned();
        assert!(profile.validate().is_ok());

        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let signer = V103Signer::new(CountingBackend(std::sync::Arc::clone(&calls)));
        let signature = signer.sign(&signing_input(profile), &CancellationToken::default())?;
        assert!(signature.url.contains("/reading/bookapi/search/cue/v1/"));
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 1);
        Ok(())
    }

    #[test]
    fn maps_go_v103_endpoint_signing_families() {
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "GET",
                "https://api.example.invalid/reading/bookapi/search/suggest/v1/?q=a"
            ),
            Some(SigningFamily::MobileSignV3)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "GET",
                "https://api.example.invalid/reading/bookapi/search/cue/v1/?ts=1&_rticket=1000"
            ),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "GET",
                "https://api.example.invalid/reading/bookapi/bookmall/cell/change/v1/?cell_id=7470092475068071998&_rticket=2000"
            ),
            Some(SigningFamily::PlaybackV5)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "GET",
                "https://api.example.invalid/reading/bookapi/bookmall/cell/change/v1/?cell_id=7470092475068071998&ts=1&_rticket=1000"
            ),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "POST",
                "https://api.example.invalid/novel/player/video_detail/v1/?_rticket=2000"
            ),
            Some(SigningFamily::PlaybackV5)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "POST",
                "https://api.example.invalid/novel/player/video_detail/v1/?ts=1&_rticket=1000"
            ),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "POST",
                "https://api.example.invalid/novel/commentapi/user/profile/12345/v1?ts=1&_rticket=1000"
            ),
            Some(SigningFamily::Legacy)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "POST",
                "https://api.example.invalid/novel/commentapi/comment/list/12345678/v1/?_rticket=2000"
            ),
            Some(SigningFamily::PlaybackV5)
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "POST",
                "https://api.example.invalid/novel/commentapi/comment/list/not-a-number/v1/?_rticket=2000"
            ),
            None
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "GET",
                "https://api.example.invalid/novel/commentapi/comment/list/12345678/v1/?_rticket=2000"
            ),
            None
        );
        assert_eq!(
            V103Signer::<NoopBackend>::family_for_request(
                "POST",
                "https://api.example.invalid/not-allowlisted/?_rticket=2000"
            ),
            None
        );
    }

    #[test]
    fn signer_rejects_nonempty_get_body_before_backend_invocation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut profile = valid_anonymous_profile()?;
        profile.device_id = "synthetic-device-id".to_owned();
        profile.install_id = "synthetic-install-id".to_owned();
        let mut input = signing_input(profile);
        input.body = Some(vec![1]);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let signer = V103Signer::new(CountingBackend(std::sync::Arc::clone(&calls)));
        assert!(signer.sign(&input, &CancellationToken::default()).is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 0);
        Ok(())
    }
}
