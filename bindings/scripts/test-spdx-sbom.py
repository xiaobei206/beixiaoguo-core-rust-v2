#!/usr/bin/env python3
"""Regression tests for the pinned SPDX 2.3 expression and document validator."""
from __future__ import annotations

import json
import sys
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))

from spdx_sbom import (  # noqa: E402
    SpdxValidationError,
    normalize_spdx_license_expression,
    spdx_download_location_for_cargo_source,
    validate_spdx_document,
    validate_spdx_license_expression,
)


def minimal_document(license_declared: str = "MIT") -> dict:
    return {
        "spdxVersion": "SPDX-2.3",
        "dataLicense": "CC0-1.0",
        "SPDXID": "SPDXRef-DOCUMENT",
        "name": "synthetic-spdx-validation-fixture",
        "documentNamespace": "https://example.invalid/spdx/synthetic-validation",
        "creationInfo": {
            "creators": ["Tool: synthetic-spdx-validation-test"],
            "created": "2026-12-08T00:00:00Z",
        },
        "packages": [
            {
                "name": "synthetic-package",
                "SPDXID": "SPDXRef-Package",
                "versionInfo": "1.0.0",
                "downloadLocation": "NOASSERTION",
                "filesAnalyzed": False,
                "licenseConcluded": "NOASSERTION",
                "licenseDeclared": license_declared,
                "copyrightText": "NOASSERTION",
                "checksums": [
                    {"algorithm": "SHA256", "checksumValue": "a" * 64}
                ],
            }
        ],
        "relationships": [
            {
                "spdxElementId": "SPDXRef-DOCUMENT",
                "relationshipType": "DESCRIBES",
                "relatedSpdxElement": "SPDXRef-Package",
            }
        ],
    }


def must_reject_expression(expression: str) -> None:
    try:
        validate_spdx_license_expression(expression)
    except SpdxValidationError:
        return
    raise AssertionError(f"invalid SPDX expression unexpectedly accepted: {expression!r}")


def must_reject_document(document: dict) -> None:
    try:
        validate_spdx_document(document)
    except SpdxValidationError:
        return
    raise AssertionError("invalid SPDX document unexpectedly accepted")


def main() -> None:
    valid_expressions = (
        "MIT",
        "MIT OR Apache-2.0",
        "MIT AND (Apache-2.0 OR BSD-3-Clause)",
        "GPL-2.0-only WITH Classpath-exception-2.0",
        "LicenseRef-Custom-License.1",
        "DocumentRef-upstream:LicenseRef-Example",
        "NOASSERTION",
        "NONE",
    )
    for expression in valid_expressions:
        validate_spdx_license_expression(expression)

    invalid_expressions = (
        "(NOASSERTION) OR MIT",
        "(NONE) AND MIT",
        "MIT OR (NOASSERTION)",
        "MIT AND NONE",
        "(MIT) WITH Classpath-exception-2.0",
        "(MIT)",
        "MIT+ WITH Classpath-exception-2.0",
        "LicenseRef-Custom+",
        "BespokeFakeLicenseId",
        "MIT WITH Bespoke-Fake-Exception",
        "LicenseRef-Has_Underscore",
        "LicenseRef-",
        "DocumentRef_bad:LicenseRef-example",
        "DocumentRef-upstream:LicenseRef-bad_ref",
        "MIT OR (",
    )
    for expression in invalid_expressions:
        must_reject_expression(expression)

    normalized, diagnostic = normalize_spdx_license_expression("BespokeFakeLicenseId")
    assert normalized == "NOASSERTION", normalized
    assert diagnostic, "unknown license identifiers must create an unresolved diagnostic"

    alias, alias_diagnostic = normalize_spdx_license_expression("MIT/Apache-2.0")
    assert alias == "MIT OR Apache-2.0", alias
    assert alias_diagnostic is None, alias_diagnostic

    # Cargo source locators are not package artifact download URLs. Keep the
    # provenance in the Cargo inventory and use SPDX's explicit unknown value.
    assert spdx_download_location_for_cargo_source(
        "registry+https://github.com/rust-lang/crates.io-index"
    ) == "NOASSERTION"
    assert spdx_download_location_for_cargo_source(
        "git+https://example.invalid/repo#0123456789abcdef"
    ) == "NOASSERTION"
    assert spdx_download_location_for_cargo_source(None) == "NOASSERTION"
    invalid_download_location_document = minimal_document()
    invalid_download_location_document["packages"][0]["downloadLocation"] = (
        "registry+https://github.com/rust-lang/crates.io-index"
    )
    must_reject_document(invalid_download_location_document)

    local_ref_document = minimal_document("LicenseRef-Community-Notice")
    local_ref_document["hasExtractedLicensingInfos"] = [
        {
            "licenseId": "LicenseRef-Community-Notice",
            "extractedText": "Synthetic test license text; no external rights asserted.",
        }
    ]
    validate_spdx_document(local_ref_document)

    external_ref_document = minimal_document("DocumentRef-upstream:LicenseRef-Example")
    external_ref_document["externalDocumentRefs"] = [
        {
            "externalDocumentId": "DocumentRef-upstream",
            "spdxDocument": "https://example.invalid/upstream.spdx.json",
            "checksum": {"algorithm": "SHA256", "checksumValue": "b" * 64},
        }
    ]
    validate_spdx_document(external_ref_document)

    missing_external_ref_document = minimal_document("DocumentRef-missing:LicenseRef-Example")
    must_reject_document(missing_external_ref_document)

    unknown_license_document = minimal_document("BespokeFakeLicenseId")
    must_reject_document(unknown_license_document)

    # Keep fixtures deterministic and JSON-serializable for diagnostics.
    json.dumps(local_ref_document, sort_keys=True)
    print("SPDX expression and complete SPDX-2.3 document validation tests passed")


if __name__ == "__main__":
    main()
