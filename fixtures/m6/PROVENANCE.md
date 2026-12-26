# M6 fixture provenance

Both files are hand-authored synthetic contract fixtures. They contain no live service
responses, account identifiers, cookies, tokens, device credentials, private signing
material, media payloads, or DRM KeyMaterial. Values are deliberately bounded and
non-routable; the files are versioned as test inputs, not as copied upstream samples.

| File | SHA-256 (exact UTF-8 bytes) | Origin and contract represented |
|---|---|---|
| `runtime_limits.json` | `a8e1a5054797f176b7c816e416093238e15110c3b4056d6561982f13fc79ccd5` | Synthetic finite operation, cache, TTL and prefetch limits; validates default/bound rejection and inert construction. |
| `range_cases.json` | `958cdd12e97def454ccf6e31c7153b776d26e09fd7b51bb5f6621e8eeb579af6` | Synthetic satisfiable, open-ended, suffix, clamped, malformed, multi-range and unsatisfiable HTTP Range cases; no media bytes are embedded. |

Regenerate neither fixture from live service traffic. Any intentional edit must update
the corresponding hash in this file in the same candidate commit.

Verification from the workspace root:

```sh
cargo run --locked -p parity-cli -- verify-m6 fixtures/m6
sha256sum -c <<'SHA256'
a8e1a5054797f176b7c816e416093238e15110c3b4056d6561982f13fc79ccd5  fixtures/m6/runtime_limits.json
958cdd12e97def454ccf6e31c7153b776d26e09fd7b51bb5f6621e8eeb579af6  fixtures/m6/range_cases.json
SHA256
```

The CLI verifies runtime-limit and range-case semantics; the SHA-256 check verifies
the exact checked-in fixture bytes. This is synthetic/offline evidence only and does
not establish live-upstream behavior or physical-device playback.
