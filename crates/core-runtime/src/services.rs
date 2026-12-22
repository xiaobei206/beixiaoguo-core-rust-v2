//! Provider-neutral cross-platform services for catalog, network, prewarm and danmaku.
//!
//! The Core owns deterministic policy and bounded merging. Host adapters perform
//! actual HTTP/DNS operations, media cache writes, and optional remote synchronization.

use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::net::IpAddr;

const MAX_SUGGESTIONS_PER_SOURCE: usize = 1_000;
const MAX_FEED_INPUT: usize = 10_000;
const MAX_FEED_PAGE: usize = 1_000;
const MAX_SEEN_IDS: usize = 50_000;
const MAX_CDN_CANDIDATES: usize = 128;
const MAX_RESOLVED_ADDRESSES_PER_CANDIDATE: usize = 32;
const MAX_PREWARM_CANDIDATES: usize = 256;
const MAX_DANMAKU_INPUT: usize = 20_000;
const MAX_DANMAKU_OUTPUT: usize = 5_000;
const MAX_TEXT_BYTES: usize = 4 * 1024;
const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceError {
    InvalidInput,
    InvalidLimit,
    NoEligibleEndpoint,
}

impl ServiceError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_service_input",
            Self::InvalidLimit => "invalid_service_limit",
            Self::NoEligibleEndpoint => "no_eligible_endpoint",
        }
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidInput => "The service input is malformed or exceeds its bound.",
            Self::InvalidLimit => "The requested service limit is outside the supported range.",
            Self::NoEligibleEndpoint => "No healthy, unexpired HTTPS endpoint is eligible.",
        }
    }
}

impl Display for ServiceError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl Error for ServiceError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchSuggestion {
    pub text: String,
    pub score: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergedSuggestion {
    pub text: String,
    pub score: i32,
    pub sources: Vec<String>,
}

/// Merge results from two independently queried sources. The host performs the source I/O.
pub fn merge_search_suggestions(
    primary: &[SearchSuggestion],
    secondary: &[SearchSuggestion],
    limit: usize,
) -> Result<Vec<MergedSuggestion>, ServiceError> {
    if limit == 0
        || limit > 100
        || primary.len() > MAX_SUGGESTIONS_PER_SOURCE
        || secondary.len() > MAX_SUGGESTIONS_PER_SOURCE
    {
        return Err(ServiceError::InvalidLimit);
    }

    let mut merged: Vec<MergedSuggestion> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();

    for (source, suggestions) in [("primary", primary), ("secondary", secondary)] {
        for suggestion in suggestions {
            let text = suggestion.text.trim();
            if text.is_empty() || text.len() > 512 || text.chars().any(char::is_control) {
                continue;
            }
            let normalized = normalize_text(text);
            if normalized.is_empty() {
                continue;
            }

            if let Some(index) = positions.get(&normalized).copied() {
                if let Some(existing) = merged.get_mut(index) {
                    existing.score = existing.score.max(suggestion.score);
                    if !existing.sources.iter().any(|value| value == source) {
                        existing.sources.push(source.to_owned());
                    }
                }
                continue;
            }

            positions.insert(normalized, merged.len());
            merged.push(MergedSuggestion {
                text: text.to_owned(),
                score: suggestion.score,
                sources: vec![source.to_owned()],
            });
        }
    }

    // Stable sorting keeps primary-source order as the tie-breaker.
    merged.sort_by_key(|item| std::cmp::Reverse(item.score));
    merged.truncate(limit);
    Ok(merged)
}

/// Mutable source health policy. The caller owns and persists one instance per source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceCircuitBreaker {
    failure_threshold: u32,
    cooldown_ms: u64,
    consecutive_failures: u32,
    open_until_ms: u64,
    half_open_probe_until_ms: u64,
}

impl SourceCircuitBreaker {
    pub fn new(failure_threshold: u32, cooldown_ms: u64) -> Result<Self, ServiceError> {
        if failure_threshold == 0 || failure_threshold > 100 || cooldown_ms == 0 {
            return Err(ServiceError::InvalidLimit);
        }
        Ok(Self {
            failure_threshold,
            cooldown_ms,
            consecutive_failures: 0,
            open_until_ms: 0,
            half_open_probe_until_ms: 0,
        })
    }

    /// After cooldown, admit only one half-open probe until its outcome is recorded
    /// or its bounded probe lease expires.
    pub fn allow_request(&mut self, now_ms: u64) -> bool {
        self.allow_request_with_probe_timeout(now_ms, self.cooldown_ms)
    }

