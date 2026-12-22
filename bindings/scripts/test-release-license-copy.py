#!/usr/bin/env python3
"""Deterministic TOCTOU and byte-budget tests for release_license_copy."""
from __future__ import annotations

import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import release_license_copy as MODULE


@unittest.skipUnless(
    hasattr(os, "O_NOFOLLOW")
    and hasattr(os, "O_DIRECTORY")
    and hasattr(os, "O_NONBLOCK")
    and os.open in getattr(os, "supports_dir_fd", set()),
    "requires POSIX no-follow dir_fd support",
)
class ReleaseLicenseCopyTests(unittest.TestCase):
    def _fixture(self, root: Path, content: bytes = b"validated"):
        package = root / "package"
        package.mkdir()
        source = package / "LICENSE"
        source.write_bytes(content)
        root_fd = MODULE.open_package_root(package)
        return package, source, root_fd

    def test_symlink_replacement_to_external_sentinel_is_never_copied(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            package, source, root_fd = self._fixture(root)
            outside = root / "outside-secret.txt"
            outside.write_bytes(b"EXTERNAL-SENTINEL-MUST-NOT-BE-COPIED")
            destination = root / "out" / "LICENSE"
            original_open = MODULE.open_regular_file_beneath

            def replace_with_symlink(fd, parts):
                source.unlink()
                source.symlink_to(outside)
                return original_open(fd, parts)

            try:
                with patch.object(MODULE, "open_regular_file_beneath", side_effect=replace_with_symlink):
                    with self.assertRaises(OSError):
                        MODULE.copy_file_beneath(
                            root_fd, ("LICENSE",), destination,
                            max_file_bytes=1024, max_total_bytes=1024,
                        )
                self.assertFalse(destination.exists())
                self.assertEqual(outside.read_bytes(), b"EXTERNAL-SENTINEL-MUST-NOT-BE-COPIED")
                self.assertFalse(list(destination.parent.glob("*.tmp")) if destination.parent.exists() else [])
            finally:
                os.close(root_fd)

    def test_regular_to_fifo_swap_is_nonblocking_and_descriptor_is_closed(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            package, source, root_fd = self._fixture(root)
            destination = root / "out" / "LICENSE"
            real_open = MODULE.os.open
            captured = {"attempted": False, "flags": None, "fd": None}

            def replace_with_fifo(path, flags, mode=0o777, *, dir_fd=None):
                if path == "LICENSE" and dir_fd is not None and not captured["attempted"]:
                    captured["attempted"] = True
                    source.unlink()
                    os.mkfifo(source)
                    captured["flags"] = flags
                    captured["fd"] = real_open(path, flags, mode, dir_fd=dir_fd)
                    return captured["fd"]
                return real_open(path, flags, mode, dir_fd=dir_fd)

            try:
                with patch.object(MODULE.os, "open", side_effect=replace_with_fifo) as patched_open:
                    supported = set(MODULE.os.supports_dir_fd)
                    supported.add(patched_open)
                    with patch.object(MODULE.os, "supports_dir_fd", supported):
                        with self.assertRaises(OSError):
                            MODULE.copy_file_beneath(
                                root_fd, ("LICENSE",), destination,
                                max_file_bytes=1024, max_total_bytes=1024,
                            )
                self.assertTrue(captured["attempted"])
                self.assertTrue(captured["flags"] & os.O_NONBLOCK)
                self.assertFalse(destination.exists())
                with self.assertRaises(OSError):
                    os.fstat(captured["fd"])
            finally:
                os.close(root_fd)

    def test_package_root_symlink_replacement_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            package = root / "package"
            package.mkdir()
            outside = root / "outside"
            outside.mkdir()
            (outside / "LICENSE").write_bytes(b"EXTERNAL-ROOT-SENTINEL")
            package.rename(root / "package-original")
            package.symlink_to(outside, target_is_directory=True)

            with self.assertRaises(OSError):
                MODULE.open_package_root(package)

    def test_larger_path_replacement_after_open_copies_only_the_opened_inode(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            package, source, root_fd = self._fixture(root, b"ORIGINAL")
            destination = root / "out" / "LICENSE"
            original_open = MODULE.open_regular_file_beneath
            replacement = b"REPLACEMENT-" * 128

            def open_then_replace_path(fd, parts):
                opened = original_open(fd, parts)
                source.rename(package / "LICENSE.opened")
                source.write_bytes(replacement)
                return opened

            try:
                with patch.object(MODULE, "open_regular_file_beneath", side_effect=open_then_replace_path):
                    copied = MODULE.copy_file_beneath(
                        root_fd, ("LICENSE",), destination,
                        max_file_bytes=64, max_total_bytes=64,
                    )
                self.assertEqual(copied, len(b"ORIGINAL"))
                self.assertEqual(destination.read_bytes(), b"ORIGINAL")
                self.assertNotEqual(destination.read_bytes(), replacement)
            finally:
                os.close(root_fd)

    def test_growth_on_the_open_descriptor_cannot_exceed_per_file_byte_budget(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            package, source, root_fd = self._fixture(root, b"small")
            destination = root / "out" / "LICENSE"
            original_open = MODULE.open_regular_file_beneath

            def open_then_grow(fd, parts):
                opened = original_open(fd, parts)
                with source.open("ab") as handle:
                    handle.write(b"-" * 128)
                return opened

            try:
                with patch.object(MODULE, "open_regular_file_beneath", side_effect=open_then_grow):
                    with self.assertRaisesRegex(ValueError, "per-file byte cap"):
                        MODULE.copy_file_beneath(
                            root_fd, ("LICENSE",), destination,
                            max_file_bytes=16, max_total_bytes=1024,
                        )
                self.assertFalse(destination.exists())
                self.assertFalse(list(destination.parent.glob("*.tmp")) if destination.parent.exists() else [])
            finally:
                os.close(root_fd)

    def test_growth_on_the_open_descriptor_cannot_exceed_aggregate_byte_budget(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            package, source, root_fd = self._fixture(root, b"small")
            destination = root / "out" / "LICENSE"
            original_open = MODULE.open_regular_file_beneath

            def open_then_grow(fd, parts):
                opened = original_open(fd, parts)
                with source.open("ab") as handle:
                    handle.write(b"-" * 128)
                return opened

            try:
                with patch.object(MODULE, "open_regular_file_beneath", side_effect=open_then_grow):
                    with self.assertRaisesRegex(ValueError, "aggregate byte cap"):
                        MODULE.copy_file_beneath(
                            root_fd, ("LICENSE",), destination,
                            max_file_bytes=1024, max_total_bytes=16,
                        )
                self.assertFalse(destination.exists())
                self.assertFalse(list(destination.parent.glob("*.tmp")) if destination.parent.exists() else [])
            finally:
                os.close(root_fd)


    def test_fdopen_owned_descriptor_is_not_closed_again_after_write_failure(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            _package, _source, root_fd = self._fixture(root, b"synthetic")
            destination = root / "out" / "LICENSE"
            real_fdopen = MODULE.os.fdopen
            captured = {"fd": None}
            explicit_temp_closes = []

            class FailingWriter:
                def __init__(self, wrapped):
                    self.wrapped = wrapped

                def __enter__(self):
                    self.wrapped.__enter__()
                    return self

                def __exit__(self, exc_type, exc, traceback):
                    return self.wrapped.__exit__(exc_type, exc, traceback)

                def write(self, _chunk):
                    raise OSError("synthetic destination write failure")

            def fdopen(fd, mode):
                if mode != "wb":
                    return real_fdopen(fd, mode)
                captured["fd"] = fd
                return FailingWriter(real_fdopen(fd, mode))

            real_close = os.close

            def tracked_close(fd):
                if fd == captured["fd"]:
                    explicit_temp_closes.append(fd)
                return real_close(fd)

            try:
                with patch.object(MODULE.os, "fdopen", side_effect=fdopen), patch.object(
                    MODULE.os, "close", side_effect=tracked_close
                ):
                    with self.assertRaisesRegex(OSError, "synthetic destination write failure"):
                        MODULE.copy_file_beneath(
                            root_fd, ("LICENSE",), destination,
                            max_file_bytes=1024, max_total_bytes=1024,
                        )
                self.assertEqual(explicit_temp_closes, [])
                self.assertIsNotNone(captured["fd"])
                with self.assertRaises(OSError):
                    os.fstat(captured["fd"])
                self.assertFalse(destination.exists())
                self.assertFalse(
                    list(destination.parent.glob("*.tmp"))
                    if destination.parent.exists() else []
                )
            finally:
                os.close(root_fd)


if __name__ == "__main__":
    unittest.main(verbosity=2)
