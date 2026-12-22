#!/usr/bin/env python3
"""Fail-closed validation for the public SDK tag authorization boundary.

The approval records and governance disposition are maintainer inputs from main.
This script creates no approval and grants no rights.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import re
from datetime import datetime
from pathlib import Path
from typing import Any

GATES = (
    "AUD-M0-002_PRE_PUBLIC_RELEASE_RIGHTS_GATE",
    "PM-FIXTURE-029_GLOBAL_AUDIT",
    "resolved_build_tool_license_gate",
    "NOTICE_ATTRIBUTION_GATE",
)
RELEASE_WORKFLOW_PATH = ".github/workflows/release.yml"
# GitHub's immutable workflow ID for this repository's designated Release workflow.
RELEASE_WORKFLOW_ID = 442972753

BUNDLE_FILES = (
    "beixiaoguo-core-android.aar",
    "BeixiaoguoCore.xcframework.zip",
    "beixiaoguo_core.h",
    "beixiaoguo-core-sdk-docs.zip",
    "beixiaoguo-core-sbom.spdx.json",
    "THIRD_PARTY_LICENSES_AND_NOTICES.zip",
    "THIRD_PARTY_LICENSES_AND_NOTICES.md",
    "cargo-license-inventory.tsv",
    "release-package-metadata.json",
    "release-build-provenance.txt",
    "rust-toolchain-inventory.txt",
    "android-toolchain-inventory.txt",
    "ios-toolchain-inventory.txt",
    "android-gradle-build-environment.txt",
    "android-runtime-dependencies.txt",
    "android-test-dependencies.txt",
    "android-component-license-inventory.tsv",
    "android-component-license-files.zip",
    "android-component-license-report.md",
    "android-component-license-summary.json",
)

EVIDENCE_FILES = (
    "release-build-provenance.txt",
    "android-component-license-inventory.tsv",
    "android-component-license-files.zip",
    "android-component-license-report.md",
    "android-component-license-summary.json",
    "android-toolchain-inventory.txt",
    "ios-toolchain-inventory.txt",
    "rust-toolchain-inventory.txt",
    "android-gradle-build-environment.txt",
    "android-runtime-dependencies.txt",
    "android-test-dependencies.txt",
    "cargo-license-inventory.tsv",
    "THIRD_PARTY_LICENSES_AND_NOTICES.md",
    "THIRD_PARTY_LICENSES_AND_NOTICES.zip",
    "beixiaoguo-core-sbom.spdx.json",
    "release-package-metadata.json",
)

TOOLCHAIN_REVIEW_FILES = (
    "android-component-license-report.md",
    "android-component-license-files.zip",
    "android-component-license-summary.json",
    "android-toolchain-inventory.txt",
    "ios-toolchain-inventory.txt",
    "rust-toolchain-inventory.txt",
    "android-gradle-build-environment.txt",
    "android-runtime-dependencies.txt",
    "android-test-dependencies.txt",
    "cargo-license-inventory.tsv",
    "THIRD_PARTY_LICENSES_AND_NOTICES.md",
    "THIRD_PARTY_LICENSES_AND_NOTICES.zip",
    "beixiaoguo-core-sbom.spdx.json",
)

# Evidence provenance is excluded from stable component identity.
# The complete inventory bytes, including source_evidence, are separately bound
# by EVIDENCE_FILES SHA-256 in the independent release disposition.
RECORD_KEY_FIELDS = (
    "component_type",
    "coordinate",
    "version",
    "scope",
)
LICENSE_TEXT_COPIED = "LICENSE_OR_NOTICE_TEXT_COPIED_FROM_CACHED_RESOLVED_ARTIFACT"
PLACEHOLDERS = re.compile(
    r"\b(?:TODO|PLACEHOLDER|PENDING|NOT APPROVED|TBD|UNKNOWN|UNRESOLVED)\b",
    re.IGNORECASE,
)


class ValidationError(ValueError):
    """A release authorization gate did not pass."""


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValidationError(message)


def validate_build_run_artifact(
    run: dict[str, Any],
    artifacts_doc: dict[str, Any],
    source_sha: str,
    build_run_id: str,
    build_artifact_id: str,
) -> str:
    require(re.fullmatch(r"[0-9a-f]{40}", source_sha) is not None,
            "Selected bundle source SHA is malformed")
    require(build_run_id.isdigit() and int(build_run_id) > 0,
            "Selected bundle build run ID is invalid")
    require(build_artifact_id.isdigit() and int(build_artifact_id) > 0,
            "Selected bundle artifact ID is invalid")
    require(str(run.get("id")) == build_run_id,
            "Selected run ID does not match the requested build run.")
    require(run.get("event") == "workflow_dispatch",
            "Selected run is not a workflow_dispatch build.")
    require(run.get("path") == RELEASE_WORKFLOW_PATH,
            "Selected run did not execute the designated Release workflow path.")
    require(str(run.get("workflow_id")) == str(RELEASE_WORKFLOW_ID),
            "Selected run did not execute the designated immutable Release workflow ID.")
    require(run.get("status") == "completed" and run.get("conclusion") == "success",
            "Selected bundle build run did not complete successfully.")
    require(run.get("head_branch") == "main" and run.get("head_sha") == source_sha,
            "Selected bundle build run is not bound to the exact main source SHA.")

    artifacts = artifacts_doc.get("artifacts")
    require(isinstance(artifacts, list), "Selected build run artifact listing is malformed.")
    matches = [
        item for item in artifacts
        if isinstance(item, dict) and str(item.get("id")) == build_artifact_id
    ]
    require(len(matches) == 1,
            "The supplied artifact ID is not present exactly once in the selected build run.")
    artifact = matches[0]
    require(
        artifact.get("name") == "release-candidate-bundle" and artifact.get("expired") is False,
        "The selected artifact is not the live release-candidate-bundle.",
    )
    digest = artifact.get("digest", "")
    require(
        isinstance(digest, str) and re.fullmatch(r"sha256:[0-9a-f]{64}", digest) is not None,
        "GitHub did not return a valid immutable artifact SHA-256 digest.",
    )
    return digest


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def read_json(path: Path, label: str) -> dict[str, Any]:
    require(path.is_file(), f"Required {label} is missing: {path}")
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise ValidationError(f"{label} is not valid UTF-8 JSON: {error}") from error
    require(isinstance(value, dict), f"{label} must be a JSON object")
    return value


def parse_flat_document(path: Path, label: str) -> dict[str, str]:
    require(path.is_file(), f"Required {label} is missing: {path}")
    values: dict[str, str] = {}
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeError) as error:
        raise ValidationError(f"Cannot read {label}: {error}") from error
    for line in lines:
        match = re.match(r"^([A-Za-z0-9_]+):\s*(.*?)\s*$", line)
        if match:
            key = match.group(1)
            require(key not in values, f"{label} contains a duplicate key: {key}")
            values[key] = match.group(2).strip().strip("\"'")
    return values


def parse_key_value_file(path: Path, label: str) -> dict[str, str]:
    require(path.is_file(), f"Required {label} is missing: {path}")
    values: dict[str, str] = {}
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeError) as error:
        raise ValidationError(f"Cannot read {label}: {error}") from error
    for line in lines:
        if "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip()
        require(key not in values, f"{label} contains a duplicate key: {key}")
        values[key] = value.strip()
    return values


def reject_placeholders(values: dict[str, Any], label: str) -> None:
    for key, value in values.items():
        if isinstance(value, (str, int, float)):
            require(
                not PLACEHOLDERS.search(str(value)),
                f"{label} contains placeholder/pending value in {key}",
            )


def check_main_governance_disposition(disposition_path: Path) -> dict[str, str]:
    """Validate the maintainer's explicit, repository-recorded main-protection waiver."""
    values = parse_flat_document(disposition_path, "main governance risk disposition")
    required = (
        "status", "branch", "protection_required", "access_control",
        "authorized_by", "decision_date_utc", "risk_acceptance",
        "authorization_evidence",
    )
    missing = [key for key in required if not values.get(key)]
    require(not missing, f"Main governance disposition is missing fields: {', '.join(missing)}")
    require(
        values["status"] == "OWNER_ACCEPTED_UNPROTECTED_MAIN",
        "Main governance disposition does not record the owner's unprotected-main waiver",
    )
    require(values["branch"] == "main", "Main governance disposition must apply only to main")
    require(
        values["protection_required"] == "false",
        "Main governance disposition contradicts the maintainer's protection waiver",
    )
    require(
        values["access_control"] == "MAINTAINER_AND_ROTATOR_ONLY_ASSERTED",
        "Main governance disposition must state the maintainer-asserted writer scope",
    )
    require(len(values["authorized_by"]) >= 3, "Main governance disposition lacks its authorizing maintainer")
    require(
        re.fullmatch(r"\d{4}-\d{2}-\d{2}", values["decision_date_utc"]) is not None,
        "Main governance disposition date must use YYYY-MM-DD",
    )
    require(len(values["risk_acceptance"]) >= 60, "Main governance risk acceptance is too short")
    require(len(values["authorization_evidence"]) >= 20, "Main governance disposition has no reviewable evidence")
    reject_placeholders(values, "Main governance disposition")
    return values


