#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TEMP_HEADER="$(mktemp)"
GENERATED_NORMALIZED="$(mktemp)"
CHECKED_NORMALIZED="$(mktemp)"
MUTATED_NORMALIZED="$(mktemp)"
LAYOUT_CHECK="$(mktemp).c"
trap 'rm -f "$TEMP_HEADER" "$GENERATED_NORMALIZED" "$CHECKED_NORMALIZED" "$MUTATED_NORMALIZED" "$LAYOUT_CHECK"' EXIT
cd "$ROOT"

cbindgen --config bindings/cbindgen.toml --crate core-ffi --output "$TEMP_HEADER"

normalize_header() {
    perl -0777 -pe 's{/\*.*?\*/}{}gs; s{//[^\n]*}{}g; s/\s+//g' "$1" > "$2"
}
normalize_header "$TEMP_HEADER" "$GENERATED_NORMALIZED"
normalize_header bindings/include/beixiaoguo_core.h "$CHECKED_NORMALIZED"
if ! cmp -s "$GENERATED_NORMALIZED" "$CHECKED_NORMALIZED"; then
    echo "Generated C header differs from the checked-in ABI v2 header." >&2
    diff -u "$CHECKED_NORMALIZED" "$GENERATED_NORMALIZED" || true
    exit 1
fi

sed 's/bxg_client_call_json/bxg_client_call_json__drift_probe/' \
    "$GENERATED_NORMALIZED" > "$MUTATED_NORMALIZED"
if cmp -s "$CHECKED_NORMALIZED" "$MUTATED_NORMALIZED"; then
    echo "Header drift comparator self-test failed." >&2
    exit 1
fi

cat > "$LAYOUT_CHECK" <<'EOF'
#include <stddef.h>
#include <stdint.h>
#include "beixiaoguo_core.h"

static void bxg_abi_v2_compile_check(void) {
    (void)bxg_abi_version;
    (void)bxg_client_create_json;
    (void)bxg_client_call_json;
    (void)bxg_client_close;
    (void)bxg_free_string;
}
EOF

cc -std=c11 -Werror -fsyntax-only -I bindings/include "$LAYOUT_CHECK"
echo "Generated header and ABI v2 declarations verified."
