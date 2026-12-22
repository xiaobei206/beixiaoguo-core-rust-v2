# M4 Fixture Provenance

Scope: `M4-PLAYBACK-DRM-001`, Go compatibility checkpoint `b4e4685d1f41246b2d418c68322853c4b88a3541`. All fixtures below are independently authored synthetic JSON, not copied or transformed from Go test fixtures, captured service responses, credentials, real device identifiers, or real DRM key material. Media URLs use the reserved `.invalid` domain. Values containing `SYNTHETIC` are deliberate test sentinels, not secrets. These examples prove offline parser and serialization behavior only.

## Per-file provenance

| File | SHA-256 of exact UTF-8 content | Origin / generation notes | Compatibility reference only (no source reuse) | Verification |
|---|---|---|---|---|
| `dynamic_dash_response.json` | `abee95f8a0330c7ff74d1b25fdbbf7214adf90e39d9c7caf87ce1444524ea17a` | Independently authored envelope with synthetic `dynamic_video_list`, one representation, audio URL and Spade field. IDs, media locations and payload values are artificial. | Go Core `playback_v103.go` at `b4e4685d1f41246b2d418c68322853c4b88a3541`, lines 652–680, 730–760, 890–910 and 940–975. | `cargo run -p parity-cli -- verify-m4 fixtures/m4`; Core playback fixture/E2E tests. |
| `dynamic_dash_expected.json` | `ccb6ade7bbb54564dfb942cf5e2a9a9216c7c7739b44a93e44497bb6763799f3` | Independently written expected DTO for that synthetic response; generated IDs and `.invalid` URLs are placeholders. | Go Core `playback_v103.go` at `b4e4685d1f41246b2d418c68322853c4b88a3541`, lines 398–450 and 652–680. | Same `verify-m4` command; fixture-backed verifier. |
| `playback_json_nulls.json` | `6e33c288b57349cf0c33de2e59fcab25ffaf54cb77e82814b9dacded00a95496` | Synthetic nullable-field matrix with nulls and non-secret sentinels to test JSON semantics and secret omission. | Go Core `playback.go` at `b4e4685d1f41246b2d418c68322853c4b88a3541`, lines 142–166 and 167–205. | `cargo run -p parity-cli -- verify-m4 fixtures/m4`; null/omitempty tests. |
| `playback_json_nulls_expected.json` | `9e11f73d29b0cdbc08fd54f4e825bc83766dda6402aa90dfda0db860b29a9508` | Independently authored expected JSON containing only the synthetic non-omitted `protected` field. | Go Core `playback.go` at `b4e4685d1f41246b2d418c68322853c4b88a3541`, lines 142–166 and 167–205, behavior reference only. | Same `verify-m4` command and null/omitempty tests. |
| `playback_stream_json_nulls.json` | `b0394630d6aabdb7cfbe9e0552ca67786e5cd7e749567e0741f6082879f9d02f` | Synthetic stream DTO with optional fields explicitly null; no source payload imported. | Go Core `playback.go` at `b4e4685d1f41246b2d418c68322853c4b88a3541`, lines 142–166 (`PlaybackStreamCandidate`). | Same `verify-m4` command and stream DTO test. |
| `playback_stream_json_nulls_expected.json` | `beaea1446e30b4ab92f19b76ae5d71709c91f3004c8514a8641a2c106a824060` | Independently authored expected serialization with only synthetic default `protected=false`. | Go Core `playback.go` at `b4e4685d1f41246b2d418c68322853c4b88a3541`, lines 142–166, behavior reference only. | Same `verify-m4` command and stream DTO test. |
| `spade_expected.json` | `4a7a1145c0f0f14aba2a4c3fa5c34056a40aa399307069f6cd33565a9cec36af` | Synthetic derived-key expectation and version marker; patterned key is a test constant, not production key material. | Go Core `playback.go` at `b4e4685d1f41246b2d418c68322853c4b88a3541`, lines 295–330; `playback_v103.go` lines 896–915 and 940–975. | Same `verify-m4` command; protected-stream selection / key-isolation tests. |

## Caveats

- SHA-256 values describe each checked-in fixture's UTF-8 content, not Git's SHA-1 blob identifier.
- This only fills the M4 fixture-provenance gap. Global `PM-FIXTURE-029` remains pending; no source reuse, legal rights finding or release authorization is implied.
- Verification is synthetic/offline. No upstream service, real Passport account, physical device, real DRM key or production credential was used. `AUD-M0-002` remains a mandatory pre-public-release rights gate.