def record_key(row: dict[str, str]) -> str:
    identity = "\0".join(row.get(field, "") for field in RECORD_KEY_FIELDS)
    return hashlib.sha256(identity.encode("utf-8")).hexdigest()


def row_is_unresolved(row: dict[str, str]) -> bool:
    return (
        row.get("license_declared", "").strip() in {"", "NOASSERTION"}
        or row.get("license_text_status", "").strip() != LICENSE_TEXT_COPIED
    )


def parse_inventory(path: Path) -> list[dict[str, str]]:
    require(path.is_file(), f"Android component license inventory is missing: {path}")
    try:
        with path.open(newline="", encoding="utf-8") as handle:
            rows = list(csv.DictReader(handle, delimiter="\t"))
    except (OSError, UnicodeError, csv.Error) as error:
        raise ValidationError(f"Cannot parse Android component license inventory: {error}") from error
    required = {
        "component_type", "coordinate", "version", "scope", "source_evidence",
        "license_declared", "license_text_status", "distribution_scope",
        "review_status", "review_key",
    }
    require(rows, "Android component license inventory has no rows")
    require(required.issubset(rows[0].keys()), "Android component license inventory schema is incomplete")
    keys: set[str] = set()
    for row in rows:
        key = record_key(row)
        require(row.get("review_key") == key, f"Android inventory review_key mismatch for {row.get('coordinate')}")
        require(key not in keys, f"Duplicate Android inventory review_key for {row.get('coordinate')}")
        keys.add(key)
        require(
            row.get("review_status") == "OPEN_PENDING_INDEPENDENT_REVIEW",
            "Generated inventory review_status must remain OPEN_PENDING_INDEPENDENT_REVIEW; only the external signed disposition can record the review",
        )
    return rows