    pub fn allow_request_with_probe_timeout(&mut self, now_ms: u64, probe_timeout_ms: u64) -> bool {
        if self.open_until_ms > now_ms {
            return false;
        }
        if self.open_until_ms != 0 {
            if self.half_open_probe_until_ms > now_ms
                || (now_ms == u64::MAX && self.half_open_probe_until_ms == u64::MAX)
            {
                return false;
            }
            self.half_open_probe_until_ms = now_ms.saturating_add(probe_timeout_ms.max(1)).max(1);
        }
        true
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.open_until_ms = 0;
        self.half_open_probe_until_ms = 0;
    }

    pub fn record_failure(&mut self, now_ms: u64) {
        self.half_open_probe_until_ms = 0;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= self.failure_threshold {
            self.open_until_ms = now_ms.saturating_add(self.cooldown_ms).max(1);
        }
    }

    pub fn open_until_ms(&self) -> u64 {
        self.open_until_ms
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeedFilterResult {
    /// Original indices let a host preserve every field of its feed DTO.
    pub kept_indices: Vec<usize>,
    pub kept_ids: Vec<String>,
    pub next_seen_ids: Vec<String>,
    pub dropped_duplicate_count: usize,
    pub dropped_invalid_count: usize,
}

/// Filter a ForYou page against prior and in-page seen IDs. Persist next_seen_ids in the app.
pub fn filter_feed_ids(
    ids: &[String],
    prior_seen_ids: &[String],
    limit: usize,
    max_seen_ids: usize,
) -> Result<FeedFilterResult, ServiceError> {
    if ids.len() > MAX_FEED_INPUT
        || prior_seen_ids.len() > MAX_SEEN_IDS
        || limit == 0
        || limit > MAX_FEED_PAGE
        || max_seen_ids == 0
        || max_seen_ids > MAX_SEEN_IDS
    {
        return Err(ServiceError::InvalidLimit);
    }

    let mut ordered_seen = VecDeque::new();
    let mut seen = HashSet::new();
    // Page-local dedupe is independent of the rolling persistence window. Evicting
    // an old ID from that window must never allow a duplicate later in this page.
    let mut page_seen = HashSet::new();
    for id in prior_seen_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty()
            && trimmed.len() <= 256
            && !trimmed.chars().any(char::is_control)
            && seen.insert(trimmed.to_owned())
        {
            ordered_seen.push_back(trimmed.to_owned());
        }
    }
    while ordered_seen.len() > max_seen_ids {
        if let Some(oldest) = ordered_seen.pop_front() {
            seen.remove(&oldest);
        }
    }

    let mut result = FeedFilterResult {
        kept_indices: Vec::new(),
        kept_ids: Vec::new(),
        next_seen_ids: Vec::new(),
        dropped_duplicate_count: 0,
        dropped_invalid_count: 0,
    };

    for (index, id) in ids.iter().enumerate() {
        if result.kept_indices.len() >= limit {
            break;
        }
        let id = id.trim();
        if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
            result.dropped_invalid_count = result.dropped_invalid_count.saturating_add(1);
            continue;
        }
        let owned = id.to_owned();
        if !page_seen.insert(owned.clone()) || !seen.insert(owned.clone()) {
            result.dropped_duplicate_count = result.dropped_duplicate_count.saturating_add(1);
            continue;
        }

        ordered_seen.push_back(owned.clone());
        result.kept_indices.push(index);
        result.kept_ids.push(owned);
        while ordered_seen.len() > max_seen_ids {
            if let Some(oldest) = ordered_seen.pop_front() {
                seen.remove(&oldest);
            }
        }
    }
    result.next_seen_ids = ordered_seen.into_iter().collect();
    Ok(result)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CdnCandidate {
    /// Keep the hostname URL for TLS/SNI and certificate verification.
    pub url: String,
    /// Host-measured RTT; zero means not yet measured.
    pub latency_ms: u64,
    pub failure_count: u32,
    pub circuit_open_until_ms: u64,
    /// Zero means no known expiry; otherwise this is the DNS/CDN record expiry.
    pub expires_at_ms: u64,
    /// IPs supplied by a trusted host resolver; the Core never rewrites the URL host.
    pub resolved_addresses: Vec<String>,
}

/// Rank host-resolved HTTPS candidates. DNS, probes, and HTTP are performed by the host adapter.
pub fn rank_cdn_candidates(
    candidates: &[CdnCandidate],
    now_ms: u64,
) -> Result<Vec<CdnCandidate>, ServiceError> {
    if candidates.is_empty() || candidates.len() > MAX_CDN_CANDIDATES {
        return Err(ServiceError::InvalidLimit);
    }

    let mut eligible: Vec<(u64, usize, CdnCandidate)> = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        if candidate.resolved_addresses.len() > MAX_RESOLVED_ADDRESSES_PER_CANDIDATE {
            return Err(ServiceError::InvalidLimit);
        }
        if !is_valid_https_url(&candidate.url)
            || candidate.circuit_open_until_ms > now_ms
            || (candidate.expires_at_ms != 0 && candidate.expires_at_ms <= now_ms)
        {
            continue;
        }

        let mut seen_ips = HashSet::new();
        let resolved_addresses = candidate
            .resolved_addresses
            .iter()
            .filter_map(|address| address.parse::<IpAddr>().ok())
            .filter(|ip| is_public_unicast_ip(*ip))
            .map(|ip| ip.to_string())
            .filter(|ip| seen_ips.insert(ip.clone()))
            .collect::<Vec<_>>();
        if !candidate.resolved_addresses.is_empty() && resolved_addresses.is_empty() {
            continue;
        }

        let measured_latency = if candidate.latency_ms == 0 {
            5_000
        } else {
            candidate.latency_ms.min(60_000)
        };
        let failure_penalty = u64::from(candidate.failure_count.min(2_000)).saturating_mul(500);
        let score = measured_latency.saturating_add(failure_penalty);
        let mut clean = candidate.clone();
        clean.resolved_addresses = resolved_addresses;
        eligible.push((score, index, clean));
    }

