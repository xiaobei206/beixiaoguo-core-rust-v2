#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
XCFRAMEWORK="$ROOT/build/native/BeixiaoguoCore.xcframework"
BUNDLE_ID="com.beixiaoguo.core.m7smoke"
APP_NAME="BeixiaoguoM7Smoke"
APP_DIR="$ROOT/build/native/ios/m7-smoke/$APP_NAME.app"
MODULE_DIR="$ROOT/build/native/ios/m7-smoke/module"

test -s "$XCFRAMEWORK/Info.plist"
SLICE="$(find "$XCFRAMEWORK" -mindepth 1 -maxdepth 1 -type d -name '*simulator*' | sort | head -n 1)"
LIBRARY="$SLICE/libcore_ffi.a"
HEADER="$SLICE/Headers/beixiaoguo_core.h"
test -s "$LIBRARY"
test -s "$HEADER"

rm -rf "$ROOT/build/native/ios/m7-smoke"
mkdir -p "$APP_DIR" "$MODULE_DIR"
cp "$HEADER" "$MODULE_DIR/beixiaoguo_core.h"
cat > "$MODULE_DIR/module.modulemap" <<'EOF'
module BeixiaoguoCoreC {
    header "beixiaoguo_core.h"
    export *
}
EOF

SIMULATOR_SDK="$(xcrun --sdk iphonesimulator --show-sdk-path)"
HOST_ARCH="$(uname -m)"
case "$HOST_ARCH" in
    arm64) SIMULATOR_ARCH="arm64" ;;
    x86_64) SIMULATOR_ARCH="x86_64" ;;
    *)
        echo "Unsupported macOS host architecture: $HOST_ARCH" >&2
        exit 2
        ;;
esac
xcrun --sdk iphonesimulator swiftc \
    -sdk "$SIMULATOR_SDK" \
    -swift-version 5 \
    -target "$SIMULATOR_ARCH-apple-ios15.0-simulator" \
    -I "$MODULE_DIR" \
    -L "$SLICE" -lcore_ffi \
    -framework UIKit -framework Security \
    "$ROOT/bindings/ios/Sources/BeixiaoguoCore/Client.swift" \
    "$ROOT/bindings/ios/SimulatorSmokeApp.swift" \
    -o "$APP_DIR/$APP_NAME"

cat > "$APP_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>$APP_NAME</string>
    <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>$APP_NAME</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>LSRequiresIPhoneOS</key><true/>
    <key>MinimumOSVersion</key><string>15.0</string>
    <key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>
    <key>UIApplicationSupportsIndirectInputEvents</key><true/>
</dict>
</plist>
EOF

/usr/bin/codesign --force --sign - --timestamp=none "$APP_DIR"
DEVICE_UDID="$(xcrun simctl list devices available -j | /usr/bin/python3 -c '
import json, sys
payload = json.load(sys.stdin)
for devices in payload.get("devices", {}).values():
    for device in devices:
        if device.get("isAvailable") and device.get("name", "").startswith("iPhone"):
            print(device["udid"])
            raise SystemExit(0)
raise SystemExit("No available iPhone simulator device was found.")
')"
xcrun simctl boot "$DEVICE_UDID" 2>/dev/null || true
xcrun simctl bootstatus "$DEVICE_UDID" -b
xcrun simctl install "$DEVICE_UDID" "$APP_DIR"
xcrun simctl launch "$DEVICE_UDID" "$BUNDLE_ID"

DATA_CONTAINER="$(xcrun simctl get_app_container "$DEVICE_UDID" "$BUNDLE_ID" data)"
RESULT_FILE="$DATA_CONTAINER/Documents/m7-smoke-result.txt"
for attempt in $(seq 1 45); do
    if [[ -s "$RESULT_FILE" ]]; then break; fi
    sleep 1
done
if [[ ! -s "$RESULT_FILE" ]]; then
    echo "iOS simulator smoke app did not write its result file." >&2
    exit 1
fi
cat "$RESULT_FILE"
grep -qx "PASS" "$RESULT_FILE"
echo "iOS simulator executed the XCFramework ABI, ProfileJSON, Cancel, and close/drain smoke tests."