def validate_main_approval(
    approval_path: Path, code_sha: str, tag: str, main_source_sha: str
) -> dict[str, str]:
    values = parse_flat_document(approval_path, "maintainer source-rights approval")
    required = (
        "status", "approved_code_sha", "approved_tag", "authorized_by",
        "scope", "authorization_evidence",
    )
    missing = [key for key in required if not values.get(key)]
    require(not missing, f"Maintainer source-rights approval is missing fields: {', '.join(missing)}")
    require(values["status"] in {"APPROVED", "OWNER_ACCEPTED_UNVERIFIED"},
            "Maintainer source-rights disposition is not accepted")
    if values["status"] == "OWNER_ACCEPTED_UNVERIFIED":
        require(values.get("verification_status") == "UNVERIFIED",
                "Owner risk acceptance must explicitly retain UNVERIFIED status")
        require(len(values.get("risk_acceptance", "").strip()) >= 40,
                "Owner risk acceptance rationale is too short")
    require(values["approved_code_sha"] == code_sha, "Maintainer approval is not bound to this exact code SHA")
    require(values["approved_tag"] == tag, "Maintainer approval is not bound to this exact tag")
    require(len(values["authorized_by"]) >= 3, "Maintainer approval does not identify the authorizing maintainer")
    require(len(values["scope"]) >= 20, "Maintainer approval scope is not sufficiently specific")
    require(len(values["authorization_evidence"]) >= 8, "Maintainer approval has no reviewable authorization evidence")
    reject_placeholders(values, "Maintainer source-rights approval")
    require(re.fullmatch(r"[0-9a-f]{40}", main_source_sha) is not None, "main source SHA is malformed")
    return values


