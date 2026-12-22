#!/usr/bin/env python3
"""Deterministic, bounded directory enumeration shared by release evidence scanners."""
from __future__ import annotations
import os
import re
from dataclasses import dataclass
from pathlib import Path, PurePosixPath


_WINDOWS_RESERVED_DEVICE_NAMES = frozenset({
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$",
})
_WINDOWS_DEVICE_NUMBER = re.compile(r"(?:COM|LPT)(?:[1-9\u00b9\u00b2\u00b3])$")
_WINDOWS_INVALID_COMPONENT_CHARS = frozenset('<>:"|?*')


def safe_portable_relative_path(value: str) -> PurePosixPath | None:
    """Return a canonical relative path safe on POSIX and Win32, or ``None``.

    Win32 trims trailing ASCII spaces/dots and treats DOS device basenames as
    reserved even when an extension is present. Colon also blocks drive/ADS
    forms. The policy is deterministic and does not depend on the host OS.
    """
    if (
        not isinstance(value, str)
        or not value
        or "\\" in value
        or value.startswith("/")
        or any(ord(character) < 32 or ord(character) == 127 for character in value)
    ):
        return None

    parts = value.split("/")
    if any(not part or part in {".", ".."} for part in parts):
        return None

    for part in parts:
        normalized = part.rstrip(" .")
        if (
            normalized in {"", ".", ".."}
            or normalized != part
            or any(character in _WINDOWS_INVALID_COMPONENT_CHARS for character in part)
        ):
            return None
        device_stem = normalized.split(".", 1)[0].rstrip(" .").upper()
        if (
            device_stem in _WINDOWS_RESERVED_DEVICE_NAMES
            or _WINDOWS_DEVICE_NUMBER.fullmatch(device_stem) is not None
        ):
            return None

    path = PurePosixPath(value)
    if path.is_absolute() or path.as_posix() != value:
        return None
    return path


@dataclass(frozen=True)
class ScannedEntry:
    name: str
    path: Path
    is_directory: bool
    is_file: bool
    is_symlink: bool


def bounded_sorted_scandir(directory: Path, remaining_entries: int) -> tuple[list[ScannedEntry] | None, str | None]:
    """Read at most remaining_entries entries, plus one cap-detection entry."""
    if remaining_entries < 0:
        return None, "negative remaining directory-entry budget"
    children: list[ScannedEntry] = []
    try:
        with os.scandir(directory) as iterator:
            for entry in iterator:
                if len(children) >= remaining_entries:
                    return None, f"directory entry cap {remaining_entries} exceeded"
                try:
                    is_symlink = entry.is_symlink()
                    is_directory = entry.is_dir(follow_symlinks=False)
                    is_file = entry.is_file(follow_symlinks=False)
                except OSError:
                    return None, "directory entry type could not be inspected"
                children.append(ScannedEntry(entry.name, Path(entry.path), is_directory, is_file, is_symlink))
    except OSError:
        return None, "directory could not be enumerated"
    children.sort(key=lambda item: (item.name.casefold(), item.name))
    return children, None
