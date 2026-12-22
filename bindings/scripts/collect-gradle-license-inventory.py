#!/usr/bin/env python3
"""Collect a machine-generated Android/Gradle dependency-license evidence inventory.

This is an evidence generator, not a legal approval. It records unresolved metadata/text
as OPEN and never promotes source-rights, license, or NOTICE gates to CLOSED.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import lzma
import os
import re
import zlib
import errno
import struct
import stat as stat_module
import xml.etree.ElementTree as ET
from pathlib import Path, PurePosixPath
from typing import BinaryIO
from zipfile import BadZipFile, ZIP_DEFLATED, ZipFile, ZipInfo

from bounded_scan import (
    bounded_sorted_scandir,
    safe_portable_relative_path,
)


COORD_RE = re.compile(
    r"(?P<group>[A-Za-z0-9_.-]+):(?P<artifact>[A-Za-z0-9_.-]+):"
    r"(?P<version>\{[^}]+\}|[^\s()]+)(?:\s+->\s+(?P<selected>\{[^}]+\}|[^\s()]+))?"
)
MAX_LICENSE_FILE_BYTES = 512 * 1024
MAX_COMPONENT_LICENSE_BYTES = 2 * 1024 * 1024
MAX_LICENSE_FILES_PER_COMPONENT = 24
MAX_LICENSE_OMISSION_SAMPLES = 16
MAX_COMPRESSED_ARCHIVE_BYTES = 128 * 1024 * 1024
MAX_COMPONENT_COMPRESSED_ARCHIVE_BYTES = 512 * 1024 * 1024
MAX_ZIP_MEMBERS_PER_COMPONENT = 4096
MAX_ARCHIVE_FILES_PER_COMPONENT = 256
MAX_CACHE_ENTRIES_PER_COMPONENT = 16384
MAX_POM_SCAN_ENTRIES_PER_COMPONENT = 16384
MAX_POM_SCAN_DEPTH_PER_COMPONENT = 32
MAX_POM_FILES_PER_COMPONENT = 256
MAX_POM_FILE_BYTES = 1024 * 1024
MAX_ZIP_MEMBER_READ_CHUNK_BYTES = 64 * 1024
_ZIP_EOCD_SIGNATURE = b"PK\x05\x06"
_ZIP_CENTRAL_DIRECTORY_SIGNATURE = b"PK\x01\x02"
_ZIP64_EOCD_LOCATOR_SIGNATURE = b"PK\x06\x07"
_ZIP64_EOCD_SIGNATURE = b"PK\x06\x06"
_ZIP_EOCD_RECORD = struct.Struct("<4s4H2LH")
_ZIP64_EOCD_LOCATOR_RECORD = struct.Struct("<4sLQL")
_ZIP64_EOCD_RECORD = struct.Struct("<4sQ2H2L4Q")
SDK_PACKAGES = (
    "platform-tools/package.xml",
    "platforms/android-35/package.xml",
    "build-tools/35.0.0/package.xml",
    "ndk/27.2.12479018/package.xml",
    "cmake/3.22.1/package.xml",
)


def local_tag(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def child_text(element: ET.Element, wanted: str) -> str:
    for node in element.iter():
        if node is not element and local_tag(node.tag) == wanted:
            value = (node.text or "").strip()
            if value:
                return value
    return ""


def parse_report(
    path: Path,
    scope: str,
    components: dict[str, dict],
    unresolved: list[str] | None = None,
) -> str:
    report_hash = sha256_file(path)
    for line_number, line in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
        for match in COORD_RE.finditer(line):
            group = match.group("group")
            artifact = match.group("artifact")
            requested = match.group("version")
            selected = match.group("selected")
            if requested.startswith("{") and requested.endswith("}"):
                if not selected or selected.startswith("{"):
                    if unresolved is not None:
                        unresolved.append(
                            f"{group}:{artifact}: unresolved Gradle rich version constraint {requested} "
                            f"at {path.name}:L{line_number}; omitted from resolved component inventory"
                        )
                    continue
                version = selected
            else:
                version = selected or requested
            if version.startswith("{") or "}" in version:
                if unresolved is not None:
                    unresolved.append(
                        f"{group}:{artifact}: malformed Gradle selected version {version!r} "
                        f"at {path.name}:L{line_number}; omitted from resolved component inventory"
                    )
                continue
            coordinate = f"{group}:{artifact}:{version}"
            entry = components.setdefault(
                coordinate,
                {"group": group, "artifact": artifact, "version": version, "scopes": set(), "evidence": set()},
            )
            entry["scopes"].add(scope)
            entry["evidence"].add(f"{path.name}:L{line_number}")
    return report_hash




def open_coordinate_cache_directory(
    cache_root: Path, group: str, artifact: str, version: str
) -> tuple[int | None, str | None]:
    """Open the Maven coordinate beneath the configured root without following links.

    The configured cache root is canonicalized once (it may itself be a configured
    symlink). Every path component beneath that root is then opened relative to a
    live directory descriptor with O_NOFOLLOW | O_DIRECTORY.
    """
    if (
        not hasattr(os, "O_NOFOLLOW")
        or not hasattr(os, "O_DIRECTORY")
        or os.open not in getattr(os, "supports_dir_fd", set())
        or os.stat not in getattr(os, "supports_dir_fd", set())
    ):
        return None, "safe no-follow directory traversal is unavailable on this platform"

    directory_flags = (
        os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
    )
    current_fd: int | None = None
    try:
        try:
            resolved_root = cache_root.resolve(strict=True)
        except FileNotFoundError:
            return None, "CACHE_DIRECTORY_NOT_FOUND"
        except OSError as exc:
            return None, f"cache root could not be resolved safely ({type(exc).__name__})"

        current_fd = os.open(resolved_root.anchor, directory_flags)
        for component in resolved_root.parts[1:]:
            next_fd = os.open(component, directory_flags, dir_fd=current_fd)
            os.close(current_fd)
            current_fd = next_fd

        for label, component in (
            ("group", group),
            ("artifact", artifact),
            ("version", version),
        ):
            safe_component_path = safe_portable_relative_path(component)
            if safe_component_path is None or len(safe_component_path.parts) != 1:
                return None, f"invalid Gradle cache {label} coordinate component omitted"
            try:
                component_stat = os.stat(
                    component, dir_fd=current_fd, follow_symlinks=False
                )
            except FileNotFoundError:
                return None, "CACHE_DIRECTORY_NOT_FOUND"
            except OSError as exc:
                return None, (
                    f"Gradle cache {label} coordinate component could not be inspected "
                    f"safely ({type(exc).__name__})"
                )
            if stat_module.S_ISLNK(component_stat.st_mode):
                return None, (
                    f"Gradle cache coordinate symlink omitted: {label} component {component}"
                )
            if not stat_module.S_ISDIR(component_stat.st_mode):
                return None, f"Gradle cache {label} coordinate component is not a directory"
            try:
                next_fd = os.open(component, directory_flags, dir_fd=current_fd)
            except OSError as exc:
                if exc.errno == errno.ELOOP:
                    detail = f"Gradle cache coordinate symlink omitted: {label} component {component}"
                else:
                    detail = (
                        f"Gradle cache {label} coordinate component could not be opened "
                        f"safely ({type(exc).__name__})"
                    )
                return None, detail
            opened_stat = os.fstat(next_fd)
            if not stat_module.S_ISDIR(opened_stat.st_mode):
                os.close(next_fd)
                return None, f"Gradle cache {label} coordinate component is not a directory"
            os.close(current_fd)
            current_fd = next_fd

        result_fd = current_fd
        current_fd = None
        return result_fd, None
    except OSError as exc:
        return None, f"Gradle cache root could not be traversed safely ({type(exc).__name__})"
    finally:
        if current_fd is not None:
            os.close(current_fd)


def directory_fd_path(directory_fd: int) -> Path | None:
    """Return a path anchored to an already-open directory FD on Linux or macOS."""
    for descriptor_root in (Path("/proc/self/fd"), Path("/dev/fd")):
        candidate = descriptor_root / str(directory_fd)
        try:
            if candidate.is_dir():
                return candidate
        except OSError:
            continue
    return None


def open_regular_file_beneath(
    directory_fd: int,
    relative_parts: tuple[str, ...] | list[str],
    max_file_bytes: int = MAX_POM_FILE_BYTES,
):
    """Open a bounded regular file relative to a trusted directory FD, rejecting links."""
    if not relative_parts:
        return None, "empty relative cache file path"
    if (
        not hasattr(os, "O_NOFOLLOW")
        or not hasattr(os, "O_DIRECTORY")
        or not hasattr(os, "O_NONBLOCK")
        or os.open not in getattr(os, "supports_dir_fd", set())
        or os.stat not in getattr(os, "supports_dir_fd", set())
    ):
        return None, "safe no-follow/nonblocking file traversal is unavailable on this platform"

    directory_flags = (
        os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
    )
    file_flags = (
        os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | getattr(os, "O_CLOEXEC", 0)
    )
    current_fd = os.dup(directory_fd)
    file_fd = None
    try:
        for component in relative_parts[:-1]:
            if safe_portable_relative_path(component) is None or "/" in component or "\\" in component:
                return None, "unsafe parent path component omitted"
            next_fd = None
            try:
                component_stat = os.stat(
                    component, dir_fd=current_fd, follow_symlinks=False
                )
                if stat_module.S_ISLNK(component_stat.st_mode) or not stat_module.S_ISDIR(component_stat.st_mode):
                    return None, f"symlink/non-directory parent component omitted: {component}"
                next_fd = os.open(component, directory_flags, dir_fd=current_fd)
                opened_directory_stat = os.fstat(next_fd)
                if not stat_module.S_ISDIR(opened_directory_stat.st_mode):
                    os.close(next_fd)
                    next_fd = None
                    return None, f"non-directory parent component omitted: {component}"
            except OSError as exc:
                if next_fd is not None:
                    os.close(next_fd)
                return None, f"parent directory could not be opened without following links ({type(exc).__name__})"
            os.close(current_fd)
            current_fd = next_fd

        leaf = relative_parts[-1]
        if safe_portable_relative_path(leaf) is None or "/" in leaf or "\\" in leaf:
            return None, "unsafe cache file name omitted"
        try:
            file_fd = os.open(leaf, file_flags, dir_fd=current_fd)
            opened_stat = os.fstat(file_fd)
        except OSError as exc:
            return None, f"cache file could not be opened/inspected safely ({type(exc).__name__})"
        if not stat_module.S_ISREG(opened_stat.st_mode):
            return None, f"non-regular cache file omitted: {leaf}"
        if opened_stat.st_size > max_file_bytes:
            return None, (
                f"regular file size cap {max_file_bytes} bytes exceeded: "
                f"observed {opened_stat.st_size} bytes"
            )
        handle = os.fdopen(file_fd, "rb")
        file_fd = None
        return handle, None
    finally:
        if file_fd is not None:
            os.close(file_fd)
        os.close(current_fd)


def sha256_open_file_and_rewind(handle) -> str:
    digest = hashlib.sha256()
    handle.seek(0)
    for chunk in iter(lambda: handle.read(1024 * 1024), b""):
        digest.update(chunk)
    handle.seek(0)
    return digest.hexdigest()


def coordinate_cache_dir(cache_root: Path, group: str, artifact: str, version: str) -> Path:
    # Kept for fixture/path construction; reads use the no-follow directory opener.
    return cache_root / group / artifact / version


def find_pom(cache_root: Path, group: str, artifact: str, version: str):
    """Find a unique POM using bounded no-follow traversal; ambiguity fails closed."""
    version_fd, coordinate_error = open_coordinate_cache_directory(
        cache_root, group, artifact, version
    )
    if version_fd is None:
        if coordinate_error == "CACHE_DIRECTORY_NOT_FOUND":
            return None, "POM_NOT_FOUND"
        return None, f"POM_SCAN_INCOMPLETE: {coordinate_error}"

    version_dir = directory_fd_path(version_fd)
    if version_dir is None:
        os.close(version_fd)
        return None, "POM_SCAN_INCOMPLETE: descriptor-backed cache traversal is unavailable"
    pending_directories = [(version_dir, 0)]
    scanned_entries = 0
    scanned_poms = 0
    expected_handle = None
    expected_source = None
    fallback_handle = None
    fallback_source = None
    fallback_ambiguous = False
    expected_name = f"{artifact}-{version}.pom"
    try:
        while pending_directories:
            current_directory, depth = pending_directories.pop()
            remaining_entries = MAX_POM_SCAN_ENTRIES_PER_COMPONENT - scanned_entries
            entries, scan_error = bounded_sorted_scandir(current_directory, remaining_entries)
            relative_directory = current_directory.relative_to(version_dir).as_posix() or "."
            if scan_error is not None or entries is None:
                if expected_handle is not None:
                    expected_handle.close()
                if fallback_handle is not None:
                    fallback_handle.close()
                return None, (
                    "POM_SCAN_INCOMPLETE: "
                    f"{MAX_POM_SCAN_ENTRIES_PER_COMPONENT}-entry cap or enumeration failure "
                    f"at {relative_directory}: {scan_error or 'bounded scan failed'}"
                )
            scanned_entries += len(entries)
            child_directories = []
            for entry in entries:
                relative_path = entry.path.relative_to(version_dir)
                relative_label = relative_path.as_posix()
                if entry.is_symlink:
                    if expected_handle is not None:
                        expected_handle.close()
                    if fallback_handle is not None:
                        fallback_handle.close()
                    return None, f"POM_SCAN_INCOMPLETE: symlink cache entry omitted: {relative_label}"
                if entry.is_directory:
                    if depth >= MAX_POM_SCAN_DEPTH_PER_COMPONENT:
                        if expected_handle is not None:
                            expected_handle.close()
                        if fallback_handle is not None:
                            fallback_handle.close()
                        return None, (
                            "POM_SCAN_INCOMPLETE: "
                            f"depth-{MAX_POM_SCAN_DEPTH_PER_COMPONENT} cap skipped {relative_label}"
                        )
                    child_directories.append((entry.path, depth + 1))
                    continue
                if not entry.is_file or entry.path.suffix.lower() != ".pom":
                    continue
                scanned_poms += 1
                if scanned_poms > MAX_POM_FILES_PER_COMPONENT:
                    if expected_handle is not None:
                        expected_handle.close()
                    if fallback_handle is not None:
                        fallback_handle.close()
                    return None, f"POM_SCAN_INCOMPLETE: {MAX_POM_FILES_PER_COMPONENT}-POM file cap exceeded"
                handle, open_error = open_regular_file_beneath(version_fd, relative_path.parts)
                if handle is None:
                    if expected_handle is not None:
                        expected_handle.close()
                    if fallback_handle is not None:
                        fallback_handle.close()
                    return None, f"POM_SCAN_INCOMPLETE: {relative_label}: {open_error}"
                source = f"{group}/{artifact}/{version}/{relative_label}"
                if entry.name == expected_name:
                    if expected_handle is not None:
                        handle.close()
                        expected_handle.close()
                        if fallback_handle is not None:
                            fallback_handle.close()
                        return None, (
                            "POM_SCAN_INCOMPLETE: ambiguous competing expected POM files: "
                            f"{expected_source}; {source}"
                        )
                    expected_handle = handle
                    expected_source = source
                    if fallback_handle is not None:
                        fallback_handle.close()
                        fallback_handle = None
                        fallback_source = None
                    fallback_ambiguous = False
                elif expected_handle is not None or fallback_ambiguous:
                    handle.close()
                elif fallback_handle is None:
                    fallback_handle = handle
                    fallback_source = source
                else:
                    fallback_handle.close()
                    fallback_handle = None
                    fallback_source = None
                    handle.close()
                    fallback_ambiguous = True
            pending_directories.extend(reversed(child_directories))

        if expected_handle is not None:
            if fallback_handle is not None:
                fallback_handle.close()
            return expected_handle, expected_source
        if fallback_ambiguous:
            return None, "POM_SCAN_INCOMPLETE: ambiguous competing fallback POM files"
        if fallback_handle is not None:
            return fallback_handle, fallback_source
        return None, "POM_NOT_FOUND"
    finally:
        os.close(version_fd)


def pom_license_metadata(
    cache_root: Path,
    group: str,
    artifact: str,
    version: str,
    seen: set[str] | None = None,
    depth: int = 0,
) -> tuple[str, str, str, str]:
    """Return declared license names, URLs, POM SHA-256, and provenance path."""
    coordinate = f"{group}:{artifact}:{version}"
    seen = set() if seen is None else seen
    if coordinate in seen or depth > 5:
        return "NOASSERTION", "", "", "PARENT_CHAIN_UNRESOLVED"
    seen.add(coordinate)
    pom, pom_source = find_pom(cache_root, group, artifact, version)
    if pom is None:
        return "NOASSERTION", "", "", pom_source

    with pom:
        try:
            # fstat bounds the opened object; limit+1 bounds concurrent growth too.
            pom_bytes = pom.read(MAX_POM_FILE_BYTES + 1)
            if len(pom_bytes) > MAX_POM_FILE_BYTES:
                return (
                    "NOASSERTION",
                    "",
                    "",
                    f"POM_SCAN_INCOMPLETE: {pom_source}: POM grew beyond "
                    f"{MAX_POM_FILE_BYTES}-byte file cap",
                )
            pom_sha = hashlib.sha256(pom_bytes).hexdigest()
            root = ET.fromstring(pom_bytes)
        except (OSError, ET.ParseError):
            return "NOASSERTION", "", "", f"POM_UNREADABLE:{pom_source}"

        license_names: list[str] = []
        license_urls: list[str] = []
        for node in root.iter():
            if local_tag(node.tag) == "license":
                name = child_text(node, "name")
                url = child_text(node, "url")
                if name:
                    license_names.append(name)
                if url:
                    license_urls.append(url)
        if license_names or license_urls:
            return (
                " OR ".join(sorted(set(license_names))) if license_names else "NOASSERTION",
                ";".join(sorted(set(license_urls))),
                pom_sha,
                pom_source,
            )

        parent = next((node for node in root if local_tag(node.tag) == "parent"), None)
        if parent is None:
            return "NOASSERTION", "", pom_sha, f"{pom_source}:NO_LICENSE_METADATA"
        parent_group = child_text(parent, "groupId")
        parent_artifact = child_text(parent, "artifactId")
        parent_version = child_text(parent, "version")
        if not (parent_group and parent_artifact and parent_version):
            return "NOASSERTION", "", pom_sha, f"{pom_source}:PARENT_COORDINATE_INCOMPLETE"

        parent_license, parent_urls, parent_sha, parent_source = pom_license_metadata(
            cache_root, parent_group, parent_artifact, parent_version, seen, depth + 1
        )
        if parent_license != "NOASSERTION" or parent_urls:
            return (
                parent_license,
                parent_urls,
                pom_sha,
                f"INHERITED_FROM:{parent_source};PARENT_POM_SHA256:{parent_sha}",
            )
        if parent_source.startswith("POM_SCAN_INCOMPLETE:"):
            return (
                "NOASSERTION",
                "",
                pom_sha,
                f"{pom_source}:PARENT_CHAIN_UNRESOLVED:{parent_source}",
            )
        return (
            "NOASSERTION",
            parent_urls,
            pom_sha,
            f"{pom_source}:NO_LICENSE_METADATA_OR_INHERITANCE:{parent_source}",
        )


def safe_archive_member_path(name: str) -> PurePosixPath | None:
    """Return the shared canonical POSIX/Win32-safe ZIP member path."""
    return safe_portable_relative_path(name)


def is_license_notice_path(name: str) -> bool:
    path = safe_archive_member_path(name)
    if path is None:
        return False
    base = path.name.lower()
    lowered = path.as_posix().lower()
    if base in {"manifest.mf", "index.list", "module-info.class"}:
        return False
    if lowered.startswith("meta-inf/") and base.endswith((".sf", ".rsa", ".dsa", ".ec")):
        return False
    if lowered.startswith("licenses/") or "/licenses/" in lowered:
        return True
    return base.startswith(("license", "licence", "copying", "notice", "patent", "copyright", "dependencies"))


def safe_component(value: str) -> str:
    return "".join(ch if ch.isalnum() or ch in "-._" else "_" for ch in value)


def zip_archive_member_count(path: Path | BinaryIO, maximum_members: int) -> int | None:
    """Count central-directory records from a no-follow path or an already-open file."""
    owned_handle = None
    try:
        if isinstance(path, Path):
            if not hasattr(os, "O_NOFOLLOW"):
                return None
            file_fd = os.open(
                path,
                os.O_RDONLY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0),
            )
            owned_handle = os.fdopen(file_fd, "rb")
            source_handle = owned_handle
        else:
            source_handle = path

        file_size = os.fstat(source_handle.fileno()).st_size
        if file_size < _ZIP_EOCD_RECORD.size:
            return None
        tail_size = min(
            file_size,
            _ZIP_EOCD_RECORD.size + 65535 + _ZIP64_EOCD_LOCATOR_RECORD.size,
        )
        with os.fdopen(os.dup(source_handle.fileno()), "rb") as handle:
            tail_start = file_size - tail_size
            handle.seek(tail_start)
            tail = handle.read(tail_size)
            search_end = len(tail)
            while True:
                eocd_position = tail.rfind(_ZIP_EOCD_SIGNATURE, 0, search_end)
                if eocd_position < 0:
                    return None
                if eocd_position + _ZIP_EOCD_RECORD.size <= len(tail):
                    record = _ZIP_EOCD_RECORD.unpack_from(tail, eocd_position)
                    comment_length = record[7]
                    if eocd_position + _ZIP_EOCD_RECORD.size + comment_length == len(tail):
                        _, disk_number, directory_disk, entries_on_disk, entries_total, directory_size, directory_offset, _ = record
                        if disk_number != 0 or directory_disk != 0:
                            return None
                        directory_end = tail_start + eocd_position
                        if (
                            entries_total == 0xFFFF
                            or directory_size == 0xFFFFFFFF
                            or directory_offset == 0xFFFFFFFF
                        ):
                            locator_position = eocd_position - _ZIP64_EOCD_LOCATOR_RECORD.size
                            if locator_position < 0:
                                return None
                            locator = _ZIP64_EOCD_LOCATOR_RECORD.unpack_from(tail, locator_position)
                            if (
                                locator[0] != _ZIP64_EOCD_LOCATOR_SIGNATURE
                                or locator[1] != 0
                                or locator[3] != 1
                            ):
                                return None
                            handle.seek(locator[2])
                            zip64_record = handle.read(_ZIP64_EOCD_RECORD.size)
                            zip64 = _ZIP64_EOCD_RECORD.unpack(zip64_record)
                            if (
                                zip64[0] != _ZIP64_EOCD_SIGNATURE
                                or zip64[1] < 44
                                or zip64[4] != 0
                                or zip64[5] != 0
                                or zip64[6] != zip64[7]
                            ):
                                return None
                            entries_total = zip64[7]
                            directory_size = zip64[8]
                            directory_offset = zip64[9]
                            directory_end = (
                                tail_start
                                + eocd_position
                                - _ZIP64_EOCD_LOCATOR_RECORD.size
                                - _ZIP64_EOCD_RECORD.size
                                - max(0, zip64[1] - 44)
                            )
                        elif entries_on_disk != entries_total:
                            return None

                        if entries_total > maximum_members:
                            return maximum_members + 1
                        directory_start = directory_offset + max(
                            directory_end - directory_size - directory_offset, 0
                        )
                        directory_limit = directory_start + directory_size
                        if (
                            directory_start < 0
                            or directory_limit > directory_end
                            or directory_limit > file_size
                        ):
                            return None

                        actual_count = 0
                        position = directory_start
                        while position + 46 <= directory_limit:
                            handle.seek(position)
                            fixed_header = handle.read(46)
                            if len(fixed_header) != 46:
                                return None
                            central = struct.unpack("<4s6H3L5H2L", fixed_header)
                            if central[0] != _ZIP_CENTRAL_DIRECTORY_SIGNATURE:
                                break
                            filename_length, extra_length, comment_size = (
                                central[10],
                                central[11],
                                central[12],
                            )
                            next_position = (
                                position + 46 + filename_length + extra_length + comment_size
                            )
                            if next_position > directory_limit:
                                return None
                            actual_count += 1
                            if actual_count > maximum_members:
                                return maximum_members + 1
                            position = next_position
                        if actual_count != entries_total:
                            return None
                        return actual_count
                search_end = eocd_position
    except (OSError, OverflowError, struct.error, ValueError):
        return None
    finally:
        if owned_handle is not None:
            owned_handle.close()



def iter_cached_archive_paths(version_dir: Path, trusted_coordinate_fd: bool = False):
    """Yield bounded archive paths and visible omissions for every cache symlink.

    When a verified coordinate FD is supplied, the /proc/self/fd path is a trusted
    descriptor anchor rather than an untrusted cache symlink.
    """
    if not trusted_coordinate_fd and version_dir.is_symlink():
        yield None, f"{version_dir.name}: symlink cache version directory omitted"
        return

    pending_directories = [version_dir]
    visited_entries = 0
    archive_count = 0
    archive_suffixes = {".jar", ".aar", ".zip"}

    while pending_directories:
        current_directory = pending_directories.pop()
        remaining_entries = MAX_CACHE_ENTRIES_PER_COMPONENT - visited_entries
        children, scan_error = bounded_sorted_scandir(current_directory, remaining_entries)
        if scan_error is not None or children is None:
            yield (
                None,
                f"{current_directory.name}: bounded cache path enumeration incomplete: "
                f"{scan_error or 'directory scan failed'}",
            )
            return
        visited_entries += len(children)
        child_directories = []
        for entry in children:
            path = entry.path
            if entry.is_symlink:
                yield (
                    path,
                    f"{path.relative_to(version_dir).as_posix()}: symlink cache file/directory omitted",
                )
                continue
            if entry.is_directory:
                child_directories.append(path)
                continue
            if not entry.is_file or path.suffix.lower() not in archive_suffixes:
                continue
            archive_count += 1
            if archive_count > MAX_ARCHIVE_FILES_PER_COMPONENT:
                yield (
                    None,
                    "cached archive-file scan cap "
                    f"{MAX_ARCHIVE_FILES_PER_COMPONENT} reached; remaining archives were not scanned",
                )
                return
            yield path, None
        pending_directories.extend(reversed(child_directories))


def read_zip_member_bounded(archive: ZipFile, info: ZipInfo) -> bytes:
    """Read untrusted ZIP output in fixed-size chunks with an actual-byte cap."""
    chunks: list[bytes] = []
    total_bytes = 0
    with archive.open(info, "r") as member:
        while True:
            remaining_budget = MAX_LICENSE_FILE_BYTES + 1 - total_bytes
            chunk_size = min(MAX_ZIP_MEMBER_READ_CHUNK_BYTES, remaining_budget)
            chunk = member.read(chunk_size)
            if not chunk:
                break
            total_bytes += len(chunk)
            if total_bytes > MAX_LICENSE_FILE_BYTES:
                raise ValueError(
                    f"actual decompressed member size exceeds {MAX_LICENSE_FILE_BYTES} bytes"
                )
            chunks.append(chunk)
    if total_bytes != info.file_size:
        raise BadZipFile(
            f"declared ZIP member size {info.file_size} differs from streamed size {total_bytes}"
        )
    return b"".join(chunks)


def collect_license_texts(
    cache_root: Path, group: str, artifact: str, version: str
) -> tuple[list[tuple[str, bytes]], str, list[str]]:
    version_fd, coordinate_error = open_coordinate_cache_directory(
        cache_root, group, artifact, version
    )
    if version_fd is None:
        if coordinate_error == "CACHE_DIRECTORY_NOT_FOUND":
            return [], "ARTIFACT_CACHE_DIRECTORY_NOT_FOUND", []
        return (
            [],
            "LICENSE_OR_NOTICE_TEXT_OMITTED_BY_ARCHIVE_SCAN_TRUNCATED",
            [
                coordinate_error or "Gradle cache coordinate directory omitted",
                "archive scan incomplete: exact uninspected LICENSE/NOTICE omission count is unknown",
            ],
        )
    version_dir = directory_fd_path(version_fd)
    if version_dir is None:
        os.close(version_fd)
        return (
            [],
            "LICENSE_OR_NOTICE_TEXT_OMITTED_BY_ARCHIVE_SCAN_TRUNCATED",
            [
                "descriptor-backed cache traversal is unavailable",
                "archive scan incomplete: exact uninspected LICENSE/NOTICE omission count is unknown",
            ],
        )
    try:
        return _collect_license_texts_from_version_dir(
            version_dir, version_fd, group, artifact, version
        )
    finally:
        os.close(version_fd)


def _collect_license_texts_from_version_dir(
    version_dir: Path, version_fd: int, group: str, artifact: str, version: str
) -> tuple[list[tuple[str, bytes]], str, list[str]]:
    prefix = safe_component(f"{group}_{artifact}-{version}")
    collected: list[tuple[str, bytes]] = []
    total_bytes = 0
    unsafe_member_count = 0
    scanned_archive_bytes = 0
    scanned_zip_members = 0
    scan_truncated = False
    cap_omissions: list[str] = []
    cache_symlink_omission_count = 0
    cache_symlink_omission_samples: list[str] = []
    cap_omission_counts = {
        "per-file": 0,
        "file-count": 0,
        "aggregate-byte": 0,
    }

    def record_cap_omission(kind: str, detail: str) -> None:
        cap_omission_counts[kind] += 1
        if len(cap_omissions) < MAX_LICENSE_OMISSION_SAMPLES:
            cap_omissions.append(detail)

    def record_scan_truncation(detail: str) -> None:
        if len(cap_omissions) < MAX_LICENSE_OMISSION_SAMPLES:
            cap_omissions.append(detail)

    for package, enumeration_error in iter_cached_archive_paths(version_dir, trusted_coordinate_fd=True):
        if enumeration_error is not None:
            scan_truncated = True
            if package is None:
                record_scan_truncation(enumeration_error)
                break
            cache_symlink_omission_count += 1
            if len(cache_symlink_omission_samples) < MAX_LICENSE_OMISSION_SAMPLES:
                cache_symlink_omission_samples.append(enumeration_error)
            continue
        if package is None:
            scan_truncated = True
            record_scan_truncation("cache archive enumeration was incomplete")
            break
        relative_package = package.relative_to(version_dir)
        package_handle, open_error = open_regular_file_beneath(
            version_fd,
            relative_package.parts,
            max_file_bytes=MAX_COMPRESSED_ARCHIVE_BYTES,
        )
        if package_handle is None:
            scan_truncated = True
            record_scan_truncation(
                f"{package.name}: archive file omitted by no-follow cache traversal ({open_error})"
            )
            continue
        try:
            try:
                archive_size = os.fstat(package_handle.fileno()).st_size
            except OSError:
                scan_truncated = True
                record_scan_truncation(
                    f"{package.name}: archive size could not be checked; ZIP scan skipped"
                )
                continue
            if archive_size > MAX_COMPRESSED_ARCHIVE_BYTES:
                scan_truncated = True
                record_scan_truncation(
                    f"{package.name}: compressed archive size cap "
                    f"{MAX_COMPRESSED_ARCHIVE_BYTES} bytes exceeded ({archive_size} bytes); ZIP scan skipped"
                )
                continue
            if scanned_archive_bytes + archive_size > MAX_COMPONENT_COMPRESSED_ARCHIVE_BYTES:
                scan_truncated = True
                record_scan_truncation(
                    f"{package.name}: component compressed-archive budget "
                    f"{MAX_COMPONENT_COMPRESSED_ARCHIVE_BYTES} bytes would be exceeded; "
                    "this and later archives were not scanned"
                )
                break
            scanned_archive_bytes += archive_size

            remaining_members = MAX_ZIP_MEMBERS_PER_COMPONENT - scanned_zip_members
            member_count = zip_archive_member_count(package_handle, remaining_members)
            if member_count is None:
                scan_truncated = True
                record_scan_truncation(
                    f"{package.name}: ZIP central-directory member count could not be safely verified; archive scan skipped"
                )
                continue
            if member_count > remaining_members:
                scan_truncated = True
                record_scan_truncation(
                    f"{package.name}: ZIP member scan cap {MAX_ZIP_MEMBERS_PER_COMPONENT} "
                    "would be exceeded; archive not opened and remaining archives not scanned"
                )
                break

            try:
                with ZipFile(package_handle) as archive:
                    members = archive.infolist()
                    if len(members) != member_count:
                        scan_truncated = True
                        record_scan_truncation(
                            f"{package.name}: ZIP member count changed during bounded preflight; "
                            "archive and later archives were not scanned"
                        )
                        break
                    scanned_zip_members += member_count
                    for info in sorted(members, key=lambda item: item.filename.lower()):
                        is_directory = info.is_dir()
                        member_name = (
                            info.filename[:-1]
                            if is_directory and info.filename.endswith("/")
                            else info.filename
                        )
                        member_path = safe_archive_member_path(member_name)
                        if member_path is None:
                            unsafe_member_count += 1
                            continue
                        if is_directory or not is_license_notice_path(member_name):
                            continue
                        if info.create_system == 3:
                            unix_mode = info.external_attr >> 16
                            unix_file_type = stat_module.S_IFMT(unix_mode)
                            if unix_file_type not in (0, stat_module.S_IFREG):
                                scan_truncated = True
                                record_scan_truncation(
                                    f"{package.name}!/{member_name}: non-regular Unix ZIP member "
                                    f"omitted (mode=0o{unix_mode:o}); link targets and special files are not followed"
                                )
                                continue
                        if info.file_size > MAX_LICENSE_FILE_BYTES:
                            record_cap_omission(
                                "per-file",
                                f"{package.name}!/{member_name}: per-file size cap "
                                f"{MAX_LICENSE_FILE_BYTES} bytes exceeded ({info.file_size} bytes)",
                            )
                            continue
                        if len(collected) >= MAX_LICENSE_FILES_PER_COMPONENT:
                            record_cap_omission(
                                "file-count",
                                f"{package.name}!/{member_name}: file-count cap "
                                f"{MAX_LICENSE_FILES_PER_COMPONENT} reached",
                            )
                            continue
                        if total_bytes + info.file_size > MAX_COMPONENT_LICENSE_BYTES:
                            record_cap_omission(
                                "aggregate-byte",
                                f"{package.name}!/{member_name}: aggregate-byte cap "
                                f"{MAX_COMPONENT_LICENSE_BYTES} bytes would be exceeded",
                            )
                            continue
                        try:
                            data = read_zip_member_bounded(archive, info)
                        except (
                            BadZipFile,
                            EOFError,
                            OSError,
                            KeyError,
                            RuntimeError,
                            ValueError,
                            lzma.LZMAError,
                            zlib.error,
                        ) as exc:
                            scan_truncated = True
                            record_scan_truncation(
                                f"{package.name}!/{member_name}: candidate LICENSE/NOTICE member "
                                f"could not be read safely ({type(exc).__name__}); archive scan is incomplete"
                            )
                            break
                        if not data:
                            continue
                        if b"\x00" in data[:2048]:
                            continue
                        archive_root = (
                            PurePosixPath("gradle-third-party")
                            / prefix
                            / safe_component(package.name)
                        )
                        outer_path = archive_root / member_path
                        arcname = outer_path.as_posix()
                        validated_outer = safe_archive_member_path(arcname)
                        if (
                            validated_outer is None
                            or validated_outer.parts[:len(archive_root.parts)] != archive_root.parts
                        ):
                            unsafe_member_count += 1
                            continue
                        collected.append((arcname, data))
                        total_bytes += len(data)
            except (BadZipFile, OSError, RuntimeError, ValueError):
                scan_truncated = True
                record_scan_truncation(
                    f"{package.name}: ZIP archive could not be read safely; archive scan is incomplete"
                )
                continue


        finally:
            package_handle.close()
    if cache_symlink_omission_count:
        remaining_sample_slots = max(0, MAX_LICENSE_OMISSION_SAMPLES - len(cap_omissions))
        cap_omissions.extend(cache_symlink_omission_samples[:remaining_sample_slots])
        cap_omissions.append(
            "Gradle cache symlink omissions: "
            f"count={cache_symlink_omission_count}; "
            f"path samples capped at {MAX_LICENSE_OMISSION_SAMPLES}"
        )

    omitted_total = sum(cap_omission_counts.values())
    if omitted_total or scan_truncated:
        if scan_truncated:
            if collected:
                status = "LICENSE_OR_NOTICE_TEXT_PARTIALLY_COPIED_WITH_ARCHIVE_SCAN_TRUNCATED"
            else:
                status = "LICENSE_OR_NOTICE_TEXT_OMITTED_BY_ARCHIVE_SCAN_TRUNCATED"
            if omitted_total:
                status += "_WITH_LIMIT_OMISSIONS"
        elif collected:
            status = "LICENSE_OR_NOTICE_TEXT_PARTIALLY_COPIED_WITH_LIMIT_OMISSIONS"
        else:
            status = "LICENSE_OR_NOTICE_TEXT_OMITTED_BY_LIMITS"
        if unsafe_member_count:
            status += "_AND_UNSAFE_ARCHIVE_MEMBERS_OMITTED"
        if omitted_total:
            summary = "; ".join(
                f"{kind}={count}" for kind, count in cap_omission_counts.items() if count
            )
            cap_omissions.append(
                f"bounded omission summary: {summary}; "
                f"path samples capped at {MAX_LICENSE_OMISSION_SAMPLES}"
            )
        if scan_truncated:
            cap_omissions.append(
                "archive scan incomplete: exact uninspected LICENSE/NOTICE omission count is unknown"
            )
        return collected, status, cap_omissions
    if unsafe_member_count:
        if collected:
            return collected, "LICENSE_OR_NOTICE_TEXT_COPIED_WITH_UNSAFE_ARCHIVE_MEMBERS_OMITTED", []
        return [], "UNSAFE_ARCHIVE_MEMBERS_OMITTED", []
    if collected:
        return collected, "LICENSE_OR_NOTICE_TEXT_COPIED_FROM_CACHED_RESOLVED_ARTIFACT", []
    return [], "NO_LICENSE_OR_NOTICE_TEXT_FOUND_IN_CACHED_RESOLVED_ARTIFACTS", []



def parse_sdk_package(package_xml: Path, sdk_root: Path) -> dict | None:
    try:
        root = ET.parse(package_xml).getroot()
    except (OSError, ET.ParseError):
        return None
    local_package = next((node for node in root.iter() if local_tag(node.tag) == "localPackage"), None)
    package_path = local_package.get("path", "") if local_package is not None else ""
    if not package_path:
        return None
    revision = next((node for node in root.iter() if local_tag(node.tag) == "revision"), None)
    version_parts: list[tuple[int, str]] = []
    if revision is not None:
        order = {"major": 0, "minor": 1, "micro": 2}
        for node in revision:
            key = local_tag(node.tag)
            if key in order:
                version_parts.append((order[key], (node.text or "0").strip()))
    version = ".".join(value for _, value in sorted(version_parts)) or "VERSION_NOT_DECLARED"
    license_refs = sorted({
        node.get("ref", "").strip()
        for node in root.iter()
        if local_tag(node.tag) in {"uses-license", "usesLicense"} and node.get("ref", "").strip()
    })
    accepted = []
    for ref in license_refs:
        license_path = sdk_root / "licenses" / ref
        if license_path.is_file():
            accepted.append({"ref": ref, "path": str(license_path), "sha256": sha256_file(license_path)})
    return {
        "path": package_path,
        "version": version,
        "license_refs": license_refs,
        "accepted_license_hashes": accepted,
        "package_xml_sha256": sha256_file(package_xml),
        "package_xml_path": str(package_xml),
    }


def safe_zip_write(archive: ZipFile, name: str, data: bytes) -> None:
    info = ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
    info.compress_type = ZIP_DEFLATED
    info.external_attr = (0o100644 & 0xFFFF) << 16
    archive.writestr(info, data)

def review_key_for_row(row: dict[str, str]) -> str:
    identity_fields = ("component_type", "coordinate", "version", "scope")
    identity = "\0".join(row.get(field, "") for field in identity_fields)
    return hashlib.sha256(identity.encode("utf-8")).hexdigest()


def row_needs_independent_disposition(row: dict[str, str]) -> bool:
    return (
        row.get("license_declared", "").strip() in {"", "NOASSERTION"}
        or row.get("license_text_status", "").strip()
        != "LICENSE_OR_NOTICE_TEXT_COPIED_FROM_CACHED_RESOLVED_ARTIFACT"
    )


def collect(
    cache_root: Path,
    sdk_root: Path,
    build_report: Path,
    runtime_report: Path,
    test_report: Path,
    toolchain_report: Path,
    output_dir: Path,
) -> dict:
    inputs = (build_report, runtime_report, test_report, toolchain_report)
    for path in inputs:
        if not path.is_file():
            raise FileNotFoundError(f"Required inventory input is missing: {path}")
    output_dir.mkdir(parents=True, exist_ok=True)

    components: dict[str, dict] = {}
    unresolved: list[str] = []
    report_hashes = {
        "gradle_build_classpath": parse_report(build_report, "GRADLE_BUILD_CLASSPATH", components, unresolved),
        "android_production_runtime": parse_report(runtime_report, "ANDROID_PRODUCTION_RUNTIME", components, unresolved),
        "android_test_runtime": parse_report(test_report, "ANDROID_TEST_RUNTIME", components, unresolved),
    }
    rows: list[dict[str, str]] = []
    archive_entries: dict[str, bytes] = {}

    for coordinate, item in sorted(components.items()):
        license_declared, license_urls, pom_hash, pom_source = pom_license_metadata(
            cache_root, item["group"], item["artifact"], item["version"]
        )
        texts, text_status, collection_omissions = collect_license_texts(
            cache_root, item["group"], item["artifact"], item["version"]
        )
        cache_collision_paths: list[str] = []
        for name, data in texts:
            previous = archive_entries.get(name)
            if previous is None:
                archive_entries[name] = data
            elif previous != data:
                cache_collision_paths.append(name)
        unresolved.extend(f"{coordinate}: {omission}" for omission in collection_omissions)


        scopes = sorted(item["scopes"])
        if "ANDROID_PRODUCTION_RUNTIME" in scopes:
            distribution_scope = "ANDROID_RUNTIME_TRANSITIVE_NOT_ASSUMED_EMBEDDED_IN_AAR"
        elif "ANDROID_TEST_RUNTIME" in scopes:
            distribution_scope = "CI_TEST_ONLY_NOT_SHIPPED_IN_AAR"
        else:
            distribution_scope = "CI_BUILD_CLASSPATH_ONLY_NOT_SHIPPED_IN_AAR"
        if license_declared == "NOASSERTION":
            if pom_source.startswith("POM_SCAN_INCOMPLETE"):
                unresolved.append(f"{coordinate}: {pom_source}")
            else:
                unresolved.append(f"{coordinate}: POM license metadata missing or parent license cannot be resolved")
        if text_status == "NO_LICENSE_OR_NOTICE_TEXT_FOUND_IN_CACHED_RESOLVED_ARTIFACTS":
            unresolved.append(f"{coordinate}: no license/NOTICE text found in cached resolved artifacts")
        elif "UNSAFE_ARCHIVE_MEMBERS_OMITTED" in text_status:
            unresolved.append(f"{coordinate}: unsafe ZIP member paths omitted from collected license evidence")
        elif "ARCHIVE_SCAN_TRUNCATED" in text_status:
            unresolved.append(
                f"{coordinate}: license/NOTICE archive scan was truncated; "
                f"exact uninspected omissions are unknown ({text_status})"
            )
        elif text_status in {
            "LICENSE_OR_NOTICE_TEXT_PARTIALLY_COPIED_WITH_LIMIT_OMISSIONS",
            "LICENSE_OR_NOTICE_TEXT_OMITTED_BY_LIMITS",
        }:
            unresolved.append(
                f"{coordinate}: license/NOTICE evidence collection incomplete ({text_status})"
            )
        if cache_collision_paths:
            collision_paths = sorted(set(cache_collision_paths))
            unresolved.append(
                f"{coordinate}: conflicting Gradle cache hash variants produced different "
                "LICENSE/NOTICE bytes for the same evidence path(s): "
                + ", ".join(collision_paths)
                + "; copied evidence is ambiguous and requires independent disposition"
            )
            text_status += "_WITH_CACHE_COLLISION"
        rows.append({
            "component_type": "MAVEN_GRADLE_MODULE",
            "coordinate": coordinate,
            "version": item["version"],
            "scope": ";".join(scopes),
            "source_evidence": ";".join(sorted(item["evidence"])),
            "license_declared": license_declared,
            "license_urls": license_urls,
            "pom_sha256": pom_hash or "NOT_FOUND",
            "license_metadata_source": pom_source,
            "license_text_status": text_status,
            "license_text_paths": ";".join(name for name, _ in texts) or "NOT_FOUND",
            "distribution_scope": distribution_scope,
            "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
        })

    sdk_seen = 0
    sdk_missing: list[str] = []
    sdk_refs_unresolved: list[str] = []
    for relative in SDK_PACKAGES:
        package_xml = sdk_root / relative
        package = parse_sdk_package(package_xml, sdk_root) if package_xml.is_file() else None
        if package is None:
            sdk_missing.append(relative)
            unresolved.append(f"Android SDK package metadata missing/unreadable: {relative}")
            rows.append({
                "component_type": "ANDROID_SDK_PACKAGE",
                "coordinate": relative,
                "version": "NOT_FOUND",
                "scope": "ANDROID_CI_HOST",
                "source_evidence": str(package_xml),
                "license_declared": "NOASSERTION",
                "license_urls": "",
                "pom_sha256": "NOT_APPLICABLE",
                "license_metadata_source": "PACKAGE_XML_NOT_FOUND_OR_UNREADABLE",
                "license_text_status": "PACKAGE_METADATA_MISSING",
                "license_text_paths": "NOT_FOUND",
                "distribution_scope": "CI_HOST_ONLY_NOT_SHIPPED_IN_SDK",
                "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
            })
            continue
        sdk_seen += 1
        refs = package["license_refs"]
        accepted = package["accepted_license_hashes"]
        accepted_refs = {entry["ref"] for entry in accepted}
        absent_refs = sorted(set(refs) - accepted_refs)
        if absent_refs:
            sdk_refs_unresolved.append(f"{package['path']}: SDK license acceptance hash missing for {','.join(absent_refs)}")
        rows.append({
            "component_type": "ANDROID_SDK_PACKAGE",
            "coordinate": package["path"],
            "version": package["version"],
            "scope": "ANDROID_CI_HOST",
            "source_evidence": package["package_xml_path"] + ";SHA256=" + package["package_xml_sha256"],
            "license_declared": "NOASSERTION",
            "license_urls": "",
            "pom_sha256": "NOT_APPLICABLE",
            "license_metadata_source": "package.xml uses-license refs=" + (",".join(refs) or "NONE"),
            "license_text_status": "SDKMANAGER_ACCEPTANCE_HASH_ONLY_NOT_FULL_LICENSE_TEXT",
            "license_text_paths": ";".join(
                f"{entry['path']};SHA256={entry['sha256']}" for entry in accepted
            ) or "ACCEPTANCE_HASH_NOT_FOUND",
            "distribution_scope": "CI_HOST_ONLY_NOT_SHIPPED_IN_SDK_AAR",
            "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
        })
    unresolved.extend(sdk_refs_unresolved)

    toolchain_text = toolchain_report.read_text(encoding="utf-8", errors="replace")
    source_match = re.search(r"^source_sha=([0-9a-f]{40})$", toolchain_text, re.MULTILINE)
    source_sha = source_match.group(1) if source_match else "UNKNOWN_SOURCE_SHA"
    tool_rows = (
        ("Rust compiler", r"^rustc\s+([^\s]+)", "RUST_CI_HOST"),
        ("Cargo", r"^cargo\s+([^\s]+)", "RUST_CI_HOST"),
        ("Java runtime", r'^openjdk version "([^"]+)"', "ANDROID_CI_HOST"),
        ("Gradle distribution", r"^Gradle\s+([^\s]+)", "ANDROID_CI_HOST"),
        ("Host CMake", r"^cmake version\s+([^\s]+)", "ANDROID_CI_HOST"),
        ("Android NDK", r"^ANDROID_NDK_VERSION=([^\s]+)", "ANDROID_CI_HOST"),
        ("Android platform", r"^ANDROID_PLATFORM=([^\s]+)", "ANDROID_CI_HOST"),
        ("Android build-tools", r"^ANDROID_BUILD_TOOLS=([^\s]+)", "ANDROID_CI_HOST"),
        ("Android SDK CMake", r"^ANDROID_CMAKE=([^\s]+)", "ANDROID_CI_HOST"),
    )
    for name, pattern, scope in tool_rows:
        match = re.search(pattern, toolchain_text, re.MULTILINE)
        if match:
            rows.append({
                "component_type": "CI_HOST_TOOL",
                "coordinate": name,
                "version": match.group(1),
                "scope": scope,
                "source_evidence": f"android-toolchain-inventory.txt;source_sha={source_sha}",
                "license_declared": "NOASSERTION",
                "license_urls": "",
                "pom_sha256": "NOT_APPLICABLE",
                "license_metadata_source": "Vendor/distribution terms require independent review",
                "license_text_status": "HOST_TOOL_LICENSE_TEXT_NOT_COLLECTED",
                "license_text_paths": "NOT_COLLECTED_HOST_TOOL_NOT_SHIPPED_IN_SDK_AAR",
                "distribution_scope": "CI_HOST_ONLY_NOT_SHIPPED_IN_SDK_AAR",
                "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
            })
            if name in {"Java runtime", "Gradle distribution", "Host CMake"}:
                unresolved.append(f"{name}@{match.group(1)}: exact host-tool license/NOTICE terms need review")

    for row in rows:
        row["review_key"] = review_key_for_row(row)

    fieldnames = [
        "component_type", "coordinate", "version", "scope", "source_evidence",
        "license_declared", "license_urls", "pom_sha256", "license_metadata_source",
        "license_text_status", "license_text_paths", "distribution_scope", "review_status",
        "review_key",
    ]
    inventory_path = output_dir / "android-component-license-inventory.tsv"
    with inventory_path.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fieldnames, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(sorted(rows, key=lambda row: (row["component_type"], row["coordinate"].lower(), row["version"])))

    license_bundle = output_dir / "android-component-license-files.zip"
    readme = (
        "# Android/Gradle component license and notice evidence\n\n"
        f"Source SHA: {source_sha}\n\n"
        "Files under gradle-third-party/ were copied from cached resolved Maven/Gradle artifacts. "
        "They evidence available license/NOTICE texts but are not legal conclusions.\n"
        "Android SDK package XML and local SDK license acceptance hashes are recorded in the TSV. "
        "An SDK acceptance hash is not represented as the full license text.\n"
        "CI host tools are identified separately from Android runtime/test dependencies. "
        "Runtime graph membership does not prove a component is embedded in the AAR; inspect the AAR separately.\n"
        "Review status remains OPEN_PENDING_INDEPENDENT_REVIEW. This bundle does not authorize redistribution.\n"
    ).encode("utf-8")
    with ZipFile(license_bundle, "w", ZIP_DEFLATED) as archive:
        safe_zip_write(archive, "README.txt", readme)
        for name, data in sorted(archive_entries.items()):
            safe_zip_write(archive, name, data)

    unresolved = sorted(set(unresolved))
    license_metadata_missing = sum(1 for row in rows if row["license_declared"] == "NOASSERTION")
    modules_without_text = sum(
        1 for row in rows
        if row["component_type"] == "MAVEN_GRADLE_MODULE"
        and row["license_text_status"] != "LICENSE_OR_NOTICE_TEXT_COPIED_FROM_CACHED_RESOLVED_ARTIFACT"
    )
    report_path = output_dir / "android-component-license-report.md"
    report_lines = [
        "# Android/Gradle resolved component license evidence",
        "",
        f"Source SHA: {source_sha}",
        f"Inventory rows: {len(rows)}",
        f"Resolved Maven/Gradle coordinates: {len(components)}",
        f"Cached license/NOTICE texts copied: {len(archive_entries)}",
        f"Rows with NOASSERTION license metadata: {license_metadata_missing}",
        f"Resolved modules without copied license/NOTICE text: {modules_without_text}",
        f"Required Android SDK packages found: {sdk_seen}/{len(SDK_PACKAGES)}",
        "",
        "## Scope and limitations",
        "",
        "- GRADLE_BUILD_CLASSPATH identifies build/plugin dependencies; this scope is normally CI-host-only.",
        "- ANDROID_TEST_RUNTIME identifies test-only dependencies and is not an AAR inclusion statement.",
        "- ANDROID_PRODUCTION_RUNTIME identifies resolved runtime graph entries. The AAR content is inspected separately; graph membership alone does not prove that a component is embedded.",
        "- Android SDK package license files are accepted-license hashes, not the full license texts. They are not substituted for a license/NOTICE document.",
        "- The toolchain report records the exact observed versions but does not automatically establish legal terms for Java, Gradle, SDK/NDK/CMake or Apple/Xcode tools.",
        "",
        "## Gate status",
        "",
        "Review status: OPEN_PENDING_INDEPENDENT_REVIEW. Missing metadata/text is recorded, not hidden. This report does not close source-rights, fixture-origin, build-tool licensing or NOTICE/attribution gates and does not authorize public distribution.",
        "",
    ]
    report_path.write_text("\n".join(report_lines), encoding="utf-8")

    summary = {
        "schema_version": 1,
        "source_sha": source_sha,
        "resolved_gradle_coordinates": len(components),
        "inventory_rows": len(rows),
        "cached_license_notice_texts_copied": len(archive_entries),
        "rows_with_noassertion_license_metadata": license_metadata_missing,
        "resolved_modules_without_copied_license_text": modules_without_text,
        "android_sdk_packages_expected": len(SDK_PACKAGES),
        "android_sdk_packages_found": sdk_seen,
        "android_sdk_packages_missing": sdk_missing,
        "unresolved_items": unresolved,
        "review_key_algorithm": "sha256(component_type\\0coordinate\\0version\\0scope)",
        "all_review_keys": sorted(row["review_key"] for row in rows),
        "unresolved_review_keys": sorted(row["review_key"] for row in rows if row_needs_independent_disposition(row)),
        "review_status": "OPEN_PENDING_INDEPENDENT_REVIEW",
        "input_report_sha256": report_hashes,
        "inventory_sha256": sha256_file(inventory_path),
        "license_bundle_sha256": sha256_file(license_bundle),
    }
    summary_path = output_dir / "android-component-license-summary.json"
    summary_path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(
        f"Android/Gradle inventory generated for {len(components)} resolved coordinates; "
        f"{len(archive_entries)} license/NOTICE texts copied; {len(unresolved)} open review items."
    )
    return summary


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache-root", type=Path, required=True)
    parser.add_argument("--sdk-root", type=Path, required=True)
    parser.add_argument("--build-report", type=Path, required=True)
    parser.add_argument("--runtime-report", type=Path, required=True)
    parser.add_argument("--test-report", type=Path, required=True)
    parser.add_argument("--toolchain-report", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    return parser.parse_args()


def main() -> None:
    args = parse_args()
    collect(
        args.cache_root, args.sdk_root, args.build_report, args.runtime_report,
        args.test_report, args.toolchain_report, args.output_dir
    )


if __name__ == "__main__":
    main()