def validate_license_disposition(
    disposition_path: Path,
    output: Path,
    code_sha: str,
    tag: str,
    inventory_rows: list[dict[str, str]],
    build_run_id: str,
    build_artifact_id: str,
    build_artifact_digest: str,
) -> dict[str, Any]:
    document = read_json(disposition_path, "independent license/NOTICE disposition")
    require(document.get("schema_version") == 2, "Unsupported license disposition schema_version; expected 2")
    require(document.get("status") in {"APPROVED", "OWNER_ACCEPTED_UNVERIFIED"},
            "License/NOTICE disposition must be APPROVED or OWNER_ACCEPTED_UNVERIFIED")
    owner_accepted = document.get("status") == "OWNER_ACCEPTED_UNVERIFIED"
    require(document.get("source_sha") == code_sha, "License disposition is not bound to this exact source SHA")
    require(document.get("approved_tag") == tag, "License disposition is not bound to this exact tag")
    require(document.get("build_run_id") == build_run_id, "License disposition build_run_id mismatch")
    require(document.get("build_artifact_id") == build_artifact_id, "License disposition build_artifact_id mismatch")
    require(document.get("build_artifact_digest") == build_artifact_digest, "License disposition artifact digest mismatch")
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", build_artifact_digest) is not None,
            "Build artifact digest must be a GitHub Actions sha256 digest")
    manifest_path = output / "SHA256SUMS.txt"
    require(manifest_path.is_file(), "Release bundle SHA256SUMS.txt is missing")
    require(
        document.get("bundle_manifest_sha256") == sha256_file(manifest_path),
        "License disposition bundle manifest SHA-256 mismatch",
    )
    if owner_accepted:
        require(document.get("reviewer_role") == "MAINTAINER_RISK_ACCEPTANCE",
                "Owner-accepted disposition must identify maintainer risk acceptance")
        require(isinstance(document.get("decision_owner"), str) and len(document["decision_owner"].strip()) >= 3,
                "Owner-accepted disposition does not identify the owner")
        require(document.get("verification_status") == "UNVERIFIED",
                "Owner-accepted disposition must explicitly state UNVERIFIED")
        risk_acceptance = document.get("risk_acceptance", "")
        require(isinstance(risk_acceptance, str) and len(risk_acceptance.strip()) >= 40
                and "not an independent review" in risk_acceptance.lower(),
                "Owner risk acceptance must state that this is not an independent review")
        reject_placeholders({key: document.get(key) for key in ("status", "decision_owner", "risk_acceptance")},
                            "Owner license/NOTICE risk acceptance")
        decision_at = document.get("decision_at_utc", "")
        require(isinstance(decision_at, str) and decision_at.endswith("Z"),
                "Owner disposition decision_at_utc must be UTC with Z suffix")
        try:
            parsed_date = datetime.fromisoformat(decision_at.replace("Z", "+00:00"))
        except ValueError as error:
            raise ValidationError("Owner disposition decision_at_utc is invalid") from error
        require(parsed_date.utcoffset() is not None, "Owner disposition decision_at_utc has no timezone")
    else:
        require(document.get("reviewer_role") == "INDEPENDENT_LICENSE_REVIEWER", "License disposition reviewer is not independent")
        require(isinstance(document.get("reviewer"), str) and len(document["reviewer"].strip()) >= 3,
                "License disposition does not identify its independent reviewer")
        require(isinstance(document.get("review_scope"), str) and len(document["review_scope"].strip()) >= 30,
                "License disposition review scope is too vague")
        require(isinstance(document.get("authorization_evidence"), str) and len(document.get("authorization_evidence", "").strip()) >= 12,
                "License disposition lacks reviewable authorization evidence")
        reject_placeholders(
            {key: document.get(key) for key in ("status", "reviewer", "review_scope", "authorization_evidence")},
            "Independent license/NOTICE disposition",
        )
        reviewed_at = document.get("reviewed_at_utc", "")
        require(isinstance(reviewed_at, str) and reviewed_at.endswith("Z"), "License disposition reviewed_at_utc must be UTC with Z suffix")
        try:
            parsed_date = datetime.fromisoformat(reviewed_at.replace("Z", "+00:00"))
        except ValueError as error:
            raise ValidationError("License disposition reviewed_at_utc is invalid") from error
        require(parsed_date.utcoffset() is not None, "License disposition reviewed_at_utc has no timezone")

    evidence = document.get("evidence_sha256")
    require(isinstance(evidence, dict), "License disposition evidence_sha256 must be an object")
    require(set(evidence) == set(EVIDENCE_FILES), "License disposition evidence_sha256 does not cover the exact required evidence set")
    for filename in EVIDENCE_FILES:
        path = output / filename
        require(path.is_file(), f"Required license/toolchain evidence is missing: {filename}")
        expected = evidence.get(filename)
        require(isinstance(expected, str) and re.fullmatch(r"[0-9a-f]{64}", expected) is not None,
                f"License disposition has an invalid SHA-256 for {filename}")
        require(sha256_file(path) == expected, f"License disposition evidence hash mismatch: {filename}")

    cargo_unresolved = validate_cargo_inventory(
        output / "cargo-license-inventory.tsv",
        output / "beixiaoguo-core-sbom.spdx.json",
        output / "release-package-metadata.json",
        code_sha,
        tag,
    )
    if owner_accepted:
        # Explicit owner risk acceptance; evidence hashes still bind to the exact
        # immutable bundle, but no per-row or third-party compliance review is claimed.
        return document

    require(
        not cargo_unresolved,
        "Independent APPROVED disposition cannot authorize unresolved Cargo license/NOTICE rows: "
        + "; ".join(cargo_unresolved[:8]),
    )

    reviewed_keys = document.get("reviewed_record_keys")
    expected_keys = {row["review_key"] for row in inventory_rows}
    require(isinstance(reviewed_keys, list), "License disposition reviewed_record_keys must be an array")
    require(len(reviewed_keys) == len(set(reviewed_keys)), "License disposition contains duplicate reviewed_record_keys")
    require(set(reviewed_keys) == expected_keys, "License disposition does not independently cover every Android/Gradle/SDK/toolchain inventory row")

    unresolved_rows = {row["review_key"]: row for row in inventory_rows if row_is_unresolved(row)}
    exceptions = document.get("unresolved_exceptions")
    require(isinstance(exceptions, list), "License disposition unresolved_exceptions must be an array")
    exception_by_key: dict[str, dict[str, Any]] = {}
    for exception in exceptions:
        require(isinstance(exception, dict), "Each unresolved exception must be an object")
        key = exception.get("review_key")
        require(isinstance(key, str) and key not in exception_by_key, "Unresolved exception key is missing or duplicated")
        exception_by_key[key] = exception
    require(
        set(exception_by_key) == set(unresolved_rows),
        "Independent exception ledger must cover every unresolved inventory row exactly once and contain no extra rows",
    )
    exception_required = (
        "component_type", "coordinate", "version", "scope", "distribution_scope",
        "decision", "license_basis", "notice_disposition", "rationale", "evidence_reference",
    )
    for key, row in unresolved_rows.items():
        exception = exception_by_key[key]
        for field in ("component_type", "coordinate", "version", "scope", "distribution_scope"):
            require(exception.get(field) == row.get(field), f"Exception {key} has mismatched {field}")
        missing = [field for field in exception_required if not exception.get(field)]
        require(not missing, f"Exception {key} is missing fields: {', '.join(missing)}")
        require(exception.get("decision") == "APPROVED_EXCEPTION", f"Unresolved row {key} has no approved exception")
        for field, minimum in (
            ("license_basis", 20),
            ("notice_disposition", 20),
            ("rationale", 30),
            ("evidence_reference", 10),
        ):
            value = exception.get(field)
            require(isinstance(value, str) and len(value.strip()) >= minimum,
                    f"Exception {key} has insufficient {field}")
            require(not PLACEHOLDERS.search(value), f"Exception {key} has placeholder/pending {field}")

    toolchain_reviews = document.get("toolchain_reviews")
    require(isinstance(toolchain_reviews, dict), "License disposition toolchain_reviews must be an object")
    require(set(toolchain_reviews) == set(TOOLCHAIN_REVIEW_FILES),
            "Independent disposition must review every Cargo, Gradle, Android, Apple, Rust and NOTICE evidence file")
    allowed_decisions = {
        "REVIEWED",
        "APPROVED_CI_HOST_ONLY",
        "APPROVED_FOR_DISTRIBUTION",
        "REVIEWED_WITH_APPROVED_NOTICE",
    }
    for filename, review in toolchain_reviews.items():
        require(isinstance(review, dict), f"Toolchain review for {filename} must be an object")
        require(review.get("decision") in allowed_decisions, f"Toolchain review for {filename} is not approved/reviewed")
        for field, minimum in (
            ("scope", 12),
            ("rationale", 30),
            ("notice_disposition", 20),
            ("evidence_reference", 10),
        ):
            value = review.get(field)
            require(isinstance(value, str) and len(value.strip()) >= minimum,
                    f"Toolchain review for {filename} has insufficient {field}")
            require(not PLACEHOLDERS.search(value), f"Toolchain review for {filename} has placeholder/pending {field}")
    return document


def validate_build_provenance(
    output: Path, code_sha: str, tag: str, build_run_id: str
) -> dict[str, str]:
    values = parse_key_value_file(
        output / "release-build-provenance.txt", "immutable release build provenance"
    )
    expected = {
        "status": "BUILD_COMPLETE_AWAITING_OWNER_DISPOSITION",
        "source_sha": code_sha,
        "package_version": tag,
        "build_run_id": build_run_id,
        "build_event": "workflow_dispatch",
        "build_ref": "refs/heads/main",
        "build_sha": code_sha,
    }
    for key, value in expected.items():
        require(values.get(key) == value, f"Release build provenance {key} mismatch")
    for key in ("release_workflow_blob_sha", "authorization_validator_blob_sha"):
        require(
            re.fullmatch(r"[0-9a-f]{40}", values.get(key, "")) is not None,
            f"Release build provenance {key} is missing or malformed",
        )
    return values

