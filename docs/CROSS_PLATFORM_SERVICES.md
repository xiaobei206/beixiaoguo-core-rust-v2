# Cross-platform service capabilities

This layer is MIT-licensed, provider-neutral Core policy. It does not import or link any GPL implementation, and it does not claim to be an official Red Fruit SDK.

## Input and resource bounds

- deviceJSON, profileJSON, and the operation name remain limited to 64 KiB at the C-ABI/JNI boundary.
- argumentsJSON for a client service operation is limited to 2 MiB in both Rust C-ABI and Android JNI, so documented batches do not fail at 64 KiB before reaching the service parser. Inputs above the operation hard limit are rejected.
- These are bounded policy operations, not permission to send network traffic: Core service functions remain local and provider-neutral.

## Dual-source search suggestions

1. Call `PlanDualSourceSearch` with a non-empty `prefix` and exactly two configured `sources` entries, each containing a stable `id` and a `timeout_ms` between 250 and 15000. The result contains eligible sources and any source currently blocked by the circuit breaker.
2. The Android/iOS host starts eligible requests concurrently using its configured source adapters. Each source must have its own timeout.
3. Call `RecordSearchSourceResult` for every completed/failed source request. Three consecutive failures open a source for 30 seconds; a successful result closes/resets the circuit. Always record completion, including timeouts/cancellation, to release a half-open probe.
4. Pass the result arrays to `MergeSearchSuggestions`. The Core merges case/whitespace-equivalent labels, keeps the best score, and identifies which source contributed each label.

The Core cannot select a real second endpoint without a configured adapter contract. No upstream endpoint or credential is invented here.

## ForYou/recommendation de-duplication

Call `FilterForYouFeed` with the feed `items`, persisted `seen_ids`, and a page `limit`. It returns the original items at kept indices and `next_seen_ids`, preserving arbitrary DTO fields. The 5,000-ID example fits the shared 2 MiB service-argument bound; the C-ABI regression test exercises that window with twenty feed items. Persist the rolling seen-ID window in the app's existing storage; the Core does not silently persist user history to an unspecified location.

## DNS/CDN selection

Call `SelectCdnEndpoint` with host-resolved candidates containing HTTPS `url`, latency/failure observations, circuit cooldown, record expiry, and optionally resolved IP addresses. The Core rejects literal-IP URL authorities, removes loopback/private/link-local/unspecified/multicast and other non-public resolved addresses, removes expired or open-circuit candidates, and ranks the rest. The host still owns DNS lookups, probes, redirects, HTTP, and socket creation. It must preserve the URL hostname for TLS certificate validation and SNI; never replace the URL host with a raw IP to force a route. The host must also validate redirect destinations and defend against DNS rebinding at connection time.

## 1080p prewarm planning

Call `Plan1080pPrewarm` with the already-resolved 1080p episode candidates, estimated byte sizes, cache state, environment state, and an explicit `enabled: true`. Defaults are disabled and Wi-Fi-only. If `max_item_bytes` is omitted or `null`, the service uses `min(32 MiB, max_total_bytes)`; an explicitly supplied per-item cap greater than the total cap is rejected. The planner caps item count and reserved bytes, skips cached/invalid items, and avoids prewarm in low-power/background conditions. It returns a plan only; the host performs downloads, cache writes, cancellation, and cache eviction using its platform storage adapter.

## Multi-device danmaku pool

Call `MergeDanmakuPool` with local and remotely obtained batches scoped to one series and episode. It validates bounds, drops stale/future-invalid entries, deduplicates both matching IDs and matching normalized text/episode/offset records across sources, and returns playback-time order. The result includes `dropped_limit_count` when the result is truncated to `max_items`. A 2,000-entry combined local/remote batch is covered by the C-ABI regression test. Cross-device sharing requires a configured sync service (self-hosted or otherwise); this module intentionally does not invent an endpoint or transmit user data on its own.

## Integration boundary

These operations are exported through the existing JSON/C-ABI client, so both Android and iOS can use the same Rust policy. Source HTTP requests, DNS resolution/probes, actual prewarm downloads, cache persistence, and cross-device synchronization still run through platform/host adapters. Those I/O integrations must be configured and tested before a consumer app can claim the complete end-to-end feature. The existing single-source `SearchSuggestions` and media playback paths remain available.

## Suggested inputs

- `PlanDualSourceSearch`: `{"prefix":"spring","sources":[{"id":"catalog-a","timeout_ms":1400},{"id":"catalog-b","timeout_ms":2200}]}`
- `MergeSearchSuggestions`: `{"primary":[{"text":"Spring Letter","score":5}],"secondary":[{"text":"spring letter","score":8}],"limit":20}`
- `FilterForYouFeed`: `{"items":[{"id":"a"},{"id":"b"},{"id":"b"}],"seen_ids":["a"],"limit":20,"max_seen_ids":5000}`
- `SelectCdnEndpoint`: `{"candidates":[{"url":"https://cdn.example.test/video.mp4","latency_ms":80,"failure_count":0,"expires_at_ms":0}]}`
- `Plan1080pPrewarm`: `{"enabled":true,"wifi_only":true,"on_wifi":true,"metered":false,"app_foreground":true,"candidates":[{"episode_id":"e2","url_1080p":"https://cdn.example.test/e2.mp4","estimated_bytes":12000000,"cached":false}]}`
- `MergeDanmakuPool`: `{"series_id":"s1","episode_id":"e2","local":[],"remote":[]}`

## Audit remediation recorded 2026-12-12

The current implementation rejects control characters in search prefixes/suggestion text, reports danmaku truncation counts, and permits bounded 2 MiB service arguments consistently across the Rust C-ABI and Android JNI layers. The clear-media MP4 path refuses every protected track even when the parsed encrypted-sample list is empty. See the PR #15 exact-SHA acceptance addendum in PARITY_ACCEPTANCE.md for code and CI evidence.
