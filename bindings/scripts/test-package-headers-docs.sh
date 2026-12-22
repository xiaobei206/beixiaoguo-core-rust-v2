#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
python3 "$ROOT/bindings/scripts/test-release-license-copy.py"
TEMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TEMP_DIR"' EXIT
OUT_DIR="$TEMP_DIR/release-output"
mkdir -p "$TEMP_DIR/docs" "$TEMP_DIR/licenses" "$TEMP_DIR/meta"
printf '%s\n' "keep-docs-sibling" > "$TEMP_DIR/docs/sentinel.txt"
printf '%s\n' "keep-licenses-sibling" > "$TEMP_DIR/licenses/sentinel.txt"
printf '%s\n' "keep-meta-sibling" > "$TEMP_DIR/meta/sentinel.txt"

BXG_PACKAGE_OUTPUT_ROOT="$TEMP_DIR" bash "$ROOT/bindings/scripts/package-headers-docs.sh" "candidate-test" "$OUT_DIR"
test "$(cat "$TEMP_DIR/docs/sentinel.txt")" = "keep-docs-sibling"
test "$(cat "$TEMP_DIR/licenses/sentinel.txt")" = "keep-licenses-sibling"
test "$(cat "$TEMP_DIR/meta/sentinel.txt")" = "keep-meta-sibling"

cmp "$ROOT/bindings/include/beixiaoguo_core.h" "$OUT_DIR/beixiaoguo_core.h"
test -s "$OUT_DIR/headers/module.modulemap"
test -s "$OUT_DIR/beixiaoguo-core-sdk-docs.zip"
test -s "$OUT_DIR/beixiaoguo-core-sbom.spdx.json"
test -s "$OUT_DIR/cargo-license-inventory.tsv"
test -s "$OUT_DIR/THIRD_PARTY_LICENSES_AND_NOTICES.md"
test -s "$OUT_DIR/THIRD_PARTY_LICENSES_AND_NOTICES.zip"
test -s "$OUT_DIR/release-package-metadata.json"

python3 - "$OUT_DIR" "$ROOT" <<'PY'
import csv
import json
import sys
from pathlib import Path
from zipfile import ZipFile

root = Path(sys.argv[1])
sbom = json.loads((root / "beixiaoguo-core-sbom.spdx.json").read_text(encoding="utf-8"))
assert sbom.get("spdxVersion") == "SPDX-2.3"
assert sbom.get("SPDXID") == "SPDXRef-DOCUMENT"
assert sbom.get("packages"), "SPDX SBOM has no packages"
ids = [package["SPDXID"] for package in sbom["packages"]]
assert len(ids) == len(set(ids)), "SPDX package IDs are not unique"
assert all(package.get("licenseDeclared") for package in sbom["packages"])
sys.path.insert(0, str(Path(sys.argv[2]) / "bindings" / "scripts"))
from spdx_sbom import validate_spdx_document
validate_spdx_document(sbom)
with (root / "cargo-license-inventory.tsv").open(newline="", encoding="utf-8") as handle:
    rows = list(csv.DictReader(handle, delimiter="\t"))
assert rows, "resolved Cargo license inventory is empty"
assert all({"name", "version", "license_declared", "source", "cargo_lock_sha256", "license_files"} <= set(row) for row in rows)
for filename, required in (
    ("beixiaoguo-core-sdk-docs.zip", ("docs/SDK.md", "headers/beixiaoguo_core.h", "docs/ios/README.md", "docs/android/README.md")),
    ("THIRD_PARTY_LICENSES_AND_NOTICES.zip", ("THIRD_PARTY_LICENSES_AND_NOTICES.md", "cargo-license-inventory.tsv", "licenses/PROJECT-LICENSE-MIT.txt")),
):
    with ZipFile(root / filename) as archive:
        names = set(archive.namelist())
        assert all(name in names for name in required), f"required contents missing from {filename}"
        assert all(info.date_time == (1980, 1, 1, 0, 0, 0) for info in archive.infolist()), "ZIP entry timestamps must be normalized"
metadata = json.loads((root / "release-package-metadata.json").read_text(encoding="utf-8"))
assert metadata["source_rights_status"] == "OPEN_NOT_APPROVED_FOR_PUBLIC_DISTRIBUTION"
assert metadata["spdx_sbom"] == "beixiaoguo-core-sbom.spdx.json"
PY