def validate_checksums(output: Path) -> None:
    manifest = output / "SHA256SUMS.txt"
    require(manifest.is_file(), "SHA256SUMS.txt is missing")
    parsed: dict[str, str] = {}
    for number, line in enumerate(manifest.read_text(encoding="utf-8").splitlines(), 1):
        match = re.fullmatch(r"([0-9a-f]{64})  ([^/\\\\]+)", line)
        require(match is not None, f"Malformed SHA256SUMS.txt line {number}")
        digest, filename = match.groups()
        require(filename not in parsed, f"Duplicate SHA256SUMS.txt entry: {filename}")
        parsed[filename] = digest
    actual = {path.name for path in output.iterdir() if path.is_file() and path.name != "SHA256SUMS.txt"}
    require(set(parsed) == actual, "SHA256SUMS.txt does not exactly match the assembled release asset set")
    for filename, expected in parsed.items():
        require(sha256_file(output / filename) == expected, f"SHA-256 mismatch for release asset {filename}")
    require(set(parsed) == (set(BUNDLE_FILES) - {"SHA256SUMS.txt"}), "Published release asset set differs from the required 20-file contract")


def validate_cargo_inventory(
    path: Path,
    sbom_path: Path | None = None,
    package_metadata_path: Path | None = None,
    expected_source_sha: str | None = None,
    expected_package_version: str | None = None,
) -> list[str]:
    """Validate Cargo rows and bind them to the exact SBOM and generator diagnostics."""
    require(path.is_file(), "Cargo license inventory is missing")
    try:
        with path.open(newline="", encoding="utf-8") as handle:
            rows = list(csv.DictReader(handle, delimiter="\t"))
    except (OSError, UnicodeError, csv.Error) as error:
        raise ValidationError(f"Cannot parse Cargo license inventory: {error}") from error
    require(rows, "Cargo license inventory is empty")
    required = {
        "name", "version", "license_declared", "source",
        "cargo_lock_sha256", "license_files",
    }
    require(required.issubset(rows[0].keys()), "Cargo license inventory schema is incomplete")

    try:
        from spdx_sbom import normalize_spdx_license_expression
    except ImportError as error:
        raise ValidationError(
            "Pinned SPDX parser is unavailable; install requirements-spdx-validation.txt"
        ) from error

    unresolved: list[str] = []
    normalized_licenses: dict[tuple[str, str], str] = {}
    cargo_by_identity: dict[tuple[str, str], dict[str, str]] = {}
    for row in rows:
        name = (row.get("name") or "").strip()
        version = (row.get("version") or "").strip()
        require(name and version, "Cargo license inventory contains a package without name/version")
        identity = (name, version)
        require(
            identity not in cargo_by_identity,
            f"Cargo inventory has an ambiguous duplicate package identity: {name}@{version}",
        )
        cargo_by_identity[identity] = row

        license_id = (row.get("license_declared") or "").strip()
        license_files = (row.get("license_files") or "").strip()
        source = (row.get("source") or "").strip()
        package = f"{name}@{version}"
        if not source:
            unresolved.append(f"{package}: Cargo package source missing")
        if not license_id or license_id in {"NOASSERTION", "NONE"}:
            unresolved.append(f"{package}: declared license missing or NONE")
        normalized_license, expression_error = normalize_spdx_license_expression(license_id)
        normalized_licenses[identity] = normalized_license
        if expression_error:
            unresolved.append(
                f"{package}: invalid Cargo SPDX expression {license_id!r}: {expression_error}"
            )
        # The collector reports missing copy evidence for every non-workspace
        # source. Do not exempt local-path or future source kinds here.
        if license_files in {"", "NOT_FOUND"}:
            unresolved.append(f"{package}: license/NOTICE text missing")

    contextual_inputs = (
        sbom_path, package_metadata_path, expected_source_sha, expected_package_version
    )
    if any(value is not None for value in contextual_inputs):
        require(
            all(value is not None for value in contextual_inputs),
            "Cargo validation requires SBOM, package metadata, source SHA and package version together",
        )
        sbom = read_json(sbom_path, "Cargo SPDX SBOM")
        require(sbom.get("spdxVersion") == "SPDX-2.3", "Cargo SPDX SBOM must use SPDX-2.3")
        spdx_packages = sbom.get("packages")
        require(isinstance(spdx_packages, list) and spdx_packages, "Cargo SPDX SBOM packages are missing")

        spdx_by_identity: dict[tuple[str, str], dict[str, Any]] = {}
        for package_record in spdx_packages:
            require(isinstance(package_record, dict), "Cargo SPDX SBOM contains a malformed package record")
            name = package_record.get("name")
            version = package_record.get("versionInfo")
            require(
                isinstance(name, str) and name and isinstance(version, str) and version,
                "Cargo SPDX SBOM package identity is missing name/version",
            )
            identity = (name, version)
            require(
                identity not in spdx_by_identity,
                f"Cargo SPDX SBOM has an ambiguous duplicate package identity: {name}@{version}",
            )
            spdx_by_identity[identity] = package_record

        require(
            set(spdx_by_identity) == set(cargo_by_identity),
            "Cargo license inventory package identities do not exactly match SPDX SBOM packages",
        )

        for identity, row in cargo_by_identity.items():
            package_record = spdx_by_identity[identity]
            name, version = identity
            package = f"{name}@{version}"
            expected_purl = f"pkg:cargo/{name}@{version}"
            external_refs = package_record.get("externalRefs")
            require(isinstance(external_refs, list), f"SPDX package {package} has no externalRefs array")
            purls = [
                entry.get("referenceLocator")
                for entry in external_refs
                if isinstance(entry, dict)
                and entry.get("referenceCategory") == "PACKAGE-MANAGER"
                and entry.get("referenceType") == "purl"
            ]
            require(
                purls.count(expected_purl) == 1,
                f"SPDX Cargo package URL does not bind to inventory row {package}",
            )

            expected_spdx_license = normalized_licenses[identity]
            sbom_license = package_record.get("licenseDeclared")
            require(
                isinstance(sbom_license, str),
                f"SPDX package {package} has no licenseDeclared value",
            )
            if sbom_license != expected_spdx_license:
                unresolved.append(
                    f"{package}: Cargo SPDX expression {(row.get('license_declared') or '').strip()!r} does not match "
                    f"SBOM licenseDeclared {sbom_license!r}; the expression may be invalid "
                    "or have been downgraded to NOASSERTION"
                )

            lock_checksum = (row.get("cargo_lock_sha256") or "").strip()
            checksum_records = package_record.get("checksums", [])
            require(isinstance(checksum_records, list), f"SPDX package {package} checksums must be an array")
            spdx_checksums = [
                entry.get("checksumValue")
                for entry in checksum_records
                if isinstance(entry, dict) and entry.get("algorithm") == "SHA256"
            ]
            if lock_checksum == "NOT_IN_CARGO_LOCK":
                if (row.get("source") or "").strip().startswith("registry+"):
                    unresolved.append(f"{package}: registry package is missing its Cargo.lock checksum")
                if spdx_checksums:
                    unresolved.append(f"{package}: SPDX SBOM has a checksum absent from Cargo inventory")
            elif re.fullmatch(r"[0-9a-f]{64}", lock_checksum) is None or spdx_checksums != [lock_checksum]:
                unresolved.append(f"{package}: Cargo.lock checksum does not match SPDX SBOM")

        metadata = read_json(package_metadata_path, "Cargo release package metadata")
        require(
            metadata.get("source_sha") == expected_source_sha,
            "Cargo package metadata source SHA mismatch",
        )
        require(
            metadata.get("package_version") == expected_package_version,
            "Cargo package metadata version mismatch",
        )
        require(
            metadata.get("spdx_sbom") == "beixiaoguo-core-sbom.spdx.json",
            "Cargo package metadata SPDX path mismatch",
        )
        require(
            type(metadata.get("cargo_package_count")) is int
            and metadata.get("cargo_package_count") == len(rows),
            "Cargo package metadata package count does not match the inventory",
        )
        diagnostics = metadata.get("unresolved_cargo_items")
        require(
            isinstance(diagnostics, list)
            and all(isinstance(item, str) and item.strip() for item in diagnostics),
            "Cargo package metadata unresolved_cargo_items must be an array of non-empty strings",
        )
        require(
            diagnostics == sorted(set(diagnostics)),
            "Cargo package metadata diagnostics are not canonical",
        )
        package_prefixes = tuple(f"{name}@{version}:" for name, version in cargo_by_identity)
        for diagnostic in diagnostics:
            require(
                diagnostic.startswith(package_prefixes),
                "Cargo package metadata diagnostic cannot be bound to a Cargo inventory package",
            )
            unresolved.append(f"release-package-metadata.json: {diagnostic}")

    # Owner acceptance retains all unresolved evidence as explicitly UNVERIFIED.
    # The independent APPROVED route rejects the complete returned set.
    return unresolved

