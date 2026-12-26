# Mobile bindings (ABI v2)

The Android AAR and iOS 15 XCFramework wrap the same versioned C ABI. ABI v2 owns
ordinary HTTP networking in Rust through Tokio/Reqwest; applications no longer
need to provide an HTTP exchange callback. Signing and registration/heartbeat
encoding use the built-in Rust V103 implementations. The optional `configJSON`
constructor argument controls bounded networking and runtime settings.

Supported `configJSON` fields are `max_concurrent_operations`,
`max_concurrent_requests`, `connect_timeout_ms`, `request_timeout_ms`, and
`proxy_url`. Omitted fields use defaults. A supplied proxy URL configures the
native Reqwest clients; without one, the clients do not inherit desktop
`HTTP_PROXY` environment variables. `SetOperationTimeoutMillis` updates the
live Core HTTP timeout, while `ResetNetworkPool` rebuilds both API and media
connection pools after a network-interface change.

The loopback-only Hyper media proxy keeps HTTP/1.1 connections alive and streams
native Reqwest response chunks directly to the player. Its media client disables
transparent decompression so upstream Range offsets remain byte-exact. When a
response body is dropped (for example, a player seek or connection close), the
request operation is cancelled and its runtime lease is released. Callback
transport code remains compatibility/test scaffolding, not the normal ABI v2
network path.

Both bindings expose `cancelPlayback()` and `resetNetworkPool()`. The former
cancels active playback resolution without aborting unrelated catalog requests;
the latter rebuilds native HTTP pools. Core reports explicit errors rather than
fabricating catalog or playback success.

## Protected MP4 playback proxy (PR #13 integration)

When the native host opts into the media proxy, Core returns a loopback-only URL and capability to its native caller. The proxy uses a single native asynchronous upstream body stream per playback Range (apart from bounded metadata/index probes), applies the length-preserving CENC transform as chunks arrive, and does not persist media bytes to disk. The per-URL AES-128 key cache is bounded to 128 entries, uses zeroizing key storage and is cleared on client shutdown. Key material is not returned through ordinary JSON/FFI data.

The supported decryption scope is ISO CENC AES-CTR `cenc` for implemented classic MP4 and fragmented MP4 layouts, including supported `senc` or paired CENC `saiz/saio` auxiliary metadata. `cbcs/cens`, `seig` overrides, constant-IV and unsupported layouts are not claimed; they fail closed. CI uses synthetic samples and emulator/simulator smoke tests. It does not establish playback of a real protected service sample or audiovisual/performance acceptance on a physical phone.

## Update asset verification

`ValidateUpdateManifest` validates the schema, current ABI compatibility, HTTPS
asset locator, digest syntax, size bound and the exact supported target set:
Android `arm64-v8a` / `x86_64`, and the iOS `arm64-device` XCFramework package.
It does not claim that a syntactically valid digest matches a downloaded file.

After downloading an asset, the host must compute SHA-256 over the exact bytes
and count the exact byte length (streaming is permitted, up to the 2 GiB Core
asset bound). It must also inspect the package's Core version and ABI metadata.
Call `verifyUpdateAsset` on Android or iOS with those observed values. Core
compares the observed digest, byte length, platform/architecture, Core version
and ABI against the selected manifest entry and the current ABI; a mismatch
returns `invalid_update_asset`. The SDK does not download, extract, replace
executables, or implement crash rollback. SHA-256 comparison is an integrity
check against the supplied manifest, not publisher authentication; the host
must obtain the manifest through its trusted update channel.

## Verification and release limits

bindings/scripts/verify-headers.sh, cargo test --locked -p core-ffi, and
cargo run --locked -p parity-cli -- verify-m7 are part of mobile CI. Pushing a
`v*` tag runs the configured Release workflow, which verifies the workspace,
builds the Android AAR and iOS XCFramework, and attaches the generated packages,
C header, GPL-3.0-only license text, and SHA-256 checksum manifest. Synthetic
fixtures use .invalid URLs and placeholder digests; they are verifier inputs only
and must never be used as release assets.