if BXG_PACKAGE_OUTPUT_ROOT="$TEMP_DIR" bash "$ROOT/bindings/scripts/package-headers-docs.sh" "../invalid" "$TEMP_DIR/invalid" >/dev/null 2>&1; then
  echo "Unsafe package version was accepted." >&2
  exit 1
fi

if BXG_PACKAGE_OUTPUT_ROOT="$TEMP_DIR" bash "$ROOT/bindings/scripts/package-headers-docs.sh" "candidate-test" "$TEMP_DIR" >/dev/null 2>&1; then
  echo "An unsafe parent output directory was accepted." >&2
  exit 1
fi

mkdir "$TEMP_DIR/unowned-output"
printf '%s\n' "keep-unowned" > "$TEMP_DIR/unowned-output/sentinel.txt"
if BXG_PACKAGE_OUTPUT_ROOT="$TEMP_DIR" bash "$ROOT/bindings/scripts/package-headers-docs.sh" "candidate-test" "$TEMP_DIR/unowned-output" >/dev/null 2>&1; then
  echo "An unowned pre-existing output directory was accepted." >&2
  exit 1
fi
test "$(cat "$TEMP_DIR/unowned-output/sentinel.txt")" = "keep-unowned"

# Exercise Cargo metadata's explicit license_file and nested license/NOTICE collection.
SYNTHETIC_PACKAGE_DIR="$TEMP_DIR/synthetic-package"
UNSAFE_PACKAGE_DIR="$TEMP_DIR/unsafe-synthetic-package"
SYMLINK_PACKAGE_DIR="$TEMP_DIR/symlink-directory-synthetic-package"
SYMLINK_TARGET_DIR="$TEMP_DIR/external-symlink-license-target"
DEEP_PACKAGE_DIR="$TEMP_DIR/deep-synthetic-package"
BACKSLASH_PACKAGE_DIR="$TEMP_DIR/backslash-synthetic-package"
BACKSLASH_NESTED_DIR="$BACKSLASH_PACKAGE_DIR/a\\..\\..\\..\\..\\..\\escape"
WIN32_ALIAS_PACKAGE_DIR="$TEMP_DIR/win32-alias-synthetic-package"
WIN32_ALIAS_NESTED_DIR="$WIN32_ALIAS_PACKAGE_DIR/.. /.. /.. /.. "
FINAL_JOIN_PACKAGE_DIR="$TEMP_DIR/final-join-synthetic-package"
LEGACY_LICENSE_PACKAGE_DIR="$TEMP_DIR/legacy-license-synthetic-package"
UNKNOWN_LICENSE_PACKAGE_DIR="$TEMP_DIR/unknown-license-synthetic-package"
WIDE_PACKAGE_DIR="$TEMP_DIR/wide-synthetic-package"
FAKE_BIN_DIR="$TEMP_DIR/fake-bin"
mkdir -p "$SYNTHETIC_PACKAGE_DIR/licenses" "$UNSAFE_PACKAGE_DIR/licenses" "$SYMLINK_PACKAGE_DIR" "$SYMLINK_TARGET_DIR" "$DEEP_PACKAGE_DIR/a/b/c/d/e" "$BACKSLASH_NESTED_DIR" "$WIN32_ALIAS_NESTED_DIR" "$FINAL_JOIN_PACKAGE_DIR" "$LEGACY_LICENSE_PACKAGE_DIR" "$UNKNOWN_LICENSE_PACKAGE_DIR" "$WIDE_PACKAGE_DIR/wide" "$FAKE_BIN_DIR"
printf '%s\n' '[package]' 'name = "synthetic-license-fixture"' 'version = "1.2.3"' 'license = "MIT"' 'license-file = "licenses/CUSTOM-LICENSE.txt"' > "$SYNTHETIC_PACKAGE_DIR/Cargo.toml"
printf '%s\n' "synthetic root LICENSE" > "$SYNTHETIC_PACKAGE_DIR/LICENSE"
printf '%s\n' "synthetic nested NOTICE" > "$SYNTHETIC_PACKAGE_DIR/licenses/NOTICE"
printf '%s\n' "synthetic custom license" > "$SYNTHETIC_PACKAGE_DIR/licenses/CUSTOM-LICENSE.txt"
printf '%s\n' "outside secret license text" > "$TEMP_DIR/outside-license.txt"
printf '%s\n' '[package]' 'name = "unsafe-synthetic-license-fixture"' 'version = "1.0.0"' 'license = "MIT"' 'license-file = "../outside-license.txt"' > "$UNSAFE_PACKAGE_DIR/Cargo.toml"
printf '%s\n' "untrusted package root license" > "$UNSAFE_PACKAGE_DIR/LICENSE"
printf '%s\n' '[package]' 'name = "synthetic-deep-license-fixture"' 'version = "1.0.0"' 'license = "MIT"' > "$DEEP_PACKAGE_DIR/Cargo.toml"
printf '%s\n' "synthetic deep fixture root LICENSE" > "$DEEP_PACKAGE_DIR/LICENSE"
printf '%s\n' "synthetic deep fixture NOTICE" > "$DEEP_PACKAGE_DIR/a/b/c/d/e/NOTICE"
printf '%s\n' "synthetic backslash ancestor NOTICE" > "$BACKSLASH_NESTED_DIR/NOTICE"
printf '%s\n' "Win32-trimmed parent alias license must never be copied" > "$WIN32_ALIAS_NESTED_DIR/LICENSE"
printf '%s\n' '[package]' 'name = "synthetic-win32-alias-license-fixture"' 'version = "1.0.0"' 'license = "MIT"' > "$WIN32_ALIAS_PACKAGE_DIR/Cargo.toml"
printf '%s\n' '[package]' 'name = "synthetic-final-join-license-fixture"' 'version = "1.0.0."' 'license = "MIT"' > "$FINAL_JOIN_PACKAGE_DIR/Cargo.toml"
printf '%s\n' "final joined path license must never be copied" > "$FINAL_JOIN_PACKAGE_DIR/LICENSE"
printf '%s\n' '[package]' 'name = "synthetic-symlink-directory-license-fixture"' 'version = "1.0.0"' 'license = "MIT"' > "$SYMLINK_PACKAGE_DIR/Cargo.toml"
printf '%s\n' "synthetic root license beside skipped symlink directory" > "$SYMLINK_PACKAGE_DIR/LICENSE"
printf '%s\n' "external symlink NOTICE text must never be copied" > "$SYMLINK_TARGET_DIR/NOTICE"
ln -s "$SYMLINK_TARGET_DIR" "$SYMLINK_PACKAGE_DIR/vendor-link"
printf '%s\n' '[package]' 'name = "synthetic-wide-directory-license-fixture"' 'version = "1.0.0"' 'license = "MIT"' > "$WIDE_PACKAGE_DIR/Cargo.toml"
printf '%s\n' "synthetic wide fixture root LICENSE" > "$WIDE_PACKAGE_DIR/LICENSE"
python3 - "$WIDE_PACKAGE_DIR/wide" <<'PY'
import sys
from pathlib import Path
wide = Path(sys.argv[1])
for index in range(5001):
    (wide / f"entry-{index:04d}.bin").touch()