def check_rights_inventory(rights_inventory: Path) -> str:
    try:
        rights_text = rights_inventory.read_text(encoding="utf-8")
    except (OSError, UnicodeError) as error:
        raise ValidationError(f"Cannot read release-rights inventory: {error}") from error

    lines = rights_text.splitlines()
    require(len(lines) >= len(GATES) + 4, "Release-rights inventory is missing its canonical gate block.")
    require(lines[0].startswith("# ") and lines[1] == "", "Release-rights inventory title separator is malformed.")
    status_lines = [
        index for index, line in enumerate(lines)
        if re.fullmatch(r"Status:\s*.+", line) is not None
    ]
    require(status_lines == [2], "Release-rights inventory must have exactly one top-level Status field.")
    status_match = re.fullmatch(
        r"Status:\s*\*\*(OPEN / NOT APPROVED FOR PUBLIC DISTRIBUTION|CLOSED / APPROVED FOR PUBLIC DISTRIBUTION|CLOSED / OWNER-ACCEPTED UNVERIFIED)\*\*\s*",
        lines[2],
    )
    require(
        status_match is not None,
        "Release-rights inventory top-level Status is not a canonical gate disposition.",
    )

    gate_values: dict[str, str] = {}
    for position, gate in enumerate(GATES, start=3):
        assignment = re.compile(rf"^\s*(?:-\s*)?{re.escape(gate)}\s*:")
        occurrences = [index for index, line in enumerate(lines) if assignment.match(line)]
        require(
            len(occurrences) == 1,
            f"Release-rights inventory must declare gate exactly once: {gate}",
        )
        require(
            occurrences[0] == position,
            f"Release-rights inventory gate is outside the canonical top-level block: {gate}",
        )
        match = re.fullmatch(rf"{re.escape(gate)}:\s*(OPEN|CLOSED)\s*", lines[position])
        require(match is not None, f"Release-rights inventory gate status is malformed: {gate}")
        gate_values[gate] = match.group(1)

    all_gates_closed = all(value == "CLOSED" for value in gate_values.values())
    allowed_statuses = (
        {
            "CLOSED / APPROVED FOR PUBLIC DISTRIBUTION",
            "CLOSED / OWNER-ACCEPTED UNVERIFIED",
        }
        if all_gates_closed
        else {"OPEN / NOT APPROVED FOR PUBLIC DISTRIBUTION"}
    )
    require(
        status_match.group(1) in allowed_statuses,
        "Release-rights inventory top-level Status contradicts the canonical gate values.",
    )

    for gate, value in gate_values.items():
        require(value == "CLOSED", f"Release-rights inventory gate is not CLOSED: {gate}")
    return rights_text