    eligible.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    if eligible.is_empty() {
        return Err(ServiceError::NoEligibleEndpoint);
    }
    Ok(eligible
        .into_iter()
        .map(|(_, _, candidate)| candidate)
        .collect())
}

pub fn is_valid_https_url(url: &str) -> bool {
    if url.len() > 8_192
        || url
            .bytes()
            .any(|byte| byte <= 0x20 || byte == 0x7f || byte == b'\\' || byte == b'#')
        || url.chars().any(char::is_control)
    {
        return false;
    }
    let Some(rest) = url
        .get(..8)
        .filter(|scheme| scheme.eq_ignore_ascii_case("https://"))
        .and_then(|_| url.get(8..))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.starts_with('[') {
        return false;
    }

    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, Some(port)),
        Some(_) => return false,
        None => (authority, None),
    };
    if host.is_empty()
        || host.len() > 253
        || !host.is_ascii()
        || port.is_some_and(|value| !valid_port(value))
        || host.parse::<IpAddr>().is_ok()
    {
        return false;
    }

    let labels = host.split('.').collect::<Vec<_>>();
    if labels.len() < 2
        || !labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return false;
    }

    let Some(tld) = labels.last() else {
        return false;
    };
    // Reject localhost/mDNS names and numeric or hexadecimal TLDs used by
    // alternative IPv4 parsers (for example 0177.0.0.1 or 0x7f.0x1).
    let hex_tld = tld.len() > 2
        && tld
            .get(..2)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("0x"))
        && tld[2..].bytes().all(|byte| byte.is_ascii_hexdigit());
    !(tld.eq_ignore_ascii_case("localhost")
        || tld.eq_ignore_ascii_case("local")
        || tld.bytes().all(|byte| byte.is_ascii_digit())
        || hex_tld)
}

fn is_public_unicast_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(address) => {
            let octets = address.octets();
            let first = octets[0];
            let second = octets[1];
            let third = octets[2];
            !(address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_broadcast()
                || address.is_multicast()
                || address.is_unspecified()
                || first == 0
                || first >= 224
                || (first == 100 && (64..=127).contains(&second))
                || (first == 192 && second == 0 && (third == 0 || third == 2))
                || (first == 198 && (second == 18 || second == 19))
                || (first == 198 && second == 51 && third == 100)
                || (first == 203 && second == 0 && third == 113))
        }
        IpAddr::V6(address) => {
            let segments = address.segments();
            if segments[..5].iter().all(|segment| *segment == 0) && segments[5] == 0xffff {
                let octets = address.octets();
                return is_public_unicast_ip(IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                )));
            }
            !((segments[0] & 0xe000) != 0x2000
                || address.is_loopback()
                || address.is_unspecified()
                || address.is_multicast()
                || (segments[0] == 0x2001 && segments[1] == 0x0db8))
                && !(segments[0] == 0x2001 && segments[1] == 0x0000)
                && segments[0] != 0x2002
        }
    }
}

