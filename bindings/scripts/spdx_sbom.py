#!/usr/bin/env python3
"""SPDX 2.3 license-expression parser and release SBOM contract validator."""
from __future__ import annotations
import json
import re
import sys
import tempfile
from pathlib import Path
from typing import Any

_IDENTIFIER = re.compile(r"[A-Za-z0-9][A-Za-z0-9.:-]*")
_LEGACY_ALIASES = {"MIT/Apache-2.0": "MIT OR Apache-2.0", "Apache-2.0/MIT": "Apache-2.0 OR MIT"}
_SPECIAL = {"NONE", "NOASSERTION"}
_OPERATORS = {"AND", "OR", "WITH"}

class SpdxValidationError(ValueError):
    pass

class _ExpressionParser:
    def __init__(self, expression: str):
        self.tokens = self._tokenize(expression)
        self.position = 0

    @staticmethod
    def _tokenize(expression: str) -> list[str]:
        tokens: list[str] = []
        position = 0
        while position < len(expression):
            if expression[position].isspace():
                position += 1
                continue
            if expression[position] in "()+":
                tokens.append(expression[position])
                position += 1
                continue
            match = _IDENTIFIER.match(expression, position)
            if match is None:
                raise SpdxValidationError(f"invalid SPDX license-expression character at offset {position}")
            tokens.append(match.group(0))
            position = match.end()
        if not tokens:
            raise SpdxValidationError("SPDX license expression is empty")
        return tokens

    def _peek(self) -> str | None:
        return self.tokens[self.position] if self.position < len(self.tokens) else None

    def _take(self) -> str:
        token = self._peek()
        if token is None:
            raise SpdxValidationError("unexpected end of SPDX license expression")
        self.position += 1
        return token

    def parse(self) -> None:
        self._parse_or()
        if self._peek() is not None:
            raise SpdxValidationError(f"unexpected SPDX token: {self._peek()}")

    def _parse_or(self) -> str:
        kind = self._parse_and()
        while self._peek() == "OR":
            if kind == "special":
                raise SpdxValidationError("NONE/NOASSERTION cannot be combined with OR")
            self._take()
            right = self._parse_and()
            if right == "special":
                raise SpdxValidationError("NONE/NOASSERTION cannot be combined with OR")
            kind = "compound"
        return kind

    def _parse_and(self) -> str:
        kind = self._parse_with()
        while self._peek() == "AND":
            if kind == "special":
                raise SpdxValidationError("NONE/NOASSERTION cannot be combined with AND")
            self._take()
            right = self._parse_with()
            if right == "special":
                raise SpdxValidationError("NONE/NOASSERTION cannot be combined with AND")
            kind = "compound"
        return kind

    def _parse_with(self) -> str:
        grouped = False
        plus_suffix = False
        if self._peek() == "(":
            self._take()
            kind = self._parse_or()
            if self._take() != ")":
                raise SpdxValidationError("unbalanced SPDX expression parentheses")
            # SPDX parentheses group a compound expression, not a single atom
            # or the special NONE/NOASSERTION values. Preserve node kind so an
            # outer AND/OR cannot hide a special value behind a group.
            if kind != "compound":
                raise SpdxValidationError("SPDX parentheses must enclose a compound license expression")
            grouped = True
        else:
            identifier = self._take()
            if identifier in _OPERATORS or identifier in {")", "+", "("}:
                raise SpdxValidationError(f"expected SPDX license identifier, found {identifier}")
            kind = "special" if identifier in _SPECIAL else "atomic"
            if self._peek() == "+":
                if kind == "special":
                    raise SpdxValidationError("NONE/NOASSERTION cannot use the plus suffix")
                if identifier.startswith(("LicenseRef-", "DocumentRef-")):
                    raise SpdxValidationError("SPDX reference identifiers cannot use the plus suffix")
                self._take()
                plus_suffix = True
        if self._peek() == "WITH":
            if grouped or kind != "atomic" or plus_suffix:
                raise SpdxValidationError("SPDX WITH must follow one ungrouped license identifier without a plus suffix")
            self._take()
            exception = self._take()
            if exception in _OPERATORS or exception in _SPECIAL or exception in {")", "+", "("}:
                raise SpdxValidationError("SPDX WITH requires one exception identifier")
            if self._peek() == "+":
                raise SpdxValidationError("SPDX exception identifiers cannot use the plus suffix")
        return kind

