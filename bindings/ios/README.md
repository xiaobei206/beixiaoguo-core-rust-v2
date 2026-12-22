# iOS 15 Core binding

The Rust ABI is shipped in BeixiaoguoCore.xcframework; the Swift façade source is
in Sources/BeixiaoguoCore/Client.swift and is packaged by bindings/Package.swift.
Build from the repository root with:

    bindings/ios/build-xcframework.sh --ci

The generated XCFramework contains device arm64 and simulator arm64/x86_64
static libraries. The Swift target imports the shared ABI header through
BeixiaoguoCoreC. Link the generated XCFramework in the app target. Persist
ProfileJSON only in the app's encrypted/private storage, never in logs or
analytics.

## ABI v2 networking and lifecycle

Ordinary HTTP networking is owned by Rust through Tokio/Reqwest; the host
application does not need to provide an HTTP exchange callback. The optional
`configJSON` initializer argument supports `max_concurrent_operations`,
`max_concurrent_requests`, `connect_timeout_ms`, `request_timeout_ms`, and
`proxy_url`; omitted values use defaults.

The loopback-only Hyper media proxy uses an independent Reqwest media client with
transparent decompression disabled, streams the response body chunk-by-chunk, and
applies supported CENC transformations incrementally. It cancels in-flight work
when the HTTP response body is dropped, a media stream is unregistered, or the
client is closed. Use `cancelPlayback()` to cancel active playback resolution
without cancelling independent catalog requests, `resetNetworkPool()` to rebuild
the API and media connection pools after a network change, and
`setOperationTimeoutMillis()` to update the live HTTP timeout. The URL-bound
AES-128 CENC key cache is bounded to 128 zeroizing entries and is cleared on close.

## Protected MP4 playback proxy

The native host may explicitly opt into the loopback-only media proxy. It performs
bounded upstream Range reads and streams supported protected media through the
Rust CENC reader; media is not written to disk. URL-bound AES-128 keys are kept
in a cache bounded to 128 entries, stored in zeroizing buffers, and cleared on
client shutdown. Supported scope is ISO CENC AES-CTR `cenc` for implemented
classic MP4 and fragmented MP4 layouts. `cbcs/cens`, `seig` sample-group
overrides, constant-IV and other unsupported layouts are not claimed and fail
closed.

This binding does not claim playback verification with a real service-provided
protected sample, physical iPhone audiovisual synchronization, universal decoder
compatibility, or production performance/RSS. CI iOS simulator lifecycle smoke is
not a substitute for a physical-device playback session.