PY
ln -s "$TEMP_DIR/outside-license.txt" "$UNSAFE_PACKAGE_DIR/licenses/SYMLINKED-NOTICE.txt"

REAL_CARGO_BIN="$(command -v cargo)"
export REAL_CARGO_BIN SYNTHETIC_PACKAGE_DIR UNSAFE_PACKAGE_DIR SYMLINK_PACKAGE_DIR DEEP_PACKAGE_DIR BACKSLASH_PACKAGE_DIR WIN32_ALIAS_PACKAGE_DIR FINAL_JOIN_PACKAGE_DIR LEGACY_LICENSE_PACKAGE_DIR UNKNOWN_LICENSE_PACKAGE_DIR WIDE_PACKAGE_DIR
cat > "$TEMP_DIR/augment-cargo-metadata.py" <<'PY'
import json
import os
import sys
from pathlib import Path

metadata = json.load(sys.stdin)

def package(name: str, version: str, manifest_dir: Path, license_file: str, license_expression: str = "MIT") -> dict:
    manifest = (manifest_dir / "Cargo.toml").resolve()
    return {
        "id": f"registry+https://example.invalid/index#{name}@{version}",
        "name": name,
        "version": version,
        "source": "registry+https://example.invalid/index",
        "license": license_expression,
        "license_file": license_file,
        "manifest_path": str(manifest),
    }