fn valid_port(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value
            .parse::<u32>()
            .is_ok_and(|port| (1..=65_535).contains(&port))
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrewarmCandidate {
    pub episode_id: String,
    /// Must already be the 1080p rendition chosen by the playback adapter.
    pub url_1080p: String,
    pub estimated_bytes: u64,
    pub cached: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrewarmEnvironment {
    pub on_wifi: bool,
    pub metered: bool,
    pub low_power: bool,
    pub app_foreground: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrewarmPolicy {
    pub enabled: bool,
    pub wifi_only: bool,
    pub max_items: usize,
    pub max_total_bytes: u64,
    pub max_item_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrewarmPlanItem {
    pub episode_id: String,
    pub url: String,
    pub estimated_bytes: u64,
    pub priority: i32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PrewarmPlan {
    pub items: Vec<PrewarmPlanItem>,
    pub reserved_bytes: u64,
    pub skipped_cached: usize,
    pub skipped_invalid: usize,
    pub skipped_budget: usize,
    pub skipped_environment: usize,
}

/// Build a bounded plan for future 1080p segments; the host performs downloads and cache writes.
pub fn plan_1080p_prewarm(
    candidates: &[PrewarmCandidate],
    environment: PrewarmEnvironment,
    policy: PrewarmPolicy,
) -> Result<PrewarmPlan, ServiceError> {
    if candidates.len() > MAX_PREWARM_CANDIDATES
        || policy.max_items == 0
        || policy.max_items > 8
        || policy.max_total_bytes == 0
        || policy.max_total_bytes > 512 * MIB
        || policy.max_item_bytes == 0
        || policy.max_item_bytes > 256 * MIB
        || policy.max_item_bytes > policy.max_total_bytes
    {
        return Err(ServiceError::InvalidLimit);
    }

    let mut plan = PrewarmPlan::default();
    let environment_allows = policy.enabled
        && !environment.low_power
        && environment.app_foreground
        && (!policy.wifi_only || (environment.on_wifi && !environment.metered));
    if !environment_allows {
        plan.skipped_environment = candidates.len();
        return Ok(plan);
    }

    let mut seen_episodes = HashSet::new();
    let mut seen_urls = HashSet::new();
    for candidate in candidates {
        if candidate.cached {
            plan.skipped_cached = plan.skipped_cached.saturating_add(1);
            continue;
        }
        let episode_id = candidate.episode_id.trim();
        if episode_id.is_empty()
            || episode_id.len() > 256
            || episode_id.chars().any(char::is_control)
            || !is_valid_https_url(&candidate.url_1080p)
            || candidate.estimated_bytes == 0
        {
            plan.skipped_invalid = plan.skipped_invalid.saturating_add(1);
            continue;
        }
        if !seen_episodes.insert(episode_id.to_owned())
            || !seen_urls.insert(candidate.url_1080p.clone())
        {
            plan.skipped_invalid = plan.skipped_invalid.saturating_add(1);
            continue;
        }
        if candidate.estimated_bytes > policy.max_item_bytes
            || plan.items.len() >= policy.max_items
            || plan
                .reserved_bytes
                .saturating_add(candidate.estimated_bytes)
                > policy.max_total_bytes
        {
            plan.skipped_budget = plan.skipped_budget.saturating_add(1);
            continue;
        }

        let priority = 100_i32.saturating_sub(i32::try_from(plan.items.len()).unwrap_or(99));
        plan.reserved_bytes = plan
            .reserved_bytes
            .saturating_add(candidate.estimated_bytes);
        plan.items.push(PrewarmPlanItem {
            episode_id: episode_id.to_owned(),
            url: candidate.url_1080p.clone(),
            estimated_bytes: candidate.estimated_bytes,
            priority,
        });
    }
    Ok(plan)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DanmakuEntry {
    pub id: String,
    pub series_id: String,
    pub episode_id: String,
    pub text: String,
    pub offset_ms: i64,
    pub created_at_ms: u64,
    pub likes: u64,
    pub device_id: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DanmakuMergeResult {
    pub items: Vec<DanmakuEntry>,
    pub dropped_duplicate_count: usize,
    pub dropped_stale_count: usize,
    pub dropped_invalid_count: usize,
    pub dropped_limit_count: usize,
}

/// Merge local and remote pools deterministically. Remote transport remains an optional host adapter.
pub fn merge_danmaku_pool(
    local: &[DanmakuEntry],
    remote: &[DanmakuEntry],
    series_id: &str,
    episode_id: &str,
    now_ms: u64,
    max_items: usize,
    max_age_ms: u64,
) -> Result<DanmakuMergeResult, ServiceError> {
    let series_id = series_id.trim();
    let episode_id = episode_id.trim();
    if series_id.is_empty()
        || series_id.len() > 256
        || series_id.chars().any(char::is_control)
        || episode_id.is_empty()
        || episode_id.len() > 256
        || episode_id.chars().any(char::is_control)
        || max_items == 0
        || max_items > MAX_DANMAKU_OUTPUT
        || max_age_ms == 0
        || local.len().saturating_add(remote.len()) > MAX_DANMAKU_INPUT
    {
        return Err(ServiceError::InvalidLimit);
    }

    let mut result = DanmakuMergeResult::default();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for entry in local.iter().chain(remote.iter()) {
        let entry_series_id = entry.series_id.trim();
        let entry_episode_id = entry.episode_id.trim();
        let trimmed_text = entry.text.trim();
        let trimmed_id = entry.id.trim();
        let trimmed_device = entry.device_id.trim();
        if entry_series_id != series_id
            || entry_episode_id != episode_id
            || entry_series_id.chars().any(char::is_control)
            || entry_episode_id.chars().any(char::is_control)
            || trimmed_text.is_empty()
            || trimmed_text.len() > MAX_TEXT_BYTES
            || trimmed_text.chars().any(char::is_control)
            || trimmed_id.len() > 256
            || trimmed_id.chars().any(char::is_control)
            || trimmed_device.len() > 256
            || trimmed_device.chars().any(char::is_control)
            || entry.offset_ms < 0
        {
            result.dropped_invalid_count = result.dropped_invalid_count.saturating_add(1);
            continue;
        }
        if entry.created_at_ms != 0 {
            if entry.created_at_ms > now_ms.saturating_add(300_000) {
                result.dropped_invalid_count = result.dropped_invalid_count.saturating_add(1);
                continue;
            }
            if now_ms.saturating_sub(entry.created_at_ms) > max_age_ms {
                result.dropped_stale_count = result.dropped_stale_count.saturating_add(1);
                continue;
            }
        }

        let mut normalized_entry = entry.clone();
        normalized_entry.series_id = entry_series_id.to_owned();
        normalized_entry.episode_id = entry_episode_id.to_owned();
        normalized_entry.id = trimmed_id.to_owned();
        normalized_entry.text = trimmed_text.to_owned();
        normalized_entry.device_id = trimmed_device.to_owned();

        let keys = danmaku_keys(&normalized_entry);
        if let Some(index) = keys.iter().find_map(|key| positions.get(key).copied()) {
            result.dropped_duplicate_count = result.dropped_duplicate_count.saturating_add(1);
            if let Some(existing) = result.items.get_mut(index) {
                let existing_has_id = !existing.id.is_empty();
                let candidate_has_id = !normalized_entry.id.is_empty();
                let max_likes = existing.likes.max(normalized_entry.likes);
                if (
                    candidate_has_id,
                    normalized_entry.created_at_ms,
                    normalized_entry.likes,
                ) > (existing_has_id, existing.created_at_ms, existing.likes)
                {
                    *existing = normalized_entry;
                }
                existing.likes = max_likes;
            }
            for key in keys {
                positions.entry(key).or_insert(index);
            }
            continue;
        }
        let index = result.items.len();
        for key in keys {
            positions.insert(key, index);
        }
        result.items.push(normalized_entry);
    }

    result.items.sort_by(|left, right| {
        left.offset_ms
            .cmp(&right.offset_ms)
            .then_with(|| left.created_at_ms.cmp(&right.created_at_ms))
            .then_with(|| left.id.cmp(&right.id))
    });
    if result.items.len() > max_items {
        result.dropped_limit_count = result.items.len().saturating_sub(max_items);
        result.items.truncate(max_items);
    }
    Ok(result)
}

fn danmaku_keys(entry: &DanmakuEntry) -> Vec<String> {
    let mut keys = Vec::with_capacity(2);
    if !entry.id.is_empty() {
        keys.push(format!(
            "id:{}:{}:{}",
            entry.series_id, entry.episode_id, entry.id
        ));
    }
    keys.push(format!(
        "text:{}:{}:{}:{}",
        entry.series_id,
        entry.episode_id,
        entry.offset_ms,
        normalize_text(&entry.text)
    ));
    keys
}

fn normalize_text(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{
        CdnCandidate, DanmakuEntry, PrewarmCandidate, PrewarmEnvironment, PrewarmPolicy,
        SearchSuggestion, ServiceError, SourceCircuitBreaker, filter_feed_ids, is_valid_https_url,
        merge_danmaku_pool, merge_search_suggestions, plan_1080p_prewarm, rank_cdn_candidates,
    };
    use std::error::Error;

    #[test]
    fn merges_suggestions_across_sources_and_deduplicates_case_and_space()
    -> Result<(), Box<dyn Error>> {
        let invalid_suggestion = vec![SearchSuggestion {
            text: format!("a{}b", char::from(1)),
            score: 100,
        }];
        assert!(merge_search_suggestions(&invalid_suggestion, &[], 10)?.is_empty());
        let primary = vec![
            SearchSuggestion {
                text: "  Star Light ".to_owned(),
                score: 4,
            },
            SearchSuggestion {
                text: "Spring Letter".to_owned(),
                score: 3,
            },
        ];
        let secondary = vec![
            SearchSuggestion {
                text: "star light".to_owned(),
                score: 9,
            },
            SearchSuggestion {
                text: "Three AM".to_owned(),
                score: 5,
            },
        ];
        let merged = merge_search_suggestions(&primary, &secondary, 10)?;
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].text, "Star Light");
        assert_eq!(merged[0].score, 9);
        assert_eq!(
            merged[0].sources,
            vec!["primary".to_owned(), "secondary".to_owned()]
        );
        Ok(())
    }

    #[test]
    fn source_breaker_opens_then_allows_one_half_open_probe() -> Result<(), Box<dyn Error>> {
        let mut breaker = SourceCircuitBreaker::new(2, 1_000)?;
        assert!(breaker.allow_request(10));
        breaker.record_failure(10);
        assert!(breaker.allow_request(20));
        breaker.record_failure(20);
        assert_eq!(breaker.open_until_ms(), 1_020);
        assert!(!breaker.allow_request(1_019));
        assert!(breaker.allow_request(1_020));
        assert!(!breaker.allow_request(1_020));
        breaker.record_success();
        assert!(breaker.allow_request(1_021));
        assert_eq!(breaker.consecutive_failures(), 0);
        Ok(())
    }

    #[test]
    fn feed_filter_removes_prior_seen_and_within_page_duplicates() -> Result<(), Box<dyn Error>> {
        let ids = vec![
            "old".to_owned(),
            "new".to_owned(),
            "new".to_owned(),
            "third".to_owned(),
        ];
        let seen = vec!["old".to_owned()];
        let filtered = filter_feed_ids(&ids, &seen, 10, 10)?;
        assert_eq!(
            filtered.kept_ids,
            vec!["new".to_owned(), "third".to_owned()]
        );
        assert_eq!(filtered.kept_indices, vec![1, 3]);
        assert_eq!(filtered.dropped_duplicate_count, 2);
        assert!(filtered.next_seen_ids.contains(&"old".to_owned()));
        Ok(())
    }

    #[test]
    fn page_deduplication_survives_seen_window_eviction() -> Result<(), Box<dyn Error>> {
        let ids = vec!["a".to_owned(), "b".to_owned(), "a".to_owned()];
        let filtered = filter_feed_ids(&ids, &[], 10, 1)?;
        assert_eq!(filtered.kept_ids, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(filtered.dropped_duplicate_count, 1);
        assert_eq!(filtered.next_seen_ids, vec!["b".to_owned()]);
        Ok(())
    }

    #[test]
    fn endpoint_rank_skips_open_expired_and_invalid_tls_candidates() -> Result<(), Box<dyn Error>> {
        assert!(is_valid_https_url("https://cdn.example.test/path.mp4"));
        assert!(is_valid_https_url("https://cdn.example.test:8443/path.mp4"));
        assert!(!is_valid_https_url("https://[2001:db8::1]:8443/path.mp4"));
        assert!(!is_valid_https_url("https://127.0.0.1/path.mp4"));
        assert!(!is_valid_https_url("https://192.168.1.1/path.mp4"));
        assert!(!is_valid_https_url("http://cdn.example.test/path.mp4"));
        assert!(!is_valid_https_url(
            "https://user:secret@cdn.example.test/path.mp4"
        ));
        assert!(!is_valid_https_url(
            "https://cdn.example.test:not-a-port/path.mp4"
        ));
        assert!(!is_valid_https_url("https://cdn..example.test/path.mp4"));
        assert!(!is_valid_https_url("https://2001:db8::1/path.mp4"));
        let candidates = vec![
            CdnCandidate {
                url: "https://slow.example.test/v.m3u8".to_owned(),
                latency_ms: 800,
                failure_count: 0,
                circuit_open_until_ms: 0,
                expires_at_ms: 0,
                resolved_addresses: vec![],
            },
            CdnCandidate {
                url: "https://fast.example.test/v.m3u8".to_owned(),
                latency_ms: 40,
                failure_count: 0,
                circuit_open_until_ms: 0,
                expires_at_ms: 0,
                resolved_addresses: vec![
                    "127.0.0.1".to_owned(),
                    "169.254.169.254".to_owned(),
                    "93.184.216.34".to_owned(),
                ],
            },
            CdnCandidate {
                url: "https://open.example.test/v.m3u8".to_owned(),
                latency_ms: 1,
                failure_count: 0,
                circuit_open_until_ms: 9_000,
                expires_at_ms: 0,
                resolved_addresses: vec![],
            },
            CdnCandidate {
                url: "https://expired.example.test/v.m3u8".to_owned(),
                latency_ms: 1,
                failure_count: 0,
                circuit_open_until_ms: 0,
                expires_at_ms: 500,
                resolved_addresses: vec![],
            },
        ];
        let ranked = rank_cdn_candidates(&candidates, 1_000)?;
        assert_eq!(ranked[0].url, "https://fast.example.test/v.m3u8");
        assert_eq!(ranked.len(), 2);
        assert_eq!(
            ranked[0].resolved_addresses,
            vec!["93.184.216.34".to_owned()]
        );
        Ok(())
    }

    #[test]
    fn prewarm_is_wifi_gated_cached_aware_and_byte_bounded() -> Result<(), Box<dyn Error>> {
        let candidates = vec![
            PrewarmCandidate {
                episode_id: "ep1".to_owned(),
                url_1080p: "https://cdn.example.test/ep1.mp4".to_owned(),
                estimated_bytes: 80 * 1024 * 1024,
                cached: false,
            },
            PrewarmCandidate {
                episode_id: "ep2".to_owned(),
                url_1080p: "https://cdn.example.test/ep2.mp4".to_owned(),
                estimated_bytes: 80 * 1024 * 1024,
                cached: false,
            },
            PrewarmCandidate {
                episode_id: "ep3".to_owned(),
                url_1080p: "https://cdn.example.test/ep3.mp4".to_owned(),
                estimated_bytes: 10 * 1024 * 1024,
                cached: true,
            },
        ];
        let policy = PrewarmPolicy {
            enabled: true,
            wifi_only: true,
            max_items: 3,
            max_total_bytes: 100 * 1024 * 1024,
            max_item_bytes: 90 * 1024 * 1024,
        };
        let wifi = PrewarmEnvironment {
            on_wifi: true,
            metered: false,
            low_power: false,
            app_foreground: true,
        };
        let plan = plan_1080p_prewarm(&candidates, wifi, policy)?;
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.reserved_bytes, 80 * 1024 * 1024);
        assert_eq!(plan.skipped_budget, 1);
        assert_eq!(plan.skipped_cached, 1);
        let cellular = PrewarmEnvironment {
            on_wifi: false,
            metered: true,
            low_power: false,
            app_foreground: true,
        };
        let skipped = plan_1080p_prewarm(&candidates, cellular, policy)?;
        assert!(skipped.items.is_empty());
        assert_eq!(skipped.skipped_environment, 3);
        Ok(())
    }

    #[test]
    fn danmaku_pool_merges_devices_deduplicates_and_drops_stale_rows() -> Result<(), Box<dyn Error>>
    {
        let local = vec![
            DanmakuEntry {
                id: "c1".to_owned(),
                series_id: "s1".to_owned(),
                episode_id: "e1".to_owned(),
                text: "Sweet".to_owned(),
                offset_ms: 100,
                created_at_ms: 90_000,
                likes: 1,
                device_id: "phone".to_owned(),
            },
            DanmakuEntry {
                id: "old".to_owned(),
                series_id: "s1".to_owned(),
                episode_id: "e1".to_owned(),
                text: "Expired".to_owned(),
                offset_ms: 200,
                created_at_ms: 1,
                likes: 0,
                device_id: "phone".to_owned(),
            },
        ];
        let remote = vec![
            DanmakuEntry {
                id: "c1".to_owned(),
                series_id: "s1".to_owned(),
                episode_id: "e1".to_owned(),
                text: "Sweet".to_owned(),
                offset_ms: 100,
                created_at_ms: 95_000,
                likes: 7,
                device_id: "tablet".to_owned(),
            },
            DanmakuEntry {
                id: "c2".to_owned(),
                series_id: "s1".to_owned(),
                episode_id: "e1".to_owned(),
                text: "High Alert".to_owned(),
                offset_ms: 250,
                created_at_ms: 99_000,
                likes: 0,
                device_id: "tablet".to_owned(),
            },
        ];
        let merged = merge_danmaku_pool(&local, &remote, "s1", "e1", 100_000, 10, 20_000)?;
        assert_eq!(merged.items.len(), 2);
        assert_eq!(merged.items[0].id, "c1");
        assert_eq!(merged.items[0].device_id, "tablet");
        assert_eq!(merged.dropped_duplicate_count, 1);
        assert_eq!(merged.dropped_stale_count, 1);
        let truncated = merge_danmaku_pool(&local, &remote, "s1", "e1", 100_000, 1, 20_000)?;
        assert_eq!(truncated.items.len(), 1);
        assert_eq!(truncated.dropped_limit_count, 1);
        Ok(())
    }

    #[test]
    fn rejects_localhost_single_label_and_alternative_ipv4_cdn_urls() {
        for invalid in [
            "https://localhost/v.mp4",
            "https://edge.localhost/v.mp4",
            "https://media.local/v.mp4",
            "https://intranet/v.mp4",
            "https://2130706433/v.mp4",
            "https://0x7f000001/v.mp4",
            "https://0177.0.0.1/v.mp4",
            "https://0x7f.0x0.0x0.0x1/v.mp4",
        ] {
            assert!(!is_valid_https_url(invalid), "accepted {invalid}");
        }
        assert!(is_valid_https_url("https://cdn.example.test/v.mp4"));
        assert!(is_valid_https_url("https://cdn.example.test:8443/v.mp4"));
    }

    #[test]
    fn danmaku_merge_preserves_remote_id_when_local_clock_is_ahead() -> Result<(), Box<dyn Error>> {
        let local = vec![DanmakuEntry {
            id: String::new(),
            series_id: "s1".to_owned(),
            episode_id: "ep1".to_owned(),
            text: "Hello world".to_owned(),
            offset_ms: 1_000,
            created_at_ms: 105_000,
            likes: 2,
            device_id: "phone".to_owned(),
        }];
        let remote = vec![DanmakuEntry {
            id: "server-id-1".to_owned(),
            series_id: "s1".to_owned(),
            episode_id: "ep1".to_owned(),
            text: "hello  world".to_owned(),
            offset_ms: 1_000,
            created_at_ms: 100_000,
            likes: 1,
            device_id: "tablet".to_owned(),
        }];
        let merged = merge_danmaku_pool(&local, &remote, "s1", "ep1", 110_000, 10, 60_000)?;
        assert_eq!(merged.items.len(), 1);
        assert_eq!(merged.dropped_duplicate_count, 1);
        assert_eq!(merged.items[0].id, "server-id-1");
        assert_eq!(merged.items[0].likes, 2);
        Ok(())
    }

    #[test]
    fn strict_url_ids_danmaku_and_half_open_probe_lease() -> Result<(), Box<dyn Error>> {
        assert!(!is_valid_https_url(
            "https://cdn.example.test/v.mp4\u{000b}x"
        ));
        assert!(!is_valid_https_url(
            "https://cdn.example.test/v.mp4\u{0001}"
        ));
        assert!(!is_valid_https_url(
            "https://cdn.example.test/v.mp4#fragment"
        ));

        let mut breaker = SourceCircuitBreaker::new(1, 1_000)?;
        breaker.record_failure(10);
        assert!(breaker.allow_request_with_probe_timeout(1_010, 100));
        assert!(!breaker.allow_request_with_probe_timeout(1_050, 100));
        assert!(breaker.allow_request_with_probe_timeout(1_110, 100));
        let mut terminal_time_breaker = SourceCircuitBreaker::new(1, 100)?;
        terminal_time_breaker.record_failure(u64::MAX - 1);
        assert!(terminal_time_breaker.allow_request_with_probe_timeout(u64::MAX, 100));
        assert!(!terminal_time_breaker.allow_request_with_probe_timeout(u64::MAX, 100));

        let filtered = filter_feed_ids(
            &["a".to_owned(), "b".to_owned(), "b".to_owned()],
            &[" a ".to_owned()],
            10,
            10,
        )?;
        assert_eq!(filtered.kept_ids, vec!["b".to_owned()]);
        assert_eq!(filtered.dropped_duplicate_count, 2);

        let row = DanmakuEntry {
            id: "   ".to_owned(),
            series_id: " s1 ".to_owned(),
            episode_id: " ep1 ".to_owned(),
            text: " Hello  world ".to_owned(),
            offset_ms: 9,
            created_at_ms: 100,
            likes: 1,
            device_id: " phone ".to_owned(),
        };
        let remote_duplicate = DanmakuEntry {
            id: "server-id".to_owned(),
            series_id: "s1".to_owned(),
            episode_id: "ep1".to_owned(),
            text: "hello world".to_owned(),
            offset_ms: 9,
            created_at_ms: 100,
            likes: 2,
            device_id: "tablet".to_owned(),
        };
        let merged = merge_danmaku_pool(&[row], &[remote_duplicate], "s1", "ep1", 100, 10, 1_000)?;
        assert_eq!(merged.items.len(), 1);
        assert_eq!(merged.dropped_duplicate_count, 1);
        assert_eq!(merged.items[0].id, "server-id");
        assert_eq!(merged.items[0].series_id, "s1");
        assert_eq!(merged.items[0].episode_id, "ep1");
        assert_eq!(merged.items[0].text, "hello world");
        assert_eq!(merged.items[0].device_id, "tablet");

        let too_many_addresses = CdnCandidate {
            url: "https://cdn.example.test/v.mp4".to_owned(),
            latency_ms: 1,
            failure_count: 0,
            circuit_open_until_ms: 0,
            expires_at_ms: 0,
            resolved_addresses: vec!["203.0.113.1".to_owned(); 33],
        };
        assert_eq!(
            rank_cdn_candidates(&[too_many_addresses], 0),
            Err(ServiceError::InvalidLimit)
        );
        Ok(())
    }

    #[test]
    fn malformed_and_unbounded_inputs_fail_closed() {
        assert_eq!(
            SourceCircuitBreaker::new(0, 100),
            Err(ServiceError::InvalidLimit)
        );
        assert_eq!(
            filter_feed_ids(&[], &[], 0, 10),
            Err(ServiceError::InvalidLimit)
        );
        assert_eq!(rank_cdn_candidates(&[], 0), Err(ServiceError::InvalidLimit));
    }
}
