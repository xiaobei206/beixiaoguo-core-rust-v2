#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SDK_ROOT="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$SDK_ROOT" ]]; then
    echo "ANDROID_SDK_ROOT is required." >&2
    exit 2
fi
NDK_VERSION="${ANDROID_NDK_VERSION:-27.2.12479018}"
NDK_DIR="$SDK_ROOT/ndk/$NDK_VERSION"
case "$(uname -s)" in
    Darwin) HOST_TAG="darwin-x86_64" ;;
    Linux) HOST_TAG="linux-x86_64" ;;
    *)
        echo "Unsupported host OS for Android NDK: $(uname -s)" >&2
        exit 2
        ;;
esac
TOOLCHAIN="$NDK_DIR/toolchains/llvm/prebuilt/$HOST_TAG/bin"
if [[ ! -x "$TOOLCHAIN/aarch64-linux-android24-clang" || ! -x "$TOOLCHAIN/x86_64-linux-android24-clang" ]]; then
    echo "Required Android NDK toolchain was not found at $NDK_DIR." >&2
    exit 2
fi

export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$TOOLCHAIN/aarch64-linux-android24-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$TOOLCHAIN/x86_64-linux-android24-clang"

# Native build scripts such as ring use cc-rs rather than Cargo's Rust linker.
# Point each Android target explicitly at the NDK API-24 clang wrapper; the
# generic <target>-clang alias is not shipped by the pinned NDK toolchain.
export CC_aarch64_linux_android="$TOOLCHAIN/aarch64-linux-android24-clang"
export CC_x86_64_linux_android="$TOOLCHAIN/x86_64-linux-android24-clang"
export AR_aarch64_linux_android="$TOOLCHAIN/llvm-ar"
export AR_x86_64_linux_android="$TOOLCHAIN/llvm-ar"

cd "$ROOT"
rustup target add aarch64-linux-android x86_64-linux-android
cargo build --locked --release -p core-ffi --target aarch64-linux-android
cargo build --locked --release -p core-ffi --target x86_64-linux-android
mkdir -p build/native/android/arm64-v8a build/native/android/x86_64
cp target/aarch64-linux-android/release/libcore_ffi.so build/native/android/arm64-v8a/libcore_ffi.so
cp target/x86_64-linux-android/release/libcore_ffi.so build/native/android/x86_64/libcore_ffi.so

cd bindings/android
gradle --no-daemon --stacktrace :beixiaoguo-core:assembleRelease
AAR="beixiaoguo-core/build/outputs/aar/beixiaoguo-core-release.aar"
test -s "$AAR"
jar tf "$AAR" | grep -q '^classes.jar$'
jar tf "$AAR" | grep -q '^jni/arm64-v8a/libcore_ffi.so$'
jar tf "$AAR" | grep -q '^jni/x86_64/libcore_ffi.so$'
jar tf "$AAR" | grep -q '^jni/arm64-v8a/libbxg_jni.so$'
jar tf "$AAR" | grep -q '^jni/x86_64/libbxg_jni.so$'

# Check ELF dynamic dependencies after extracting the exact packaged JNI objects.
# AAR entry presence alone cannot detect a DT_NEEDED entry tied to the CI build path.
READELF="$TOOLCHAIN/llvm-readelf"
if [[ ! -x "$READELF" ]]; then
    echo "NDK llvm-readelf was not found at $READELF." >&2
    exit 2
fi
VERIFY_DIR="$(mktemp -d)"
trap 'rm -rf "$VERIFY_DIR"' EXIT
for ABI in arm64-v8a x86_64; do
    JNI_SO="$VERIFY_DIR/libbxg_jni-$ABI.so"
    unzip -p "$AAR" "jni/$ABI/libbxg_jni.so" > "$JNI_SO"
    DYNAMIC_TABLE="$("$READELF" -d "$JNI_SO")"

    if ! grep -Fq 'Shared library: [libcore_ffi.so]' <<< "$DYNAMIC_TABLE"; then
        echo "Android $ABI JNI library does not depend on the packaged libcore_ffi.so name." >&2
        printf '%s\n' "$DYNAMIC_TABLE" >&2
        exit 1
    fi
    if grep -Fq 'Shared library: [/' <<< "$DYNAMIC_TABLE"; then
        echo "Android $ABI JNI library contains an absolute DT_NEEDED path." >&2
        printf '%s\n' "$DYNAMIC_TABLE" >&2
        exit 1
    fi
    echo "Android $ABI JNI dynamic dependencies verified."
done

echo "Android AAR verified: $ROOT/bindings/android/$AAR"
