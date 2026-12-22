#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GO_CORE_SHA="b4e4685d1f41246b2d418c68322853c4b88a3541"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

git clone --quiet --filter=blob:none --no-checkout https://github.com/xiaobei206/beixiaoguo-core.git "$TMP_DIR/go-core"
git -C "$TMP_DIR/go-core" checkout --quiet --detach "$GO_CORE_SHA"
ACTUAL_GO_SHA="$(git -C "$TMP_DIR/go-core" rev-parse HEAD)"
test "$ACTUAL_GO_SHA" = "$GO_CORE_SHA"

ORACLE_DIR="$TMP_DIR/go-core/rotator-parity-oracle"
mkdir -p "$ORACLE_DIR"
cp "$ROOT/tools/v103-registration-parity/oracle.go" "$ORACLE_DIR/main.go"

ORACLE_JSON="$TMP_DIR/go-v103-registration-oracle.json"
(
  cd "$TMP_DIR/go-core"
  BXG_GO_CORE_SHA="$GO_CORE_SHA" GOTOOLCHAIN=auto go run ./rotator-parity-oracle/main.go "$ROOT/tools/v103-registration-parity/synthetic-profile.json"
) > "$ORACLE_JSON"
test -s "$ORACLE_JSON"

BXG_GO_V103_ORACLE_JSON="$ORACLE_JSON" cargo test --locked -p core-protocol --test v103_go_wire_parity -- --ignored --exact pinned_go_reference_matches_registration_and_heartbeat_envelopes --nocapture
BXG_GO_V103_ORACLE_JSON="$ORACLE_JSON" cargo test --locked -p core-protocol --lib -- --ignored --exact v103_sign::tests::pinned_go_playback_v5_reference_matches_fixed_entropy_vectors --nocapture
