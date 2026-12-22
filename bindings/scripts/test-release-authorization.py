#!/usr/bin/env python3
"""End-to-end synthetic tests for immutable two-phase release authorization."""
from __future__ import annotations

import csv
import hashlib
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

SCRIPT = Path(__file__).with_name("validate-release-authorization.py")
SPEC = importlib.util.spec_from_file_location("release_authorization", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

COLLECTOR_SCRIPT = Path(__file__).with_name("collect-gradle-license-inventory.py")
COLLECTOR_SPEC = importlib.util.spec_from_file_location("gradle_license_inventory", COLLECTOR_SCRIPT)
assert COLLECTOR_SPEC is not None and COLLECTOR_SPEC.loader is not None
GRADLE_MODULE = importlib.util.module_from_spec(COLLECTOR_SPEC)
COLLECTOR_SPEC.loader.exec_module(GRADLE_MODULE)

CODE_SHA = "a" * 40
MAIN_SHA = "b" * 40
TAG = "v1.2.3"
BUILD_RUN_ID = "123456789"
ARTIFACT_ID = "987654321"
ARTIFACT_DIGEST = "sha256:" + "e" * 64


def write_json(path: Path, value: dict) -> None:
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def file_sha(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


class ReleaseAuthorizationTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.output = self.root / "release-output"
        self.output.mkdir()
        self.approval = self.root / "RELEASE_RIGHTS_APPROVAL.md"
        self.disposition = self.root / "RELEASE_LICENSE_DISPOSITION.json"
        self.rights = self.root / "RELEASE_RIGHTS_INVENTORY.md"
        self.governance = self.root / "RELEASE_GOVERNANCE_DISPOSITION.md"
        self.authorization_provenance = self.root / "release-authorization-provenance.txt"
        self._make_build_bundle_then_review_and_authorize()

    def tearDown(self) -> None:
        self.temp.cleanup()

    def _write_manifest(self) -> None:
        lines = [
            f"{file_sha(self.output / filename)}  {filename}"
            for filename in MODULE.BUNDLE_FILES
        ]
        (self.output / "SHA256SUMS.txt").write_text(
            "\n".join(lines) + "\n", encoding="utf-8"
        )

    def _make_build_bundle_then_review_and_authorize(self) -> None:
        generated = {
            "release-build-provenance.txt",
            "android-component-license-inventory.tsv",
            "android-component-license-summary.json",
            "cargo-license-inventory.tsv",
            "release-package-metadata.json",
        }
        for filename in MODULE.BUNDLE_FILES:
            if filename not in generated:
                path = self.output / filename
                if filename.endswith(".zip"):
                    with ZipFile(path, "w", ZIP_DEFLATED) as archive:
                        archive.writestr("README.txt", f"synthetic {filename}\n")
                else:
                    path.write_text(f"synthetic evidence for {filename}\n", encoding="utf-8")

        rows = [
            {
                "component_type": "MAVEN_GRADLE_MODULE",
                "coordinate": "org.example:clear-lib:1.0",
                "version": "1.0",
                "scope": "ANDROID_PRODUCTION_RUNTIME",
                "source_evidence": "runtime.txt:L2:SHA256=" + "c" * 64,
                "license_declared": "MIT",
                "license_text_status": MODULE.LICENSE_TEXT_COPIED,
                "distribution_scope": "ANDROID_RUNTIME_TRANSITIVE_NOT_ASSUMED_EMBEDDED_IN_AAR",
                "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
            },
            {
                "component_type": "ANDROID_SDK_PACKAGE",
                "coordinate": "platforms;android-35",
                "version": "35.0.0",
                "scope": "ANDROID_CI_HOST",
                "source_evidence": "package.xml;SHA256=" + "d" * 64,
                "license_declared": "NOASSERTION",
                "license_text_status": "SDKMANAGER_ACCEPTANCE_HASH_ONLY_NOT_FULL_LICENSE_TEXT",
                "distribution_scope": "CI_HOST_ONLY_NOT_SHIPPED_IN_SDK_AAR",
                "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
            },
        ]
        for row in rows:
            row["review_key"] = MODULE.record_key(row)
        inventory_path = self.output / "android-component-license-inventory.tsv"
        with inventory_path.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(
                handle, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n"
            )
            writer.writeheader()
            writer.writerows(rows)

        license_bundle = self.output / "android-component-license-files.zip"
        with ZipFile(license_bundle, "w", ZIP_DEFLATED) as archive:
            archive.writestr("README.txt", "synthetic license evidence\n")
        write_json(self.output / "android-component-license-summary.json", {
            "source_sha": CODE_SHA,
            "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
            "inventory_sha256": file_sha(inventory_path),
            "license_bundle_sha256": file_sha(license_bundle),
        })

        with (self.output / "cargo-license-inventory.tsv").open(
            "w", newline="", encoding="utf-8"
        ) as handle:
            writer = csv.DictWriter(
                handle,
                fieldnames=[
                    "name", "version", "license_declared", "source",
                    "cargo_lock_sha256", "license_files",
                ],
                delimiter="\t",
                lineterminator="\n",
            )
            writer.writeheader()
            writer.writerow({
                "name": "clear-cargo",
                "version": "1.0.0",
                "license_declared": "MIT",
                "source": "registry+https://example.invalid",
                "cargo_lock_sha256": "c" * 64,
                "license_files": "licenses/clear-cargo/LICENSE",
            })

        write_json(self.output / "beixiaoguo-core-sbom.spdx.json", {
            "spdxVersion": "SPDX-2.3",
            "packages": [{
                "name": "clear-cargo",
                "SPDXID": "SPDXRef-Package-clear-cargo",
                "versionInfo": "1.0.0",
                "licenseDeclared": "MIT",
                "checksums": [{"algorithm": "SHA256", "checksumValue": "c" * 64}],
                "externalRefs": [{
                    "referenceCategory": "PACKAGE-MANAGER",
                    "referenceType": "purl",
                    "referenceLocator": "pkg:cargo/clear-cargo@1.0.0",
                }],
            }],
        })
        with ZipFile(self.output / "THIRD_PARTY_LICENSES_AND_NOTICES.zip", "w", ZIP_DEFLATED) as archive:
            archive.writestr("licenses/clear-cargo/LICENSE", "synthetic copied Cargo license\n")

        write_json(self.output / "release-package-metadata.json", {
            "source_sha": CODE_SHA,
            "package_version": TAG,
            "spdx_sbom": "beixiaoguo-core-sbom.spdx.json",
            "cargo_package_count": 1,
            "copied_package_license_files": ["licenses/clear-cargo/LICENSE"],
            "unresolved_cargo_items": [],
        })


        (self.output / "release-build-provenance.txt").write_text(
            "status=BUILD_COMPLETE_AWAITING_OWNER_DISPOSITION\n"
            f"source_sha={CODE_SHA}\n"
            f"package_version={TAG}\n"
            f"build_run_id={BUILD_RUN_ID}\n"
            "build_event=workflow_dispatch\n"
            "build_ref=refs/heads/main\n"
            f"build_sha={CODE_SHA}\n"
            f"release_workflow_blob_sha={'1' * 40}\n"
            f"authorization_validator_blob_sha={'2' * 40}\n",
            encoding="utf-8",
        )

        self.rights.write_text(
            "# Synthetic release-rights inventory\n"
            "\n"
            "Status: **CLOSED / OWNER-ACCEPTED UNVERIFIED**\n"
            + "\n".join(f"{gate}: CLOSED" for gate in MODULE.GATES)
            + "\nWork item: synthetic owner risk acceptance test\n",
            encoding="utf-8",
        )
        self.approval.write_text(
            "status: OWNER_ACCEPTED_UNVERIFIED\n"
            f"approved_code_sha: {CODE_SHA}\n"
            f"approved_tag: {TAG}\n"
            "authorized_by: Maintainer Example\n"
            "scope: Owner acceptance for this exact source SHA, tag and enumerated SDK assets.\n"
            "authorization_evidence: Maintainer decision record OWNER-RISK-ACCEPTANCE-001\n"
            "verification_status: UNVERIFIED\n"
            "risk_acceptance: Owner accepts this risk without an independent review or a claim that third-party terms were verified.\n",
            encoding="utf-8",
        )
        self.governance.write_text(
            "status: OWNER_ACCEPTED_UNPROTECTED_MAIN\n"
            "branch: main\n"
            "protection_required: false\n"
            "access_control: MAINTAINER_AND_ROTATOR_ONLY_ASSERTED\n"
            "authorized_by: Repository maintainer\n"
            "decision_date_utc: 2026-12-09\n"
            "risk_acceptance: The maintainer accepts the residual risk that GitHub does not mechanically protect main because repository code-write access is asserted to be limited to the maintainer and the Rotator execution identity.\n"
            "authorization_evidence: Explicit maintainer instruction recorded in the 2026-12-09 project conversation.\n",
            encoding="utf-8",
        )

        # Bind the owner decision to exact bundle evidence without claiming independent review.
        self._write_manifest()
        write_json(self.disposition, {
            "schema_version": 2,
            "status": "OWNER_ACCEPTED_UNVERIFIED",
            "source_sha": CODE_SHA,
            "approved_tag": TAG,
            "build_run_id": BUILD_RUN_ID,
            "build_artifact_id": ARTIFACT_ID,
            "build_artifact_digest": ARTIFACT_DIGEST,
            "bundle_manifest_sha256": file_sha(self.output / "SHA256SUMS.txt"),
            "decision_owner": "Maintainer Example",
            "reviewer_role": "MAINTAINER_RISK_ACCEPTANCE",
            "verification_status": "UNVERIFIED",
            "risk_acceptance": "Owner accepts the rights and license uncertainty for this project; this is not an independent review and does not claim third-party terms were verified.",
            "decision_at_utc": "2026-12-09T00:00:00Z",
            "evidence_sha256": {
                filename: file_sha(self.output / filename)
                for filename in MODULE.EVIDENCE_FILES
            },
        })
        self._capture_main_authorization()

    def _rewrite_cargo_evidence(
        self,
        *,
        name: str,
        version: str,
        license_declared: str,
        source: str,
        license_files: str,
        spdx_license: str,
        diagnostics: list[str],
    ) -> None:
        lock_checksum = "d" * 64 if source.startswith("registry+") else "NOT_IN_CARGO_LOCK"
        with (self.output / "cargo-license-inventory.tsv").open(
            "w", newline="", encoding="utf-8"
        ) as handle:
            writer = csv.DictWriter(
                handle,
                fieldnames=[
                    "name", "version", "license_declared", "source",
                    "cargo_lock_sha256", "license_files",
                ],
                delimiter="\t",
                lineterminator="\n",
            )
            writer.writeheader()
            writer.writerow({
                "name": name,
                "version": version,
                "license_declared": license_declared,
                "source": source,
                "cargo_lock_sha256": lock_checksum,
                "license_files": license_files,
            })

        checksums = (
            [{"algorithm": "SHA256", "checksumValue": lock_checksum}]
            if lock_checksum != "NOT_IN_CARGO_LOCK" else []
        )
        write_json(self.output / "beixiaoguo-core-sbom.spdx.json", {
            "spdxVersion": "SPDX-2.3",
            "packages": [{
                "name": name,
                "SPDXID": "SPDXRef-Package-" + name,
                "versionInfo": version,
                "licenseDeclared": spdx_license,
                "checksums": checksums,
                "externalRefs": [{
                    "referenceCategory": "PACKAGE-MANAGER",
                    "referenceType": "purl",
                    "referenceLocator": f"pkg:cargo/{name}@{version}",
                }],
            }],
        })

        with ZipFile(self.output / "THIRD_PARTY_LICENSES_AND_NOTICES.zip", "w", ZIP_DEFLATED) as archive:
            archive.writestr("THIRD_PARTY_LICENSES_AND_NOTICES.md", "synthetic Cargo evidence\n")
            if license_files not in {"", "NOT_FOUND"}:
                for relative in license_files.split(";"):
                    archive.writestr(relative, "synthetic copied LICENSE text\n")

        write_json(self.output / "release-package-metadata.json", {
            "source_sha": CODE_SHA,
            "package_version": TAG,
            "spdx_sbom": "beixiaoguo-core-sbom.spdx.json",
            "cargo_package_count": 1,
            "copied_package_license_files": (
                [] if license_files in {"", "NOT_FOUND"} else license_files.split(";")
            ),
            "unresolved_cargo_items": sorted(set(diagnostics)),
        })

        self._write_manifest()
        disposition = json.loads(self.disposition.read_text(encoding="utf-8"))
        disposition["bundle_manifest_sha256"] = file_sha(self.output / "SHA256SUMS.txt")
        for filename in (
            "cargo-license-inventory.tsv",
            "beixiaoguo-core-sbom.spdx.json",
            "release-package-metadata.json",
            "THIRD_PARTY_LICENSES_AND_NOTICES.zip",
        ):
            disposition["evidence_sha256"][filename] = file_sha(self.output / filename)
        write_json(self.disposition, disposition)

    def _set_unresolved_cargo_inventory(self) -> None:
        self._rewrite_cargo_evidence(
            name="unresolved-cargo",
            version="9.9.9",
            license_declared="NOASSERTION",
            source="registry+https://example.invalid",
            license_files="NOT_FOUND",
            spdx_license="NOASSERTION",
            diagnostics=[
                "unresolved-cargo@9.9.9: declared license missing",
                "unresolved-cargo@9.9.9: no license/notice text copied from resolved source",
            ],
        )



    def _capture_main_authorization(self) -> None:
        MODULE.create_authorization_provenance(
            self.output, CODE_SHA, TAG, self.approval, self.disposition,
            self.rights, self.governance, MAIN_SHA,
            BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            self.authorization_provenance,
        )

    def validate(self, main_sha: str = MAIN_SHA) -> dict:
        return MODULE.validate_release(
            self.output, CODE_SHA, TAG, self.approval, self.disposition,
            self.rights, self.governance, main_sha,
            self.authorization_provenance, BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
        )

    def _rows(self):
        return MODULE.parse_inventory(self.output / "android-component-license-inventory.tsv")

    def _use_independent_disposition(self) -> None:
        approval = self.approval.read_text(encoding="utf-8").replace(
            "status: OWNER_ACCEPTED_UNVERIFIED",
            "status: APPROVED",
            1,
        )
        self.approval.write_text(approval, encoding="utf-8")
        doc = json.loads(self.disposition.read_text(encoding="utf-8"))
        for field in ("decision_owner", "verification_status", "risk_acceptance", "decision_at_utc"):
            doc.pop(field, None)
        doc.update({
            "status": "APPROVED",
            "reviewer": "Independent Reviewer Example",
            "reviewer_role": "INDEPENDENT_LICENSE_REVIEWER",
            "review_scope": "Full exact-SHA Cargo, Gradle, Android, Apple, Rust, toolchain, NOTICE and release asset review.",
            "authorization_evidence": "Independent review record LIC-REVIEW-TEST-001 with supporting records.",
            "reviewed_at_utc": "2026-12-09T00:00:00Z",
            "reviewed_record_keys": [row["review_key"] for row in self._rows()],
            "unresolved_exceptions": [],
            "toolchain_reviews": {
                filename: {
                    "decision": "REVIEWED",
                    "scope": "Exact evidence scope for the release gate.",
                    "rationale": "Reviewer checked the exact evidence file and recorded its distribution scope.",
                    "notice_disposition": "Recorded notice treatment for this reviewed evidence artifact.",
                    "evidence_reference": "LIC-REVIEW-TEST-001",
                }
                for filename in MODULE.TOOLCHAIN_REVIEW_FILES
            },
        })
        for row in self._rows():
            if MODULE.row_is_unresolved(row):
                doc["unresolved_exceptions"].append({
                    "review_key": row["review_key"],
                    "component_type": row["component_type"],
                    "coordinate": row["coordinate"],
                    "version": row["version"],
                    "scope": row["scope"],
                    "distribution_scope": row["distribution_scope"],
                    "decision": "APPROVED_EXCEPTION",
                    "license_basis": "Reviewer recorded the available declared-license evidence and the component's distribution scope.",
                    "notice_disposition": "The component is documented as CI-host-only and not shipped in the runtime SDK package.",
                    "rationale": "The exact component and distribution scope were examined and recorded for this independent test case.",
                    "evidence_reference": "LIC-REVIEW-TEST-001",
                })
        write_json(self.disposition, doc)
        self._capture_main_authorization()

    def test_build_review_main_authorization_publish_same_immutable_artifact(self):
        before = {path.name: file_sha(path) for path in self.output.iterdir() if path.is_file()}
        result = self.validate()
        after = {path.name: file_sha(path) for path in self.output.iterdir() if path.is_file()}
        self.assertEqual(before, after, "publish validation must not mutate or rebuild the reviewed artifact")
        self.assertEqual(result["status"], "OWNER_ACCEPTED_UNVERIFIED_FOR_EXACT_TAG_ONLY")
        self.assertEqual(result["build_run_id"], BUILD_RUN_ID)
        self.assertEqual(result["build_artifact_id"], ARTIFACT_ID)
        self.assertEqual(result["android_inventory_rows"], 2)
        self.assertEqual(result["unresolved_android_rows"], 1)
        self.assertEqual(result["release_assets"], 20)

    def test_owner_governance_waiver_is_required_and_validated(self):
        values = MODULE.check_main_governance_disposition(self.governance)
        self.assertEqual(values["status"], "OWNER_ACCEPTED_UNPROTECTED_MAIN")
        self.assertEqual(values["branch"], "main")
        self.assertEqual(values["protection_required"], "false")

        original = self.governance.read_text(encoding="utf-8")
        for field, replacement in (
            ("status", "APPROVED"),
            ("branch", "release"),
            ("protection_required", "true"),
            ("access_control", "UNKNOWN"),
        ):
            changed = [
                f"{field}: {replacement}" if line.startswith(f"{field}: ") else line
                for line in original.splitlines()
            ]
            self.governance.write_text("\n".join(changed) + "\n", encoding="utf-8")
            with self.subTest(field=field), self.assertRaises(MODULE.ValidationError):
                self.validate()
        self.governance.write_text(original, encoding="utf-8")

    def test_missing_governance_waiver_is_rejected(self):
        self.governance.unlink()
        with self.assertRaises(MODULE.ValidationError):
            self.validate()

    def test_governance_waiver_is_bound_to_captured_provenance(self):
        updated = self.governance.read_text(encoding="utf-8").replace(
            "The maintainer accepts the residual risk",
            "The project maintainer accepts the residual risk",
            1,
        )
        self.governance.write_text(updated, encoding="utf-8")
        with self.assertRaisesRegex(
            MODULE.ValidationError,
            "Captured authorization provenance main_governance_disposition_sha256 drifted",
        ):
            self.validate()

    def test_missing_rights_approval_is_rejected(self):
        self.approval.unlink()
        with self.assertRaises(MODULE.ValidationError):
            self.validate()

    def test_wrong_code_sha_or_tag_is_rejected(self):
        original = self.approval.read_text(encoding="utf-8")
        for field, replacement in (
            ("approved_code_sha", "c" * 40),
            ("approved_tag", "v9.9.9"),
        ):
            changed = [
                f"{field}: {replacement}" if line.startswith(f"{field}: ") else line
                for line in original.splitlines()
            ]
            self.approval.write_text("\n".join(changed) + "\n", encoding="utf-8")
            with self.subTest(field=field), self.assertRaises(MODULE.ValidationError):
                self.validate()
        self.approval.write_text(original, encoding="utf-8")

    def test_placeholder_maintainer_authorization_is_rejected(self):
        text = self.approval.read_text(encoding="utf-8").replace(
            "authorization_evidence: Maintainer decision record OWNER-RISK-ACCEPTANCE-001",
            "authorization_evidence: PENDING RIGHTS APPROVAL",
        )
        self.approval.write_text(text, encoding="utf-8")
        with self.assertRaisesRegex(MODULE.ValidationError, "placeholder/pending"):
            self.validate()

    def test_missing_independent_license_disposition_is_rejected(self):
        self.disposition.unlink()
        with self.assertRaises(MODULE.ValidationError):
            self.validate()

    def test_authorization_source_commit_drift_is_rejected(self):
        with self.assertRaisesRegex(MODULE.ValidationError, "approval_source_sha drifted"):
            self.validate(main_sha="c" * 40)

    def test_approval_file_changed_after_main_snapshot_is_rejected(self):
        self.approval.write_text(
            self.approval.read_text(encoding="utf-8") + "post-capture-change: true\n",
            encoding="utf-8",
        )
        with self.assertRaisesRegex(MODULE.ValidationError, "approval_file_sha256 drifted"):
            self.validate()

    def test_disposition_file_changed_after_main_snapshot_is_rejected(self):
        doc = json.loads(self.disposition.read_text(encoding="utf-8"))
        doc["risk_acceptance"] = "Changed risk acceptance wording that still acknowledges this is not an independent review."
        write_json(self.disposition, doc)
        with self.assertRaisesRegex(MODULE.ValidationError, "license_disposition_file_sha256 drifted"):
            self.validate()

    def test_wrong_bundle_source_or_tag_is_rejected(self):
        path = self.output / "release-package-metadata.json"
        original = json.loads(path.read_text(encoding="utf-8"))
        for field, replacement in (("source_sha", "c" * 40), ("package_version", "v9.9.9")):
            changed = dict(original)
            changed[field] = replacement
            write_json(path, changed)
            with self.subTest(field=field), self.assertRaises(MODULE.ValidationError):
                self.validate()
        write_json(path, original)

    def test_wrong_build_run_or_artifact_identity_is_rejected(self):
        rows = self._rows()
        for kwargs in (
            {"build_run_id": "999999999"},
            {"build_artifact_id": "999999999"},
            {"build_artifact_digest": "sha256:" + "f" * 64},
        ):
            args = (
                self.disposition, self.output, CODE_SHA, TAG, rows,
                kwargs.get("build_run_id", BUILD_RUN_ID),
                kwargs.get("build_artifact_id", ARTIFACT_ID),
                kwargs.get("build_artifact_digest", ARTIFACT_DIGEST),
            )
            with self.subTest(kwargs=kwargs), self.assertRaises(MODULE.ValidationError):
                MODULE.validate_license_disposition(*args)

    def test_wrong_build_event_or_ref_is_rejected(self):
        path = self.output / "release-build-provenance.txt"
        original = path.read_text(encoding="utf-8")
        for field, replacement in (("build_event", "push"), ("build_ref", "refs/heads/feature")):
            lines = [
                f"{field}={replacement}" if line.startswith(f"{field}=") else line
                for line in original.splitlines()
            ]
            path.write_text("\n".join(lines) + "\n", encoding="utf-8")
            with self.subTest(field=field), self.assertRaises(MODULE.ValidationError):
                MODULE.validate_build_provenance(self.output, CODE_SHA, TAG, BUILD_RUN_ID)
        path.write_text(original, encoding="utf-8")

    def test_each_open_external_gate_is_rejected(self):
        original = self.rights.read_text(encoding="utf-8")
        for gate in MODULE.GATES:
            self.rights.write_text(
                original.replace(f"{gate}: CLOSED", f"{gate}: OPEN"),
                encoding="utf-8",
            )
            with self.subTest(gate=gate), self.assertRaises(MODULE.ValidationError):
                self.validate()
        self.rights.write_text(original, encoding="utf-8")

    def test_conflicting_duplicate_gate_status_is_rejected(self):
        original = self.rights.read_text(encoding="utf-8")
        for gate in MODULE.GATES:
            open_inventory = original.replace(f"{gate}: CLOSED", f"{gate}: OPEN", 1)
            self.rights.write_text(
                open_inventory + f"{gate}: CLOSED\n",
                encoding="utf-8",
            )
            with self.subTest(gate=gate), self.assertRaises(MODULE.ValidationError):
                MODULE.check_rights_inventory(self.rights)
        self.rights.write_text(original, encoding="utf-8")

    def test_canonical_closed_rights_status_is_accepted(self):
        original = self.rights.read_text(encoding="utf-8")
        self.assertEqual(MODULE.check_rights_inventory(self.rights), original)

    def test_open_summary_with_closed_gate_rows_is_rejected(self):
        original = self.rights.read_text(encoding="utf-8")
        contradictory = original.replace(
            "Status: **CLOSED / OWNER-ACCEPTED UNVERIFIED**",
            "Status: **OPEN / NOT APPROVED FOR PUBLIC DISTRIBUTION**",
            1,
        )
        self.rights.write_text(contradictory, encoding="utf-8")
        with self.assertRaisesRegex(MODULE.ValidationError, "contradicts"):
            MODULE.check_rights_inventory(self.rights)
        self.rights.write_text(original, encoding="utf-8")

    def test_closed_summary_with_open_gate_is_rejected(self):
        original = self.rights.read_text(encoding="utf-8")
        gate = MODULE.GATES[0]
        self.rights.write_text(
            original.replace(f"{gate}: CLOSED", f"{gate}: OPEN", 1),
            encoding="utf-8",
        )
        with self.assertRaisesRegex(MODULE.ValidationError, "contradicts"):
            MODULE.check_rights_inventory(self.rights)
        self.rights.write_text(original, encoding="utf-8")

    def test_duplicate_maintainer_approval_key_is_rejected(self):
        original = self.approval.read_text(encoding="utf-8")
        self.approval.write_text(original + "status: APPROVED\n", encoding="utf-8")
        with self.assertRaises(MODULE.ValidationError):
            MODULE.validate_main_approval(self.approval, CODE_SHA, TAG, MAIN_SHA)
        self.approval.write_text(original, encoding="utf-8")

    def test_build_artifact_must_belong_to_exact_release_workflow(self):
        run = {
            "id": int(BUILD_RUN_ID),
            "event": "workflow_dispatch",
            "path": MODULE.RELEASE_WORKFLOW_PATH,
            "workflow_id": MODULE.RELEASE_WORKFLOW_ID,
            "status": "completed",
            "conclusion": "success",
            "head_branch": "main",
            "head_sha": CODE_SHA,
        }
        artifacts = {
            "artifacts": [{
                "id": int(ARTIFACT_ID),
                "name": "release-candidate-bundle",
                "expired": False,
                "digest": ARTIFACT_DIGEST,
            }]
        }
        self.assertEqual(
            MODULE.validate_build_run_artifact(
                run, artifacts, CODE_SHA, BUILD_RUN_ID, ARTIFACT_ID
            ),
            ARTIFACT_DIGEST,
        )
        for field, replacement in (
            ("path", ".github/workflows/other.yml"),
            ("workflow_id", MODULE.RELEASE_WORKFLOW_ID + 1),
        ):
            changed = dict(run)
            changed[field] = replacement
            with self.subTest(field=field), self.assertRaises(MODULE.ValidationError):
                MODULE.validate_build_run_artifact(
                    changed, artifacts, CODE_SHA, BUILD_RUN_ID, ARTIFACT_ID
                )

    def test_missing_unresolved_exception_is_rejected(self):
        self._use_independent_disposition()
        doc = json.loads(self.disposition.read_text(encoding="utf-8"))
        doc["unresolved_exceptions"] = []
        write_json(self.disposition, doc)
        with self.assertRaises(MODULE.ValidationError):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_incomplete_reviewed_record_keys_is_rejected(self):
        self._use_independent_disposition()
        doc = json.loads(self.disposition.read_text(encoding="utf-8"))
        doc["reviewed_record_keys"].pop()
        write_json(self.disposition, doc)
        with self.assertRaises(MODULE.ValidationError):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_owner_acceptance_does_not_claim_per_row_review(self):
        doc = json.loads(self.disposition.read_text(encoding="utf-8"))
        self.assertEqual(doc["status"], "OWNER_ACCEPTED_UNVERIFIED")
        self.assertNotIn("reviewed_record_keys", doc)
        self.assertNotIn("unresolved_exceptions", doc)
        self.assertEqual(
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            ),
            doc,
        )

    def test_owner_acceptance_must_remain_unverified(self):
        doc = json.loads(self.disposition.read_text(encoding="utf-8"))
        doc["verification_status"] = "VERIFIED"
        write_json(self.disposition, doc)
        with self.assertRaises(MODULE.ValidationError):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_evidence_hash_mismatch_is_rejected(self):
        doc = json.loads(self.disposition.read_text(encoding="utf-8"))
        filename = next(iter(doc["evidence_sha256"]))
        doc["evidence_sha256"][filename] = "0" * 64
        write_json(self.disposition, doc)
        with self.assertRaises(MODULE.ValidationError):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_bundle_manifest_drift_is_rejected(self):
        (self.output / "beixiaoguo-core-android.aar").write_text("tampered\n", encoding="utf-8")
        with self.assertRaises(MODULE.ValidationError):
            self.validate()

    def test_evidence_file_mutation_is_rejected_even_if_manifest_is_recomputed(self):
        (self.output / "android-component-license-report.md").write_text(
            "tampered report\n", encoding="utf-8"
        )
        self._write_manifest()
        with self.assertRaises(MODULE.ValidationError):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_cargo_unknown_license_metadata_is_reported_as_unresolved(self):
        path = self.output / "cargo-license-inventory.tsv"
        path.write_text(
            "name\tversion\tlicense_declared\tsource\tcargo_lock_sha256\tlicense_files\n"
            "unknown\t1.0\tNOASSERTION\tregistry+https://example.invalid\tNOT_IN_CARGO_LOCK\tNOT_FOUND\n",
            encoding="utf-8",
        )
        unresolved = MODULE.validate_cargo_inventory(path)
        self.assertEqual(len(unresolved), 2)
        self.assertTrue(any("declared license missing" in item for item in unresolved))
        self.assertTrue(any("license/NOTICE text missing" in item for item in unresolved))
    def test_cargo_none_is_unresolved_with_and_without_license_file_path(self):
        path = self.output / "cargo-license-inventory.tsv"
        for license_files in ("NOT_FOUND", "licenses/cargo/none-1.0/LICENSE"):
            with self.subTest(license_files=license_files):
                path.write_text(
                    "name\tversion\tlicense_declared\tsource\tcargo_lock_sha256\tlicense_files\n"
                    f"none-package\t1.0\tNONE\tregistry+https://example.invalid\t{'d' * 64}\t{license_files}\n",
                    encoding="utf-8",
                )
                unresolved = MODULE.validate_cargo_inventory(path)
                self.assertTrue(
                    any("declared license missing or NONE" in item for item in unresolved),
                    unresolved,
                )
                if license_files != "NOT_FOUND":
                    self.assertFalse(any("license/NOTICE text missing" in item for item in unresolved))


    def test_independent_approval_rejects_unresolved_cargo_license_rows(self):
        self._use_independent_disposition()
        self._set_unresolved_cargo_inventory()
        with self.assertRaisesRegex(MODULE.ValidationError, "unresolved Cargo license/NOTICE"):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_independent_approval_rejects_invalid_nonempty_spdx_expression_with_copied_license(self):
        self._use_independent_disposition()
        copied_license = "licenses/cargo/invalid-expression-1.0.0/LICENSE"
        self._rewrite_cargo_evidence(
            name="invalid-expression",
            version="1.0.0",
            license_declared="MIT/Unknown-License",
            source="registry+https://example.invalid",
            license_files=copied_license,
            spdx_license="NOASSERTION",
            diagnostics=[
                "invalid-expression@1.0.0: raw Cargo license expression 'MIT/Unknown-License' cannot be emitted as SPDX 2.3; licenseDeclared set to NOASSERTION"
            ],
        )
        with ZipFile(self.output / "THIRD_PARTY_LICENSES_AND_NOTICES.zip") as archive:
            self.assertIn(copied_license, archive.namelist())
        with self.assertRaisesRegex(MODULE.ValidationError, "unresolved Cargo license/NOTICE"):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_independent_approval_rejects_cargo_none_even_with_copied_license(self):
        self._use_independent_disposition()
        copied_license = "licenses/cargo/none-package-1.0.0/LICENSE"
        self._rewrite_cargo_evidence(
            name="none-package",
            version="1.0.0",
            license_declared="NONE",
            source="registry+https://example.invalid",
            license_files=copied_license,
            spdx_license="NONE",
            diagnostics=[],
        )
        with ZipFile(self.output / "THIRD_PARTY_LICENSES_AND_NOTICES.zip") as archive:
            self.assertIn(copied_license, archive.namelist())
        with self.assertRaisesRegex(MODULE.ValidationError, "unresolved Cargo license/NOTICE"):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_owner_acceptance_keeps_cargo_none_explicitly_unverified(self):
        self._rewrite_cargo_evidence(
            name="none-package",
            version="1.0.0",
            license_declared="NONE",
            source="registry+https://example.invalid",
            license_files="licenses/cargo/none-package-1.0.0/LICENSE",
            spdx_license="NONE",
            diagnostics=[],
        )
        self._capture_main_authorization()
        result = self.validate()
        self.assertEqual(result["status"], "OWNER_ACCEPTED_UNVERIFIED_FOR_EXACT_TAG_ONLY")
        disposition = json.loads(self.disposition.read_text(encoding="utf-8"))
        self.assertEqual(disposition["status"], "OWNER_ACCEPTED_UNVERIFIED")
        self.assertEqual(disposition["verification_status"], "UNVERIFIED")
        self.assertTrue(MODULE.validate_cargo_inventory(self.output / "cargo-license-inventory.tsv"))


    def test_independent_approval_rejects_unresolved_package_metadata_diagnostics(self):
        self._use_independent_disposition()
        self._rewrite_cargo_evidence(
            name="diagnostic-cargo",
            version="1.0.0",
            license_declared="MIT",
            source="registry+https://example.invalid",
            license_files="licenses/cargo/diagnostic-cargo-1.0.0/LICENSE",
            spdx_license="MIT",
            diagnostics=[
                "diagnostic-cargo@1.0.0: license evidence scan was incomplete"
            ],
        )
        with self.assertRaisesRegex(MODULE.ValidationError, "unresolved Cargo license/NOTICE"):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_independent_approval_rejects_missing_local_path_license_text(self):
        self._use_independent_disposition()
        self._rewrite_cargo_evidence(
            name="local-path-cargo",
            version="2.0.0",
            license_declared="MIT",
            source="local-path",
            license_files="NOT_FOUND",
            spdx_license="MIT",
            diagnostics=[
                "local-path-cargo@2.0.0: no license/notice text copied from resolved source"
            ],
        )
        with self.assertRaisesRegex(MODULE.ValidationError, "unresolved Cargo license/NOTICE"):
            MODULE.validate_license_disposition(
                self.disposition, self.output, CODE_SHA, TAG, self._rows(),
                BUILD_RUN_ID, ARTIFACT_ID, ARTIFACT_DIGEST,
            )

    def test_owner_acceptance_keeps_unresolved_cargo_rows_explicitly_unverified(self):
        self._set_unresolved_cargo_inventory()
        self._capture_main_authorization()
        result = self.validate()
        self.assertEqual(result["status"], "OWNER_ACCEPTED_UNVERIFIED_FOR_EXACT_TAG_ONLY")
        self.assertTrue(MODULE.validate_cargo_inventory(self.output / "cargo-license-inventory.tsv"))
        disposition = json.loads(self.disposition.read_text(encoding="utf-8"))
        self.assertEqual(disposition["status"], "OWNER_ACCEPTED_UNVERIFIED")
        self.assertEqual(disposition["verification_status"], "UNVERIFIED")

    def test_checksum_set_or_hash_mismatch_is_rejected(self):
        (self.output / "beixiaoguo-core-android.aar").write_text("tampered\n", encoding="utf-8")
        with self.assertRaises(MODULE.ValidationError):
            MODULE.validate_checksums(self.output)


    def test_real_collector_inventory_is_accepted_by_release_validator(self):
        cache = self.root / "synthetic-gradle-cache"
        module_dir = cache / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
        module_dir.mkdir(parents=True)
        (module_dir / "demo-lib-1.2.3.pom").write_text(
            '<project><modelVersion>4.0.0</modelVersion>'
            '<groupId>org.example</groupId><artifactId>demo-lib</artifactId>'
            '<version>1.2.3</version><licenses><license><name>MIT</name></license>'
            '</licenses></project>',
            encoding="utf-8",
        )
        with ZipFile(module_dir / "demo-lib-1.2.3.jar", "w", ZIP_DEFLATED) as archive:
            archive.writestr("META-INF/LICENSE", "Synthetic MIT license evidence\n")

        sdk = self.root / "synthetic-android-sdk"
        (sdk / "licenses").mkdir(parents=True)
        (sdk / "licenses" / "android-sdk-license").write_text(
            "synthetic accepted-license hash\n", encoding="utf-8"
        )
        package_paths = (
            ("platform-tools/package.xml", "platform-tools"),
            ("platforms/android-35/package.xml", "platforms;android-35"),
            ("build-tools/35.0.0/package.xml", "build-tools;35.0.0"),
            ("ndk/27.2.12479018/package.xml", "ndk;27.2.12479018"),
            ("cmake/3.22.1/package.xml", "cmake;3.22.1"),
        )
        for relative, sdk_path in package_paths:
            package_xml = sdk / relative
            package_xml.parent.mkdir(parents=True, exist_ok=True)
            package_xml.write_text(
                f'<repository><localPackage path="{sdk_path}"><type-details>'
                '<revision><major>1</major><minor>2</minor><micro>3</micro></revision>'
                '</type-details><uses-license ref="android-sdk-license"/></localPackage></repository>',
                encoding="utf-8",
            )

        reports = {}
        report_text = {
            "build.txt": "classpath\n+--- org.example:demo-lib:1.2.3\n",
            "runtime.txt": "releaseRuntimeClasspath\n\\--- org.example:demo-lib:1.2.3\n",
            "test.txt": "debugAndroidTestRuntimeClasspath\n\\--- org.example:demo-lib:1.2.3 (c)\n",
            "tools.txt": (
                f"source_sha={CODE_SHA}\n"
                "rustc 1.87.0\ncargo 1.87.0\n"
                'openjdk version "17.0.12"\nGradle 8.9\ncmake version 3.22.1\n'
                "ANDROID_NDK_VERSION=27.2.12479018\n"
                "ANDROID_PLATFORM=android-35\nANDROID_BUILD_TOOLS=35.0.0\n"
                "ANDROID_CMAKE=3.22.1\n"
            ),
        }
        for filename, content in report_text.items():
            path = self.root / filename
            path.write_text(content, encoding="utf-8")
            reports[filename] = path

        summary = GRADLE_MODULE.collect(
            cache,
            sdk,
            reports["build.txt"],
            reports["runtime.txt"],
            reports["test.txt"],
            reports["tools.txt"],
            self.output,
        )
        inventory_path = self.output / "android-component-license-inventory.tsv"
        rows = MODULE.parse_inventory(inventory_path)
        self.assertEqual(summary["source_sha"], CODE_SHA)
        self.assertGreater(len(rows), 5)
        for row in rows:
            self.assertEqual(row["review_key"], MODULE.record_key(row))

        # Evidence-only changes do not alter the stable component key.
        first = rows[0]
        changed_evidence = dict(first)
        changed_evidence["source_evidence"] += ";synthetic-evidence-only-change"
        self.assertEqual(MODULE.record_key(first), MODULE.record_key(changed_evidence))

        self._write_manifest()
        disposition = json.loads(self.disposition.read_text(encoding="utf-8"))
        unresolved = [row for row in rows if MODULE.row_is_unresolved(row)]
        disposition["bundle_manifest_sha256"] = file_sha(self.output / "SHA256SUMS.txt")
        disposition["evidence_sha256"] = {
            filename: file_sha(self.output / filename)
            for filename in MODULE.EVIDENCE_FILES
        }
        disposition["reviewed_record_keys"] = [row["review_key"] for row in rows]
        disposition["unresolved_exceptions"] = [
            {
                "review_key": row["review_key"],
                "component_type": row["component_type"],
                "coordinate": row["coordinate"],
                "version": row["version"],
                "scope": row["scope"],
                "distribution_scope": row["distribution_scope"],
                "decision": "APPROVED_EXCEPTION",
                "license_basis": "The exact synthetic row is independently reviewed for this bounded test.",
                "notice_disposition": "The synthetic package includes a representative notice-disposition entry for schema validation.",
                "rationale": "This fixture validates schema agreement only and grants no publication permission.",
                "evidence_reference": "LIC-TEST-INTEGRATION-001",
            }
            for row in unresolved
        ]
        write_json(self.disposition, disposition)
        validated = MODULE.validate_license_disposition(
            self.disposition,
            self.output,
            CODE_SHA,
            TAG,
            rows,
            BUILD_RUN_ID,
            ARTIFACT_ID,
            ARTIFACT_DIGEST,
        )
        self.assertEqual(len(validated["reviewed_record_keys"]), len(rows))

        # source_evidence remains separately bound by the complete inventory SHA-256.
        with inventory_path.open(newline="", encoding="utf-8") as handle:
            updated_rows = list(csv.DictReader(handle, delimiter="\t"))
            fieldnames = list(updated_rows[0])
        updated_rows[0]["source_evidence"] += ";tampered-after-independent-review"
        with inventory_path.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.DictWriter(handle, fieldnames=fieldnames, delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(updated_rows)
        reparsed = MODULE.parse_inventory(inventory_path)
        self.assertEqual(reparsed[0]["review_key"], rows[0]["review_key"])
        with self.assertRaisesRegex(
            MODULE.ValidationError,
            "evidence hash mismatch: android-component-license-inventory.tsv",
        ):
            MODULE.validate_license_disposition(
                self.disposition,
                self.output,
                CODE_SHA,
                TAG,
                reparsed,
                BUILD_RUN_ID,
                ARTIFACT_ID,
                ARTIFACT_DIGEST,
            )



if __name__ == "__main__":
    unittest.main(verbosity=2)
