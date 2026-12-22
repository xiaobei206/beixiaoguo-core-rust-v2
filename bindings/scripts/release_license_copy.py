#!/usr/bin/env python3
"""Race-resistant, bounded copying of Cargo package LICENSE/NOTICE files."""
from __future__ import annotations

import errno
import os
import stat
import tempfile
from pathlib import Path


def _require_descriptor_support() -> None:
    if (
        not hasattr(os, "O_NOFOLLOW")
        or not hasattr(os, "O_DIRECTORY")
        or not hasattr(os, "O_NONBLOCK")
        or os.open not in getattr(os, "supports_dir_fd", set())
    ):
        raise OSError(errno.ENOTSUP, "no-follow descriptor traversal is unavailable")


def open_package_root(package_root: Path) -> int:
    """Open a canonical package root by walking from / without following links."""
    _require_descriptor_support()
    canonical_root = Path(package_root)
    if not canonical_root.is_absolute():
        raise OSError(errno.EINVAL, "package root must be absolute")
    if any(
        component in {"", ".", ".."} or "\\" in component
        for component in canonical_root.parts[1:]
    ):
        raise OSError(errno.EINVAL, "unsafe package-root path component")
    directory_flags = (
        os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
    )
    current_fd = os.open(os.path.sep, directory_flags)
    try:
        for component in canonical_root.parts[1:]:
            if component in {"", ".", ".."} or "/" in component or "\\" in component:
                raise OSError(errno.EINVAL, "unsafe package-root component")
            next_fd = os.open(component, directory_flags, dir_fd=current_fd)
            try:
                if not stat.S_ISDIR(os.fstat(next_fd).st_mode):
                    raise OSError(errno.ENOTDIR, "package-root component is not a directory")
            except BaseException:
                os.close(next_fd)
                raise
            os.close(current_fd)
            current_fd = next_fd
        result_fd = current_fd
        current_fd = -1
        return result_fd
    finally:
        if current_fd >= 0:
            os.close(current_fd)


def open_regular_file_beneath(
    root_fd: int, relative_parts: tuple[str, ...] | list[str]
):
    """Open one regular leaf once beneath root_fd; return that handle and its fstat."""
    _require_descriptor_support()
    parts = tuple(str(part) for part in relative_parts)
    if not parts or any(
        part in {"", ".", ".."}
        or "/" in part
        or "\\" in part
        or "\x00" in part
        for part in parts
    ):
        raise ValueError("unsafe relative package license path")
    directory_flags = (
        os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | getattr(os, "O_CLOEXEC", 0)
    )
    file_flags = (
        os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | getattr(os, "O_CLOEXEC", 0)
    )
    current_fd = os.dup(root_fd)
    file_fd = None
    try:
        for component in parts[:-1]:
            next_fd = None
            try:
                next_fd = os.open(component, directory_flags, dir_fd=current_fd)
                if not stat.S_ISDIR(os.fstat(next_fd).st_mode):
                    raise OSError(errno.ENOTDIR, "package license parent is not a directory")
            except BaseException:
                if next_fd is not None:
                    os.close(next_fd)
                raise
            os.close(current_fd)
            current_fd = next_fd
        file_fd = os.open(parts[-1], file_flags, dir_fd=current_fd)
        opened_stat = os.fstat(file_fd)
        if not stat.S_ISREG(opened_stat.st_mode):
            raise OSError(errno.EINVAL, "package license source is not a regular file")
        handle = os.fdopen(file_fd, "rb")
        file_fd = None
        return handle, opened_stat
    finally:
        if file_fd is not None:
            os.close(file_fd)
        os.close(current_fd)


def copy_file_beneath(
    root_fd: int,
    relative_parts: tuple[str, ...] | list[str],
    destination: Path,
    *,
    max_file_bytes: int,
    max_total_bytes: int,
    chunk_size: int = 64 * 1024,
) -> int:
    """Copy from the single validated source FD with hard per-file and aggregate caps."""
    if max_file_bytes < 0 or max_total_bytes < 0 or chunk_size <= 0:
        raise ValueError("invalid package license copy budget")
    source, opened_stat = open_regular_file_beneath(root_fd, relative_parts)
    try:
        if opened_stat.st_size > max_file_bytes:
            raise ValueError(
                f"per-file size cap {max_file_bytes} bytes exceeded "
                f"(opened descriptor reports {opened_stat.st_size} bytes)"
            )
        if opened_stat.st_size > max_total_bytes:
            raise ValueError(
                f"aggregate byte cap {max_total_bytes} bytes exceeded "
                f"(opened descriptor reports {opened_stat.st_size} bytes)"
            )
        destination = Path(destination)
        destination.parent.mkdir(parents=True, exist_ok=True)
        temporary_fd, temporary_name = tempfile.mkstemp(
            prefix=f".{destination.name}.",
            suffix=".tmp",
            dir=str(destination.parent),
        )
        try:
            with os.fdopen(temporary_fd, "wb") as target:
                # fdopen now owns the descriptor; the context manager closes it.
                temporary_fd = None
                copied_bytes = 0
                while True:
                    remaining_file = max_file_bytes - copied_bytes
                    remaining_total = max_total_bytes - copied_bytes
                    remaining = min(remaining_file, remaining_total)
                    chunk = source.read(min(chunk_size, remaining + 1))
                    if not chunk:
                        break
                    if len(chunk) > remaining_file:
                        raise ValueError("source grew beyond per-file byte cap during copy")
                    if len(chunk) > remaining_total:
                        raise ValueError("source grew beyond aggregate byte cap during copy")
                    target.write(chunk)
                    copied_bytes += len(chunk)
            os.replace(temporary_name, destination)
            return copied_bytes
        except BaseException:
            # Only close the descriptor if fdopen failed before taking ownership.
            if temporary_fd is not None:
                try:
                    os.close(temporary_fd)
                except OSError:
                    pass
            try:
                os.unlink(temporary_name)
            except FileNotFoundError:
                pass
            raise
    finally:
        source.close()