_LOCAL_LICENSE_REF = re.compile(r"LicenseRef-[A-Za-z0-9.-]+")
_EXTERNAL_LICENSE_REF = re.compile(r"DocumentRef-[A-Za-z0-9.-]+:LicenseRef-[A-Za-z0-9.-]+")


def _get_spdx_licensing():
    try:
        from license_expression import get_spdx_licensing
    except ImportError as error:
        raise SpdxValidationError(
            "pinned SPDX identifier data is unavailable; install bindings/scripts/requirements-spdx-validation.txt"
        ) from error
    return get_spdx_licensing()


def validate_spdx_license_expression(expression: str) -> None:
    if not isinstance(expression, str):
        raise SpdxValidationError("SPDX license expression must be a string")
    parser = _ExpressionParser(expression)
    parser.parse()
    if len(parser.tokens) == 1 and parser.tokens[0] in _SPECIAL:
        return

    licensing = _get_spdx_licensing()
    expect_exception = False
    for token in parser.tokens:
        if token in {"(", ")", "+"}:
            continue
        if token == "WITH":
            expect_exception = True
            continue
        if token in {"AND", "OR"}:
            expect_exception = False
            continue
        if token in _SPECIAL:
            continue

        if expect_exception:
            try:
                licensing.parse(f"MIT WITH {token}", validate=True, strict=True)
            except Exception as error:
                raise SpdxValidationError(
                    f"unknown or invalid SPDX license exception {token!r}: {error}"
                ) from error
            expect_exception = False
            continue

        if token.startswith("LicenseRef-"):
            if _LOCAL_LICENSE_REF.fullmatch(token):
                continue
            raise SpdxValidationError(f"malformed SPDX LicenseRef identifier: {token!r}")
        if token.startswith("DocumentRef-") or ":" in token:
            if _EXTERNAL_LICENSE_REF.fullmatch(token):
                continue
            raise SpdxValidationError(f"malformed SPDX DocumentRef/LicenseRef identifier: {token!r}")

        try:
            licensing.parse(token, validate=True, strict=True)
        except Exception as error:
            raise SpdxValidationError(
                f"unknown or invalid SPDX license identifier {token!r}: {error}"
            ) from error
    if expect_exception:
        raise SpdxValidationError("SPDX WITH must be followed by an exception identifier")

def normalize_spdx_license_expression(raw_value: str) -> tuple[str, str | None]:
    raw = (raw_value or "").strip()
    candidate = _LEGACY_ALIASES.get(raw, raw or "NOASSERTION")
    try:
        validate_spdx_license_expression(candidate)
    except SpdxValidationError as error:
        return "NOASSERTION", str(error)
    return candidate, None

def spdx_download_location_for_cargo_source(source: str | None) -> str:
    """Return a truthful SPDX downloadLocation for Cargo source metadata.

    Cargo source identifiers such as registry+https://... and
    git+https://...#... identify a registry/index or VCS source; they are
    not package-specific download URLs. Since this metadata does not assert a
    verified package artifact URL, emit SPDX's explicit NOASSERTION value.
    The exact Cargo source remains in cargo-license-inventory.tsv.
    """
    if source is not None and not isinstance(source, str):
        raise SpdxValidationError("Cargo package source must be a string or null")
    return "NOASSERTION"