def create_authorization_provenance(
    release_output: Path,
    code_sha: str,
    tag: str,
    approval_file: Path,
    license_disposition_file: Path,
    rights_inventory: Path,
    governance_disposition_file: Path,
    main_source_sha: str,
    build_run_id: str,
    build_artifact_id: str,
    build_artifact_digest: str,
    output_file: Path,
) -> dict[str, str]:
    require(re.fullmatch(r"[0-9a-f]{40}", code_sha) is not None, "Release code SHA is malformed")
    require(re.fullmatch(r"[0-9a-f]{40}", main_source_sha) is not None, "main source SHA is malformed")
    require(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.]+)?", tag) is not None,
            "Release tag must be a semantic vX.Y.Z tag")
    require(build_run_id.isdigit() and int(build_run_id) > 0, "Build run ID is invalid")
    require(build_artifact_id.isdigit() and int(build_artifact_id) > 0, "Build artifact ID is invalid")
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", build_artifact_digest) is not None,
            "Build artifact digest must be a GitHub Actions sha256 digest")
    output = release_output.resolve()
    require(output.is_dir(), "Release bundle directory is missing")
    manifest = output / "SHA256SUMS.txt"
    require(manifest.is_file(), "Release bundle checksum manifest is missing")

    governance = check_main_governance_disposition(governance_disposition_file)
    validate_main_approval(approval_file, code_sha, tag, main_source_sha)
    rights_text = check_rights_inventory(rights_inventory)
    inventory_rows = parse_inventory(output / "android-component-license-inventory.tsv")
    validate_build_provenance(output, code_sha, tag, build_run_id)
    disposition = validate_license_disposition(
        license_disposition_file, output, code_sha, tag, inventory_rows,
        build_run_id, build_artifact_id, build_artifact_digest,
    )
    validate_cargo_inventory(
        output / "cargo-license-inventory.tsv",
        output / "beixiaoguo-core-sbom.spdx.json",
        output / "release-package-metadata.json",
        code_sha,
        tag,
    )
    validate_checksums(output)

    values = {
        "status": (
            "OWNER_ACCEPTED_UNVERIFIED_FOR_EXACT_TAG_AND_IMMUTABLE_BUNDLE"
            if disposition.get("status") == "OWNER_ACCEPTED_UNVERIFIED"
            else "APPROVED_FOR_EXACT_TAG_AND_IMMUTABLE_BUNDLE"
        ),
        "approval_ref": "refs/heads/main",
        "approval_source_sha": main_source_sha,
        "approval_file_sha256": sha256_file(approval_file),
        "license_disposition_file_sha256": sha256_file(license_disposition_file),
        "main_governance_disposition_status": governance["status"],
        "main_governance_disposition_sha256": sha256_file(governance_disposition_file),
        "rights_inventory_sha256": hashlib.sha256(rights_text.encode("utf-8")).hexdigest(),
        "approved_code_sha": code_sha,
        "approved_tag": tag,
        "build_run_id": build_run_id,
        "build_artifact_id": build_artifact_id,
        "build_artifact_digest": build_artifact_digest,
        "bundle_manifest_sha256": sha256_file(manifest),
    }
    output_file.parent.mkdir(parents=True, exist_ok=True)
    output_file.write_text(
        "".join(f"{key}={value}\n" for key, value in values.items()),
        encoding="utf-8",
    )
    return values