metadata["packages"].append(package(
    "synthetic-license-fixture", "1.2.3",
    Path(os.environ["SYNTHETIC_PACKAGE_DIR"]), "licenses/CUSTOM-LICENSE.txt",
))
metadata["packages"].append(package(
    "unsafe-synthetic-license-fixture", "1.0.0",
    Path(os.environ["UNSAFE_PACKAGE_DIR"]), "../outside-license.txt",
))
metadata["packages"].append(package(
    "synthetic-deep-license-fixture", "1.0.0",
    Path(os.environ["DEEP_PACKAGE_DIR"]), "",
))
metadata["packages"].append(package(
    "synthetic-backslash-license-fixture", "1.0.0",
    Path(os.environ["BACKSLASH_PACKAGE_DIR"]), "",
))
metadata["packages"].append(package(
    "synthetic-legacy-license-fixture", "1.0.0",
    Path(os.environ["LEGACY_LICENSE_PACKAGE_DIR"]), "", "MIT/Apache-2.0",
))
metadata["packages"].append(package(
    "synthetic-unknown-license-fixture", "1.0.0",
    Path(os.environ["UNKNOWN_LICENSE_PACKAGE_DIR"]), "", "MIT/Unknown-License",
))
metadata["packages"].append(package(
    "synthetic-symlink-directory-license-fixture", "1.0.0",
    Path(os.environ["SYMLINK_PACKAGE_DIR"]), "",
))
metadata["packages"].append(package(
    "synthetic-wide-directory-license-fixture", "1.0.0",
    Path(os.environ["WIDE_PACKAGE_DIR"]), "", "MIT",
))
metadata["packages"].append(package(
    "synthetic-win32-alias-license-fixture", "1.0.0",
    Path(os.environ["WIN32_ALIAS_PACKAGE_DIR"]), ".. /.. /.. /.. /LICENSE", "MIT",
))
metadata["packages"].append(package(
    "synthetic-final-join-license-fixture", "1.0.0.",
    Path(os.environ["FINAL_JOIN_PACKAGE_DIR"]), "", "MIT",
))
json.dump(metadata, sys.stdout)
PY
cat > "$FAKE_BIN_DIR/cargo" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
if [[ "${1:-}" == "metadata" ]]; then
  "$REAL_CARGO_BIN" "$@" | python3 "$TEMP_DIR/augment-cargo-metadata.py"
else
  exec "$REAL_CARGO_BIN" "$@"
fi
SH
chmod +x "$FAKE_BIN_DIR/cargo"
PATH="$FAKE_BIN_DIR:$PATH" BXG_PACKAGE_OUTPUT_ROOT="$TEMP_DIR" TEMP_DIR="$TEMP_DIR" \
  bash "$ROOT/bindings/scripts/package-headers-docs.sh" \
  "candidate-synthetic-license-test" "$TEMP_DIR/synthetic-package-output"

python3 - "$TEMP_DIR/synthetic-package-output" "$TEMP_DIR/outside-license.txt" "$SYMLINK_TARGET_DIR/NOTICE" "$WIN32_ALIAS_NESTED_DIR/LICENSE" "$FINAL_JOIN_PACKAGE_DIR/LICENSE" <<'PY'
import csv
import json
import sys
from pathlib import Path
from zipfile import ZipFile

output = Path(sys.argv[1])
outside_text = Path(sys.argv[2]).read_text(encoding="utf-8")
symlink_notice_text = Path(sys.argv[3]).read_text(encoding="utf-8")
win32_alias_text = Path(sys.argv[4]).read_text(encoding="utf-8")
final_join_text = Path(sys.argv[5]).read_text(encoding="utf-8")
with (output / "cargo-license-inventory.tsv").open(newline="", encoding="utf-8") as handle:
    rows = {row["name"]: row for row in csv.DictReader(handle, delimiter="\t")}
