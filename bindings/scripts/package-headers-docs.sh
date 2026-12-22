#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${1:-candidate}"
OUT_DIR="${2:-$ROOT/dist/release-output}"

if [[ ! "$VERSION" =~ ^[A-Za-z0-9][A-Za-z0-9._+-]*$ || "$VERSION" == *".."* ]]; then
  echo "Invalid package version. Use a version/tag label without slashes or path traversal." >&2
  exit 2
fi

for required in \
  Cargo.toml Cargo.lock LICENSE README.md \
  bindings/include/beixiaoguo_core.h \
  bindings/include/module.modulemap \
  bindings/README.md \
  bindings/android/README.md \
  bindings/ios/README.md \
  bindings/ios/Sources/BeixiaoguoCore/Client.swift \
  docs/PROJECT_CHARTER.md \
  docs/RELEASE_RIGHTS_INVENTORY.md; do
  if [[ ! -f "$ROOT/$required" ]]; then
    echo "Required SDK packaging input is missing: $required" >&2
    exit 1
  fi
done

ROOT_REAL="$(cd "$ROOT" && pwd -P)"
SAFE_OUTPUT_ROOT="${BXG_PACKAGE_OUTPUT_ROOT:-$ROOT/dist}"
if [[ "$SAFE_OUTPUT_ROOT" != /* ]]; then
  SAFE_OUTPUT_ROOT="$ROOT/$SAFE_OUTPUT_ROOT"
fi
mkdir -p "$SAFE_OUTPUT_ROOT"
SAFE_OUTPUT_ROOT="$(cd "$SAFE_OUTPUT_ROOT" && pwd -P)"
if [[ "$SAFE_OUTPUT_ROOT" == "/" || "$SAFE_OUTPUT_ROOT" == "$ROOT_REAL" ]]; then
  echo "Refusing an unsafe package output root." >&2
  exit 2
fi

if [[ "$OUT_DIR" != /* ]]; then
  OUT_DIR="$ROOT/$OUT_DIR"
fi
OUT_PARENT="$(dirname -- "$OUT_DIR")"
OUT_NAME="$(basename -- "$OUT_DIR")"
if [[ ! -d "$OUT_PARENT" ]]; then
  echo "Package output parent must already exist beneath the configured safe root." >&2
  exit 2
fi
OUT_PARENT_REAL="$(cd "$OUT_PARENT" && pwd -P)"
if [[ "$OUT_PARENT_REAL" != "$SAFE_OUTPUT_ROOT" || "$OUT_NAME" == "." || "$OUT_NAME" == ".." ]]; then
  echo "Package output must be a dedicated direct child of BXG_PACKAGE_OUTPUT_ROOT." >&2
  exit 2
fi
OUT_DIR="$SAFE_OUTPUT_ROOT/$OUT_NAME"
if [[ -L "$OUT_DIR" ]]; then
  echo "Refusing a symlink package output directory." >&2
  exit 2
fi
OWNERSHIP_MARKER="$OUT_DIR/.bxg-sdk-package-output"
if [[ -e "$OUT_DIR" ]]; then
  if [[ ! -d "$OUT_DIR" || ! -f "$OWNERSHIP_MARKER" || "$(cat "$OWNERSHIP_MARKER")" != "bxg-sdk-package-output-v1" ]]; then
    echo "Refusing to reuse an existing package output directory not created by this packager." >&2
    exit 2
  fi
else
  mkdir "$OUT_DIR"
  printf '%s\n' "bxg-sdk-package-output-v1" > "$OWNERSHIP_MARKER"
fi

rm -rf \
  "$OUT_DIR/headers" "$OUT_DIR/docs" "$OUT_DIR/licenses" "$OUT_DIR/meta" \
  "$OUT_DIR/beixiaoguo_core.h" "$OUT_DIR/beixiaoguo-core-sdk-docs.zip" \
  "$OUT_DIR/beixiaoguo-core-sbom.spdx.json" \
  "$OUT_DIR/cargo-license-inventory.tsv" \
  "$OUT_DIR/THIRD_PARTY_LICENSES_AND_NOTICES.md" \
  "$OUT_DIR/THIRD_PARTY_LICENSES_AND_NOTICES.zip" \
  "$OUT_DIR/release-package-metadata.json"

mkdir -p "$OUT_DIR/headers" "$OUT_DIR/docs" "$OUT_DIR/licenses" "$OUT_DIR/meta"
cargo metadata --all-features --format-version 1 --locked > "$OUT_DIR/meta/cargo-metadata.json"
cp "$ROOT/bindings/include/beixiaoguo_core.h" "$OUT_DIR/beixiaoguo_core.h"
cp "$ROOT/bindings/include/beixiaoguo_core.h" "$OUT_DIR/headers/beixiaoguo_core.h"
cp "$ROOT/bindings/include/module.modulemap" "$OUT_DIR/headers/module.modulemap"
cp "$ROOT/LICENSE" "$OUT_DIR/licenses/PROJECT-LICENSE-MIT.txt"

mkdir -p "$OUT_DIR/docs/bindings" "$OUT_DIR/docs/android" "$OUT_DIR/docs/ios" "$OUT_DIR/docs/reference"
cp "$ROOT/README.md" "$OUT_DIR/docs/README.md"
cp "$ROOT/bindings/README.md" "$OUT_DIR/docs/bindings/README.md"
cp "$ROOT/bindings/android/README.md" "$OUT_DIR/docs/android/README.md"
cp "$ROOT/bindings/ios/README.md" "$OUT_DIR/docs/ios/README.md"
cp "$ROOT/bindings/ios/Sources/BeixiaoguoCore/Client.swift" "$OUT_DIR/docs/reference/Client.swift"

SOURCE_SHA="$(git -C "$ROOT" rev-parse HEAD)"
cat > "$OUT_DIR/docs/SDK.md" <<EOF
# Beixiaoguo Core SDK

Package version: $VERSION
Source commit: $SOURCE_SHA
Minimum iOS version: 15.0
Minimum Android API: 24
Android native ABIs: arm64-v8a, x86_64

This package contains SDK reference documentation and the public C ABI header.
The Android AAR and iOS XCFramework are built in platform-specific CI jobs from
the same source commit. Network-backed operations require an authorized host
adapter; this SDK does not claim live-upstream or physical-device playback
verification.

The Cargo SPDX document and dependency-license inventory describe the resolved
Cargo package graph. The separate toolchain inventory records the build host
versions observed for this workflow run. These machine-generated inventories
do not constitute a legal opinion or source-rights authorization.
EOF

python3 - "$ROOT" "$OUT_DIR" "$VERSION" <<'PY'
import csv
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tomllib
from datetime import datetime, timezone
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

root = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(root / "bindings" / "scripts"))
from bounded_scan import (
    bounded_sorted_scandir,
    safe_portable_relative_path as portable_relative_path,
)
from release_license_copy import copy_file_beneath, open_package_root
from spdx_sbom import (
    normalize_spdx_license_expression,
    spdx_download_location_for_cargo_source,
    validate_spdx_document,
)

out = Path(sys.argv[2]).resolve()
version = sys.argv[3]
source_sha = subprocess.run(
    ["git", "-C", str(root), "rev-parse", "HEAD"],
    check=True, text=True, capture_output=True,
).stdout.strip()
metadata = json.loads((out / "meta/cargo-metadata.json").read_text(encoding="utf-8"))
lock_data = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
lock_checksums = {
    (entry.get("name"), entry.get("version"), entry.get("source")): entry.get("checksum")
    for entry in lock_data.get("package", [])
}
packages = metadata.get("packages", [])
inventory_rows = []
spdx_packages = []
unresolved = []
copied_license_files = []

def safe_component(value):
    cleaned = "".join(ch if ch.isalnum() or ch in "-._" else "_" for ch in value)
    return cleaned if cleaned not in {"", ".", ".."} else "_"


def safe_portable_relative_path(value):
    """Boolean wrapper around the shared POSIX/Win32 portable path policy."""
    return portable_relative_path(value) is not None


def write_zip_entry(archive, path, arcname):
    # Some registry crates preserve a zero/negative SOURCE_DATE_EPOCH on copied
    # license files. ZIP cannot encode dates before 1980, so use a fixed DOS
    # timestamp for every entry instead of inheriting source-file mtimes.
    arcname = str(arcname)
    if not safe_portable_relative_path(arcname):
        raise ValueError(f"refusing non-portable ZIP member path: {arcname!r}")
    info = ZipInfo(arcname, date_time=(1980, 1, 1, 0, 0, 0))
    info.compress_type = ZIP_DEFLATED
    info.external_attr = (0o100644 & 0xFFFF) << 16
    archive.writestr(info, Path(path).read_bytes())



MAX_LICENSE_SCAN_DEPTH = 4
MAX_LICENSE_SCAN_ENTRIES = 5000
MAX_LICENSE_FILES_PER_PACKAGE = 128
MAX_LICENSE_FILE_BYTES = 1_000_000
MAX_LICENSE_TOTAL_BYTES = 8_000_000
LICENSE_NAME_PREFIXES = ("license", "licence", "copying", "notice", "patents", "copyright")
LICENSE_DIRECTORY_NAMES = {
    "license", "licenses", "licence", "licences", "notice", "notices", "legal",
    "third_party_licenses", "third-party-licenses", "thirdpartylicenses",
    "licenses-and-notices",
}
LICENSE_TEXT_SUFFIXES = {"", ".txt", ".md", ".rst", ".html", ".htm", ".xml", ".json", ".yaml", ".yml", ".spdx", ".adoc"}
SKIPPED_SCAN_DIRECTORIES = {".git", ".hg", ".svn", ".cargo", "target", "build", "dist", "node_modules"}


def safe_declared_license_path(package_root: Path, declared_path: str) -> tuple[str, Path]:
    """Validate lexical path syntax only; the later descriptor open validates the object."""
    portable_declared = portable_relative_path(declared_path)
    if portable_declared is None:
        raise ValueError("non-portable or unsafe relative path")
    raw_path = Path(portable_declared.as_posix())
    candidate = package_root / raw_path
    try:
        relative = candidate.relative_to(package_root)
    except ValueError as error:
        raise ValueError("path leaves package root") from error
    if not relative.parts or portable_relative_path(relative.as_posix()) is None:
        raise ValueError("unsafe relative path")
    return relative.as_posix(), relative


def is_conventional_license_path(relative: Path) -> bool:
    filename = relative.name.lower()
    if filename.startswith(LICENSE_NAME_PREFIXES):
        return True
    in_license_directory = any(
        part.lower() in LICENSE_DIRECTORY_NAMES for part in relative.parts[:-1]
    )
    return in_license_directory and relative.suffix.lower() in LICENSE_TEXT_SUFFIXES


for package in packages:
    name = package["name"]
    package_version = package["version"]
    source = package.get("source")
    declared_license = package.get("license") or "NOASSERTION"
    key = (name, package_version, source)
    checksum = lock_checksums.get(key, "")
    # Preserve the lexical absolute path; the copy helper walks it from / with O_NOFOLLOW.
    manifest_dir = Path(package["manifest_path"]).parent.absolute()
    try:
        manifest_dir.relative_to(root)
        is_workspace = source is None
    except ValueError:
        is_workspace = False

    package_license_files = []
    collection_incomplete = False
    spdx_declared_license, spdx_license_error = normalize_spdx_license_expression(declared_license)
    if spdx_license_error is not None:
        unresolved.append(
            f"{name}@{package_version}: raw Cargo license expression {declared_license!r} "
            f"cannot be emitted as SPDX 2.3; licenseDeclared set to NOASSERTION ({spdx_license_error})"
        )
    if is_workspace and declared_license != "NOASSERTION":
        package_license_files = ["licenses/PROJECT-LICENSE-MIT.txt"]
    elif not is_workspace and manifest_dir.is_dir():
        package_root = manifest_dir
        candidates: dict[str, Path] = {}
        declared_license_file = package.get("license_file")
        if declared_license_file:
            try:
                relative, source_path = safe_declared_license_path(
                    package_root, str(declared_license_file)
                )
                candidates[relative] = source_path
            except (OSError, RuntimeError, ValueError) as error:
                collection_incomplete = True
                unresolved.append(
                    f"{name}@{package_version}: manifest license_file is missing or unsafe ({error})"
                )

        scanned_entries = 0
        scan_truncated = False
        depth_truncated_paths = []
        pending_directories = [(package_root, 0)]
        while pending_directories:
            current_path, depth = pending_directories.pop()
            remaining_entries = MAX_LICENSE_SCAN_ENTRIES - scanned_entries
            scanned, scan_error = bounded_sorted_scandir(current_path, remaining_entries)
            if scan_error is not None or scanned is None:
                scan_truncated = True
                skipped_path = current_path.relative_to(package_root).as_posix() or "."
                unresolved.append(
                    f"{name}@{package_version}: nested license/NOTICE scan reached the "
                    f"{MAX_LICENSE_SCAN_ENTRIES}-entry cap or could not enumerate {skipped_path}: "
                    f"{scan_error or 'bounded directory scan failed'}"
                )
                break
            scanned_entries += len(scanned)
            safe_directories = []
            for entry in scanned:
                source_path = entry.path
                relative = source_path.relative_to(package_root)
                relative_name = relative.as_posix()
                if entry.is_symlink:
                    collection_incomplete = True
                    if is_conventional_license_path(relative):
                        unresolved.append(
                            f"{name}@{package_version}: symlink license/NOTICE path omitted from collection: "
                            f"{relative_name}"
                        )
                    else:
                        unresolved.append(
                            f"{name}@{package_version}: symlink path omitted from nested "
                            f"license/NOTICE scan: {relative_name}"
                        )
                    continue

                if entry.is_directory:
                    directory_name = entry.name
                    relative_directory_name = relative.as_posix()
                    if not safe_portable_relative_path(relative_directory_name):
                        collection_incomplete = True
                        unresolved.append(
                            f"{name}@{package_version}: unsafe non-portable directory path omitted: "
                            f"{relative_directory_name}"
                        )
                        continue
                    if directory_name.lower() in SKIPPED_SCAN_DIRECTORIES:
                        continue
                    try:
                        resolved_directory = source_path.resolve(strict=True)
                        resolved_directory.relative_to(package_root)
                    except (OSError, RuntimeError, ValueError):
                        collection_incomplete = True
                        unresolved.append(
                            f"{name}@{package_version}: directory path could not be safely resolved: "
                            f"{relative_directory_name}"
                        )
                        continue
                    if resolved_directory.is_dir():
                        if depth < MAX_LICENSE_SCAN_DEPTH:
                            safe_directories.append((source_path, depth + 1))
                        else:
                            depth_truncated_paths.append(relative_directory_name)
                    continue

                relative_name = relative.as_posix()
                if not safe_portable_relative_path(relative_name):
                    if is_conventional_license_path(relative):
                        collection_incomplete = True
                        unresolved.append(
                            f"{name}@{package_version}: unsafe non-portable license/NOTICE path omitted: "
                            f"{relative_name}"
                        )
                    continue
                if entry.is_symlink:
                    if is_conventional_license_path(relative):
                        collection_incomplete = True
                        unresolved.append(
                            f"{name}@{package_version}: symlink license/NOTICE path omitted from collection"
                        )
                    continue
                if not entry.is_file:
                    continue
                if len(relative.parts) > MAX_LICENSE_SCAN_DEPTH + 1:
                    continue
                if not is_conventional_license_path(relative):
                    continue
                try:
                    resolved_source = source_path.resolve(strict=True)
                    resolved_source.relative_to(package_root)
                    if not resolved_source.is_file():
                        raise ValueError("not a regular file")
                except (OSError, RuntimeError, ValueError):
                    collection_incomplete = True
                    unresolved.append(
                        f"{name}@{package_version}: unsafe conventional license/NOTICE path skipped"
                    )
                    continue
                # Keep only the relative name. Actual bytes are opened once later
                # beneath a retained package-root FD with no-follow/nonblocking flags.
                candidates[relative.as_posix()] = relative
            pending_directories.extend(reversed(safe_directories))

        if scan_truncated:
            collection_incomplete = True
            unresolved.append(
                f"{name}@{package_version}: nested license/NOTICE scan reached the {MAX_LICENSE_SCAN_ENTRIES}-entry cap"
            )
        if depth_truncated_paths:
            collection_incomplete = True
            for skipped_path in sorted(set(depth_truncated_paths)):
                unresolved.append(
                    f"{name}@{package_version}: nested license/NOTICE scan reached the "
                    f"depth-{MAX_LICENSE_SCAN_DEPTH} cap; skipped subtree {skipped_path}"
                )

        ordered_candidates = sorted(
            candidates.items(), key=lambda item: (item[0].casefold(), item[0])
        )
        if len(ordered_candidates) > MAX_LICENSE_FILES_PER_PACKAGE:
            collection_incomplete = True
            unresolved.append(
                f"{name}@{package_version}: nested license/NOTICE files exceed the {MAX_LICENSE_FILES_PER_PACKAGE}-file cap"
            )
            ordered_candidates = ordered_candidates[:MAX_LICENSE_FILES_PER_PACKAGE]

        copied_bytes = 0
        try:
            package_root_fd = open_package_root(package_root)
        except (OSError, RuntimeError, ValueError) as error:
            package_root_fd = None
            collection_incomplete = True
            unresolved.append(
                f"{name}@{package_version}: package root could not be opened safely for license copying ({error})"
            )

        if package_root_fd is not None:
            try:
                for relative_name, source_relative in ordered_candidates:
                    copied_relative = (
                        Path("licenses")
                        / "cargo"
                        / f"{safe_component(name)}-{safe_component(package_version)}"
                        / Path(relative_name)
                    )
                    copied_path = copied_relative.as_posix()
                    if (
                        portable_relative_path(relative_name) is None
                        or portable_relative_path(copied_path) is None
                    ):
                        collection_incomplete = True
                        unresolved.append(
                            f"{name}@{package_version}: unsafe non-portable destination license/NOTICE path omitted: "
                            f"{copied_path}"
                        )
                        continue
                    target = out / copied_relative
                    try:
                        copied_size = copy_file_beneath(
                            package_root_fd,
                            source_relative.parts,
                            target,
                            max_file_bytes=MAX_LICENSE_FILE_BYTES,
                            max_total_bytes=MAX_LICENSE_TOTAL_BYTES - copied_bytes,
                        )
                    except (OSError, RuntimeError, ValueError) as error:
                        collection_incomplete = True
                        unresolved.append(
                            f"{name}@{package_version}: license/NOTICE source was not copied safely "
                            f"({relative_name}: {error})"
                        )
                        continue
                    copied_bytes += copied_size
                    package_license_files.append(copied_path)
                    copied_license_files.append(copied_path)
            finally:
                os.close(package_root_fd)



    license_files_field = (
        ";".join(package_license_files)
        if package_license_files and not collection_incomplete
        else "NOT_FOUND"
    )
    if declared_license == "NOASSERTION":
        unresolved.append(f"{name}@{package_version}: declared license missing")
    if source and not package_license_files:
        unresolved.append(f"{name}@{package_version}: no license/notice text copied from resolved source")

    inventory_rows.append({
        "name": name,
        "version": package_version,
        "license_declared": declared_license,
        "source": source or ("workspace" if is_workspace else "local-path"),
        "cargo_lock_sha256": checksum or "NOT_IN_CARGO_LOCK",
        "license_files": license_files_field,
    })

    package_id = "SPDXRef-Package-" + hashlib.sha256(
        package.get("id", f"{name}@{package_version}").encode("utf-8")
    ).hexdigest()[:16]
    external_refs = [{
        "referenceCategory": "PACKAGE-MANAGER",
        "referenceType": "purl",
        "referenceLocator": f"pkg:cargo/{name}@{package_version}",
    }]
    checksums = [{"algorithm": "SHA256", "checksumValue": checksum}] if checksum else []
    spdx_packages.append({
        "name": name,
        "SPDXID": package_id,
        "versionInfo": package_version,
        "downloadLocation": spdx_download_location_for_cargo_source(source),
        "filesAnalyzed": False,
        "licenseConcluded": "NOASSERTION",
        "licenseDeclared": spdx_declared_license,
        "copyrightText": "NOASSERTION",
        "checksums": checksums,
        "externalRefs": external_refs,
        "sourceInfo": "Resolved from Cargo metadata and Cargo.lock; see cargo-license-inventory.tsv.",
    })

inventory_path = out / "cargo-license-inventory.tsv"
with inventory_path.open("w", encoding="utf-8", newline="") as handle:
    writer = csv.DictWriter(
        handle,
        fieldnames=["name", "version", "license_declared", "source", "cargo_lock_sha256", "license_files"],
        delimiter="\t",
        lineterminator="\n",
    )
    writer.writeheader()
    writer.writerows(sorted(inventory_rows, key=lambda row: (row["name"].lower(), row["version"])))

notice_lines = [
    "# Machine-generated Cargo dependency license and notice inventory",
    "",
    f"Package version: {version}",
    f"Source commit: {source_sha}",
    f"Generated UTC: {datetime.now(timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}",
    "",
    "This inventory is generated from cargo metadata --all-features --locked and Cargo.lock.",
    "Declared license expressions are metadata, not an independent legal conclusion.",
    "Cargo manifest license_file paths and bounded nested conventional LICENSE/NOTICE files",
    "are copied when safe. Symlinks, path traversal and size/count-limit omissions stay unresolved;",
    "a technical CI pass does not authorize source reuse or public distribution.",
    "",
    "## Resolved packages",
    "",
]
for row in sorted(inventory_rows, key=lambda item: (item["name"].lower(), item["version"])):
    notice_lines.append(
        f"- {row['name']}@{row['version']}: declared license {row['license_declared']}; "
        f"source {row['source']}; license files {row['license_files']}."
    )
notice_lines.extend([
    "",
    "## Items requiring human review",
    "",
])
notice_lines.extend(f"- {item}" for item in sorted(set(unresolved)))
if not unresolved:
    notice_lines.append("- No missing declared Cargo licenses or package license texts were detected by this script.")
notice_lines.extend([
    "",
    "This generated inventory does not cover every Gradle plugin, Kotlin/AndroidX component,",
    "Java distribution, Android SDK/NDK/CMake component, Xcode/Swift component, or the legal",
    "rights in upstream implementation and fixtures. See the separate release toolchain",
    "inventories and docs/RELEASE_RIGHTS_INVENTORY.md. Public distribution remains gated",
    "on independent source-rights, fixture-provenance and license/NOTICE review.",
    "",
])
notice_path = out / "THIRD_PARTY_LICENSES_AND_NOTICES.md"
notice_path.write_text("\n".join(notice_lines), encoding="utf-8")

spdx = {
    "spdxVersion": "SPDX-2.3",
    "dataLicense": "CC0-1.0",
    "SPDXID": "SPDXRef-DOCUMENT",
    "name": f"beixiaoguo-core-rust-{version}",
    "documentNamespace": f"https://spdx.org/spdxdocs/beixiaoguo-core-rust-{safe_component(version)}-{source_sha}",
    "creationInfo": {
        "creators": ["Tool: beixiaoguo-release-pipeline"],
        "created": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    },
    "packages": spdx_packages,
    "relationships": [
        {
            "spdxElementId": "SPDXRef-DOCUMENT",
            "relationshipType": "DESCRIBES",
            "relatedSpdxElement": package["SPDXID"],
        }
        for package in spdx_packages
    ],
}
validate_spdx_document(spdx)
(out / "beixiaoguo-core-sbom.spdx.json").write_text(
    json.dumps(spdx, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
)

with ZipFile(out / "beixiaoguo-core-sdk-docs.zip", "w", ZIP_DEFLATED) as archive:
    for folder_name in ("docs", "headers"):
        for path in sorted((out / folder_name).rglob("*")):
            if path.is_file():
                write_zip_entry(archive, path, path.relative_to(out).as_posix())

with ZipFile(out / "THIRD_PARTY_LICENSES_AND_NOTICES.zip", "w", ZIP_DEFLATED) as archive:
    write_zip_entry(archive, notice_path, notice_path.name)
    write_zip_entry(archive, inventory_path, inventory_path.name)
    for path in sorted((out / "licenses").rglob("*")):
        if path.is_file():
            arcname = path.relative_to(out).as_posix()
            if not safe_portable_relative_path(arcname) or not arcname.startswith("licenses/"):
                raise ValueError(f"refusing unsafe third-party license ZIP path: {arcname!r}")
            write_zip_entry(archive, path, arcname)

package_meta = {
    "schema_version": 1,
    "package_version": version,
    "source_sha": source_sha,
    "generated_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "cargo_metadata": "meta/cargo-metadata.json",
    "cargo_package_count": len(packages),
    "spdx_sbom": "beixiaoguo-core-sbom.spdx.json",
    "cargo_license_inventory": "cargo-license-inventory.tsv",
    "copied_package_license_files": sorted(copied_license_files),
    "unresolved_cargo_items": sorted(set(unresolved)),
    "source_rights_status": "OPEN_NOT_APPROVED_FOR_PUBLIC_DISTRIBUTION",
}
(out / "release-package-metadata.json").write_text(
    json.dumps(package_meta, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
)
print(f"Packaged SDK headers/docs and SPDX SBOM for {version} from {source_sha}.")
print(f"Cargo packages inventoried: {len(packages)}; unresolved license items: {len(set(unresolved))}.")
PY

test -s "$OUT_DIR/beixiaoguo_core.h"
test -s "$OUT_DIR/beixiaoguo-core-sdk-docs.zip"
test -s "$OUT_DIR/beixiaoguo-core-sbom.spdx.json"
test -s "$OUT_DIR/THIRD_PARTY_LICENSES_AND_NOTICES.zip"
echo "SDK headers/docs, resolved Cargo inventory, notices archive and SPDX SBOM generated in $OUT_DIR."