def validate_spdx_document(document: Any) -> None:
    if not isinstance(document, dict):
        raise SpdxValidationError("SPDX document root must be an object")
    required = ("spdxVersion", "dataLicense", "SPDXID", "name", "documentNamespace", "creationInfo", "packages", "relationships")
    missing = [key for key in required if key not in document]
    if missing:
        raise SpdxValidationError("SPDX document missing fields: " + ", ".join(missing))
    if document["spdxVersion"] != "SPDX-2.3" or document["dataLicense"] != "CC0-1.0":
        raise SpdxValidationError("SPDX document must use SPDX-2.3 and CC0-1.0")
    if document["SPDXID"] != "SPDXRef-DOCUMENT":
        raise SpdxValidationError("SPDX document SPDXID must be SPDXRef-DOCUMENT")
    if not isinstance(document["documentNamespace"], str) or not document["documentNamespace"].startswith("https://"):
        raise SpdxValidationError("SPDX documentNamespace must be an HTTPS URI")
    creation = document["creationInfo"]
    if not isinstance(creation, dict) or not isinstance(creation.get("creators"), list) or not creation["creators"]:
        raise SpdxValidationError("SPDX creationInfo must contain a non-empty creators array")
    if not isinstance(creation.get("created"), str) or not creation["created"].endswith("Z"):
        raise SpdxValidationError("SPDX creationInfo.created must be a UTC timestamp ending in Z")
    packages = document["packages"]
    if not isinstance(packages, list) or not packages:
        raise SpdxValidationError("SPDX packages must be a non-empty array")
    seen_ids: set[str] = set()
    for package in packages:
        if not isinstance(package, dict):
            raise SpdxValidationError("each SPDX package must be an object")
        package_required = ("name", "SPDXID", "versionInfo", "downloadLocation", "filesAnalyzed", "licenseConcluded", "licenseDeclared", "copyrightText")
        missing_package = [key for key in package_required if key not in package]
        if missing_package:
            raise SpdxValidationError("SPDX package missing fields: " + ", ".join(missing_package))
        package_id = package["SPDXID"]
        if not isinstance(package_id, str) or not package_id.startswith("SPDXRef-"):
            raise SpdxValidationError("SPDX package SPDXID must start with SPDXRef-")
        if package_id in seen_ids:
            raise SpdxValidationError(f"duplicate SPDX package identifier: {package_id}")
        seen_ids.add(package_id)
        if not isinstance(package["filesAnalyzed"], bool):
            raise SpdxValidationError(f"filesAnalyzed must be boolean for {package_id}")
        validate_spdx_license_expression(package["licenseDeclared"])
        validate_spdx_license_expression(package["licenseConcluded"])
        for checksum in package.get("checksums", []):
            if not isinstance(checksum, dict) or checksum.get("algorithm") != "SHA256" or re.fullmatch(r"[0-9a-f]{64}", str(checksum.get("checksumValue", ""))) is None:
                raise SpdxValidationError(f"invalid SPDX SHA256 checksum for {package_id}")
    relationships = document["relationships"]
    if not isinstance(relationships, list):
        raise SpdxValidationError("SPDX relationships must be an array")
    for relationship in relationships:
        if not isinstance(relationship, dict):
            raise SpdxValidationError("each SPDX relationship must be an object")
        if relationship.get("spdxElementId") != "SPDXRef-DOCUMENT" or relationship.get("relationshipType") != "DESCRIBES":
            raise SpdxValidationError("SPDX document relationships must describe packages from SPDXRef-DOCUMENT")
        if relationship.get("relatedSpdxElement") not in seen_ids:
            raise SpdxValidationError("SPDX relationship references an unknown package SPDXID")
    _validate_with_pinned_spdx_tools(document)


def _validate_with_pinned_spdx_tools(document: dict[str, Any]) -> None:
    """Run the maintained SPDX 2.3 parser and complete document validator."""
    try:
        from spdx_tools.spdx.parser.parse_anything import parse_file
        from spdx_tools.spdx.validation.document_validator import validate_full_spdx_document
    except ImportError as error:
        raise SpdxValidationError(
            "pinned SPDX 2.3 document validator is unavailable; install bindings/scripts/requirements-spdx-validation.txt"
        ) from error

    try:
        with tempfile.TemporaryDirectory(prefix="bxg-spdx-validation-") as temp_dir:
            temp_path = Path(temp_dir) / "candidate.spdx.json"
            temp_path.write_text(json.dumps(document, ensure_ascii=False), encoding="utf-8")
            parsed_document = parse_file(str(temp_path))
            messages = validate_full_spdx_document(parsed_document)
    except Exception as error:
        raise SpdxValidationError(f"official SPDX 2.3 parser/validator failed closed: {error}") from error

    if messages:
        details = []
        for message in messages[:20]:
            details.append(str(getattr(message, "validation_message", message)))
        raise SpdxValidationError("official SPDX 2.3 validation failed: " + " | ".join(details))


def validate_spdx_file(path: Path) -> None:
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise SpdxValidationError(f"cannot read SPDX JSON document: {error}") from error
    validate_spdx_document(document)

def main() -> int:
    if len(sys.argv) != 2:
        print("usage: spdx_sbom.py <spdx-2.3-json>", file=sys.stderr)
        return 2
    try:
        validate_spdx_file(Path(sys.argv[1]))
    except SpdxValidationError as error:
        print(f"SPDX SBOM validation failed: {error}", file=sys.stderr)
        return 1
    print(f"Validated SPDX-2.3 SBOM: {sys.argv[1]}")
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