fixture = rows["synthetic-license-fixture"]
prefix = "licenses/cargo/synthetic-license-fixture-1.2.3/"
required = {
    prefix + "LICENSE",
    prefix + "licenses/NOTICE",
    prefix + "licenses/CUSTOM-LICENSE.txt",
}
assert required.issubset(set(fixture["license_files"].split(";"))), fixture["license_files"]
unsafe = rows["unsafe-synthetic-license-fixture"]
assert unsafe["license_files"] == "NOT_FOUND", unsafe["license_files"]
deep = rows["synthetic-deep-license-fixture"]
assert deep["license_files"] == "NOT_FOUND", deep["license_files"]
backslash = rows["synthetic-backslash-license-fixture"]
assert backslash["license_files"] == "NOT_FOUND", backslash["license_files"]
win32_alias = rows["synthetic-win32-alias-license-fixture"]
assert win32_alias["license_files"] == "NOT_FOUND", win32_alias["license_files"]
final_join = rows["synthetic-final-join-license-fixture"]
assert final_join["license_files"] == "NOT_FOUND", final_join["license_files"]
symlink_directory = rows["synthetic-symlink-directory-license-fixture"]
assert symlink_directory["license_files"] == "NOT_FOUND", symlink_directory["license_files"]
sbom = json.loads((output / "beixiaoguo-core-sbom.spdx.json").read_text(encoding="utf-8"))
sbom_by_name = {package["name"]: package for package in sbom["packages"]}
assert sbom_by_name["synthetic-legacy-license-fixture"]["licenseDeclared"] == "MIT OR Apache-2.0"
assert sbom_by_name["synthetic-unknown-license-fixture"]["licenseDeclared"] == "NOASSERTION"
assert all(
    package["downloadLocation"] == "NOASSERTION"
    for package in sbom["packages"]
), "Cargo source identifiers must not be emitted as SPDX download URLs"
assert rows["synthetic-legacy-license-fixture"]["license_declared"] == "MIT/Apache-2.0"
assert rows["synthetic-unknown-license-fixture"]["license_declared"] == "MIT/Unknown-License"
metadata = json.loads((output / "release-package-metadata.json").read_text(encoding="utf-8"))
assert any(
    "synthetic-unknown-license-fixture@1.0.0: raw Cargo license expression" in item
    for item in metadata["unresolved_cargo_items"]
)
wide = rows["synthetic-wide-directory-license-fixture"]
assert wide["license_files"] == "NOT_FOUND", wide["license_files"]
assert any(
    "synthetic-wide-directory-license-fixture@1.0.0: nested license/NOTICE scan reached the 5000-entry cap or could not enumerate wide" in item
    for item in metadata["unresolved_cargo_items"]
), metadata["unresolved_cargo_items"]
assert any(
    "synthetic-deep-license-fixture@1.0.0: nested license/NOTICE scan reached the depth-4 cap; skipped subtree a/b/c/d/e" in item
    for item in metadata["unresolved_cargo_items"]
), metadata["unresolved_cargo_items"]
assert any(
    "synthetic-symlink-directory-license-fixture@1.0.0: symlink path omitted from nested license/NOTICE scan: vendor-link" in item
    for item in metadata["unresolved_cargo_items"]
), metadata["unresolved_cargo_items"]
unsafe_ancestor = "a" + chr(92) + ".." + chr(92) + ".." + chr(92) + ".." + chr(92) + ".." + chr(92) + ".." + chr(92) + "escape"
assert any(
    "synthetic-backslash-license-fixture@1.0.0: unsafe non-portable directory path omitted: " + unsafe_ancestor in item
    for item in metadata["unresolved_cargo_items"]
), metadata["unresolved_cargo_items"]
assert any("manifest license_file is missing or unsafe" in item for item in metadata["unresolved_cargo_items"])
assert any("synthetic-win32-alias-license-fixture@1.0.0: manifest license_file is missing or unsafe" in item for item in metadata["unresolved_cargo_items"])
assert any("synthetic-final-join-license-fixture@1.0.0.: unsafe non-portable destination license/NOTICE path omitted" in item for item in metadata["unresolved_cargo_items"])
with ZipFile(output / "THIRD_PARTY_LICENSES_AND_NOTICES.zip") as archive:
    names = set(archive.namelist())
    assert required.issubset(names), sorted(required - names)
    assert not any("SYMLINKED-NOTICE" in name for name in names)
    assert not any("vendor-link" in name for name in names)
    assert not any("synthetic-backslash-license-fixture" in name for name in names)
    assert not any("synthetic-win32-alias-license-fixture" in name for name in names)
    assert not any("synthetic-final-join-license-fixture" in name for name in names)
    assert not any(chr(92) in name for name in names)
    packaged_text = chr(10).join(
        archive.read(name).decode("utf-8", errors="replace")
        for name in archive.namelist() if not name.endswith("/")
    )
    assert outside_text not in packaged_text
    assert symlink_notice_text not in packaged_text
    assert win32_alias_text not in packaged_text
    assert final_join_text not in packaged_text
PY
echo "Release package generator tests passed (including synthetic nested license/NOTICE fixture)."
