# Android AAR package contract

## Supported Android package

- Minimum Android API: **24** (`minSdk = 24`).
- Supported native ABIs: `arm64-v8a` and `x86_64`.
- Native Rust libraries are linked with the Android NDK API-24 toolchain drivers:
  `aarch64-linux-android24-clang` and `x86_64-linux-android24-clang`.
- The AAR packages `libcore_ffi.so` and the JNI bridge library for each listed ABI.
  The consumer rules preserve JNI entry points.
- ABI v2 uses Rust-owned Tokio/Reqwest networking by default; an application HTTP
  exchange callback is not required.

API 23 is not a supported minimum for this package. A package rebuild and
independent review are required for any future minimum-SDK or ABI changes.
CI/emulator smoke is not proof of operation on every physical device or Android
vendor build.

## ABI v2 networking and lifecycle

`BeixiaoguoClient.newClient(deviceJSON, profileJSON, configJSON)` accepts an optional
JSON object with `max_concurrent_operations`, `max_concurrent_requests`,
`connect_timeout_ms`, `request_timeout_ms`, and `proxy_url`. Unspecified fields
use defaults. A configured proxy applies to native Reqwest requests; without it,
the client does not inherit desktop proxy environment variables.

The loopback-only Hyper media proxy uses a separate native media client with
automatic decompression disabled, preserving byte-range offsets. It forwards
Reqwest body chunks as a streaming HTTP response and applies supported CENC
transformations incrementally. Player disconnect/seek, `unregisterMediaProxyStream`,
and client shutdown cancel active upstream work. Use `cancelPlayback()` to cancel
playback resolution without cancelling independent catalog requests, and
`resetNetworkPool()` after a network-interface change to rebuild both API and
media pools. `setOperationTimeoutMillis()` updates the live request timeout.

## Built-in V103 and protected-media proxy

Rust supplies the built-in V103 signing and registration/heartbeat envelope
encoding. There is no required application HTTP exchange adapter in ABI v2.
The native host may explicitly opt into the loopback-only media proxy for
supported protected MP4 playback. It uses bounded metadata/index Range reads and
a native asynchronous body stream; media is not persisted to disk. The per-URL
AES-128 key cache is limited to 128 entries, held in zeroizing buffers, and
cleared on client shutdown. The supported scope is ISO CENC AES-CTR `cenc` on
implemented classic/fragmented MP4 layouts; `cbcs/cens`, `seig` overrides,
constant-IV and unsupported layouts are not claimed and fail closed.

Android emulator/CI tests use synthetic cases. They do not prove playback of
real service-provided protected media, behavior on every vendor decoder, or
physical-device audiovisual synchronization/performance.

## Release

A `v*` tag runs `.github/workflows/release.yml`. The workflow verifies the
workspace, builds and packages the Android AAR and iOS 15 XCFramework, and publishes
the C ABI header, GPL-3.0-only license text, and SHA-256 checksums with the GitHub
Release. The AAR is licensed under the repository's GPL-3.0-only terms; consumers
must preserve the license and comply with applicable dependency-license notices.
CI/emulator evidence remains limited to the synthetic scenarios described above
and does not claim real protected-media playback or universal physical-device
compatibility.
