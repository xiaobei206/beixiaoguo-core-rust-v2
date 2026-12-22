#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios

IPHONEOS_DEPLOYMENT_TARGET=15.0 cargo build --locked --release -p core-ffi --target aarch64-apple-ios
IPHONEOS_DEPLOYMENT_TARGET=15.0 cargo build --locked --release -p core-ffi --target aarch64-apple-ios-sim
IPHONEOS_DEPLOYMENT_TARGET=15.0 cargo build --locked --release -p core-ffi --target x86_64-apple-ios

mkdir -p build/native/ios/device build/native/ios/simulator
cp target/aarch64-apple-ios/release/libcore_ffi.a build/native/ios/device/libcore_ffi.a
lipo -create \
    target/aarch64-apple-ios-sim/release/libcore_ffi.a \
    target/x86_64-apple-ios/release/libcore_ffi.a \
    -output build/native/ios/simulator/libcore_ffi.a

rm -rf build/native/BeixiaoguoCore.xcframework
xcodebuild -create-xcframework \
    -library build/native/ios/device/libcore_ffi.a -headers bindings/include \
    -library build/native/ios/simulator/libcore_ffi.a -headers bindings/include \
    -output build/native/BeixiaoguoCore.xcframework

test -s build/native/BeixiaoguoCore.xcframework/Info.plist
plutil -lint build/native/BeixiaoguoCore.xcframework/Info.plist
lipo -info build/native/ios/device/libcore_ffi.a
lipo -info build/native/ios/simulator/libcore_ffi.a
IPHONEOS_SDK="$(xcrun --sdk iphoneos --show-sdk-path)"
swiftc -typecheck -sdk "$IPHONEOS_SDK" -target arm64-apple-ios15.0 -I bindings/include bindings/ios/Sources/BeixiaoguoCore/Client.swift
echo "iOS 15 XCFramework verified at $ROOT/build/native/BeixiaoguoCore.xcframework"