def validate_release(
    release_output: Path,
    code_sha: str,
    tag: str,
    approval_file: Path,
    license_disposition_file: Path,
    rights_inventory: Path,
    governance_disposition_file: Path,
    main_source_sha: str,
    authorization_provenance_file: Path,
    build_run_id: str,
    build_artifact_id: str,
    build_artifact_digest: str,
) -> dict[str, Any]:
    require(re.fullmatch(r"[0-9a-f]{40}", code_sha) is not None, "Release code SHA is malformed")
    require(re.fullmatch(r"[0-9a-f]{40}", main_source_sha) is not None, "main source SHA is malformed")
    require(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.]+)?", tag) is not None,
            "Release tag must be a semantic vX.Y.Z tag")
    require(build_run_id.isdigit() and int(build_run_id) > 0, "Build run ID is invalid")
    require(build_artifact_id.isdigit() and int(build_artifact_id) > 0, "Build artifact ID is invalid")
    require(re.fullmatch(r"sha256:[0-9a-f]{64}", build_artifact_digest) is not None,
            "Build artifact digest must be a GitHub Actions sha256 digest")
    output = release_output.resolve()
    require(output.is_dir(), "Release bundle directory is missing")
    for filename in BUNDLE_FILES:
        require((output / filename).is_file() and (output / filename).stat().st_size > 0,
                f"Required release asset is missing or empty: {filename}")

    governance = check_main_governance_disposition(governance_disposition_file)
    approval = validate_main_approval(approval_file, code_sha, tag, main_source_sha)
    require(
        license_disposition_file.is_file(),
        f"Required independent license/NOTICE disposition is missing: {license_disposition_file}",
    )
    rights_text = check_rights_inventory(rights_inventory)
    disposition_header = read_json(license_disposition_file, "license/NOTICE disposition header")
    authorization_status = (
        "OWNER_ACCEPTED_UNVERIFIED_FOR_EXACT_TAG_AND_IMMUTABLE_BUNDLE"
        if disposition_header.get("status") == "OWNER_ACCEPTED_UNVERIFIED"
        else "APPROVED_FOR_EXACT_TAG_AND_IMMUTABLE_BUNDLE"
    )

    provenance = parse_key_value_file(
        authorization_provenance_file, "captured main authorization provenance"
    )
    expected_provenance = {
        "status": authorization_status,
        "approval_ref": "refs/heads/main",
        "approval_source_sha": main_source_sha,
        "approval_file_sha256": sha256_file(approval_file),
        "license_disposition_file_sha256": sha256_file(license_disposition_file),
        "main_governance_disposition_status": governance["status"],
        "main_governance_disposition_sha256": sha256_file(governance_disposition_file),
        "rights_inventory_sha256": hashlib.sha256(rights_text.encode("utf-8")).hexdigest(),
        "approved_code_sha": code_sha,
        "approved_tag": tag,
        "build_run_id": build_run_id,
        "build_artifact_id": build_artifact_id,
        "build_artifact_digest": build_artifact_digest,
        "bundle_manifest_sha256": sha256_file(output / "SHA256SUMS.txt"),
    }
    for key, value in expected_provenance.items():
        require(provenance.get(key) == value, f"Captured authorization provenance {key} drifted")

    package_metadata = read_json(output / "release-package-metadata.json", "release package metadata")
    require(package_metadata.get("source_sha") == code_sha, "Release package metadata source_sha mismatch")
    require(package_metadata.get("package_version") == tag, "Package version label does not match the exact release tag")
    summary = read_json(output / "android-component-license-summary.json", "Android component license summary")
    require(summary.get("source_sha") == code_sha, "Android license inventory source SHA mismatch")
    require(summary.get("review_status") == "OPEN_PENDING_INDEPENDENT_REVIEW",
            "Generated license collector must not self-approve its review status")
    inventory_path = output / "android-component-license-inventory.tsv"
    require(summary.get("inventory_sha256") == sha256_file(inventory_path),
            "Android component inventory hash does not match the summary")
    require(summary.get("license_bundle_sha256") == sha256_file(output / "android-component-license-files.zip"),
            "Android component license bundle hash does not match the summary")
    rows = parse_inventory(inventory_path)
    validate_cargo_inventory(
        output / "cargo-license-inventory.tsv",
        output / "beixiaoguo-core-sbom.spdx.json",
        output / "release-package-metadata.json",
        code_sha,
        tag,
    )
    validate_checksums(output)
    validate_build_provenance(output, code_sha, tag, build_run_id)
    validate_license_disposition(
        license_disposition_file, output, code_sha, tag, rows,
        build_run_id, build_artifact_id, build_artifact_digest,
    )
    reject_placeholders(approval, "Maintainer source-rights approval")
    return {
        "code_sha": code_sha,
        "tag": tag,
        "build_run_id": build_run_id,
        "build_artifact_id": build_artifact_id,
        "android_inventory_rows": len(rows),
        "unresolved_android_rows": sum(1 for row in rows if row_is_unresolved(row)),
        "release_assets": len(BUNDLE_FILES),
        "status": (
            "OWNER_ACCEPTED_UNVERIFIED_FOR_EXACT_TAG_ONLY"
            if disposition_header.get("status") == "OWNER_ACCEPTED_UNVERIFIED"
            else "AUTHORIZED_FOR_EXACT_TAG_ONLY"
        ),
    }

def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)

    prepare_parser = commands.add_parser("prepare-provenance")
    prepare_parser.add_argument("--release-output", type=Path, required=True)
    prepare_parser.add_argument("--code-sha", required=True)
    prepare_parser.add_argument("--tag", required=True)
    prepare_parser.add_argument("--approval-file", type=Path, required=True)
    prepare_parser.add_argument("--license-disposition-file", type=Path, required=True)
    prepare_parser.add_argument("--rights-inventory", type=Path, required=True)
    prepare_parser.add_argument("--governance-disposition-file", type=Path, required=True)
    prepare_parser.add_argument("--main-source-sha", required=True)
    prepare_parser.add_argument("--build-run-id", required=True)
    prepare_parser.add_argument("--build-artifact-id", required=True)
    prepare_parser.add_argument("--build-artifact-digest", required=True)
    prepare_parser.add_argument("--output-file", type=Path, required=True)

    validate_parser = commands.add_parser("validate")
    validate_parser.add_argument("--release-output", type=Path, required=True)
    validate_parser.add_argument("--code-sha", required=True)
    validate_parser.add_argument("--tag", required=True)
    validate_parser.add_argument("--approval-file", type=Path, required=True)
    validate_parser.add_argument("--license-disposition-file", type=Path, required=True)
    validate_parser.add_argument("--rights-inventory", type=Path, required=True)
    validate_parser.add_argument("--governance-disposition-file", type=Path, required=True)
    validate_parser.add_argument("--main-source-sha", required=True)
    validate_parser.add_argument("--authorization-provenance-file", type=Path, required=True)
    validate_parser.add_argument("--build-run-id", required=True)
    validate_parser.add_argument("--build-artifact-id", required=True)
    validate_parser.add_argument("--build-artifact-digest", required=True)

    args = parser.parse_args()
    try:
        if args.command == "prepare-provenance":
            values = create_authorization_provenance(
                args.release_output, args.code_sha, args.tag,
                args.approval_file, args.license_disposition_file,
                args.rights_inventory, args.governance_disposition_file,
                args.main_source_sha, args.build_run_id, args.build_artifact_id,
                args.build_artifact_digest, args.output_file,
            )
            print(json.dumps({"status": values["status"], "output_file": str(args.output_file)}, indent=2))
        else:
            result = validate_release(
                args.release_output, args.code_sha, args.tag,
                args.approval_file, args.license_disposition_file,
                args.rights_inventory, args.governance_disposition_file,
                args.main_source_sha, args.authorization_provenance_file,
                args.build_run_id, args.build_artifact_id, args.build_artifact_digest,
            )
            print(json.dumps(result, indent=2))
    except (ValidationError, OSError, UnicodeError, csv.Error) as error:
        raise SystemExit(f"Release authorization rejected: {error}") from error


if __name__ == "__main__":
    main()
