#!/usr/bin/env python3
"""Synthetic unit tests for the Android/Gradle license inventory collector."""
from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipExtFile, ZipFile, ZipInfo

import bounded_scan as BOUNDED_SCAN

SCRIPT = Path(__file__).with_name("collect-gradle-license-inventory.py")
SPEC = importlib.util.spec_from_file_location("gradle_license_inventory", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class GradleLicenseInventoryTests(unittest.TestCase):
    def _collect_fixture_members(self, members):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            module_dir = root / "cache" / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            module_dir.mkdir(parents=True)
            with ZipFile(module_dir / "demo-lib-1.2.3.jar", "w", ZIP_DEFLATED) as archive:
                for name, data in members:
                    archive.writestr(name, data)
            return MODULE.collect_license_texts(
                root / "cache", "org.example", "demo-lib", "1.2.3"
            )

    def test_resolved_coordinate_uses_selected_version(self):
        components = {}
        with tempfile.TemporaryDirectory() as temp:
            report = Path(temp) / "runtime.txt"
            report.write_text(
                "+--- org.example:demo-lib:1.0 -> 1.2.3\n"
                "\\--- org.example:other:2.1 (c)\n",
                encoding="utf-8",
            )
            MODULE.parse_report(report, "ANDROID_PRODUCTION_RUNTIME", components)
        self.assertIn("org.example:demo-lib:1.2.3", components)
        self.assertIn("org.example:other:2.1", components)
        self.assertEqual(
            components["org.example:demo-lib:1.2.3"]["scopes"],
            {"ANDROID_PRODUCTION_RUNTIME"},
        )

    def test_rich_gradle_constraints_use_selected_version_or_remain_unresolved(self):
        components = {}
        unresolved = []
        with tempfile.TemporaryDirectory() as temp:
            report = Path(temp) / "runtime.txt"
            report.write_text(
                "+--- org.jetbrains.kotlin:kotlin-reflect:{strictly 1.9.23} -> 1.9.23 (c)\n"
                "+--- org.example:preferred:{prefer 2.0.0} -> 2.1.0 (c)\n"
                "+--- org.example:constraint-only:{strictly 3.0.0}\n"
                "\\--- org.example:plain:4.2 (c)\n",
                encoding="utf-8",
            )
            MODULE.parse_report(report, "ANDROID_PRODUCTION_RUNTIME", components, unresolved)
        self.assertIn("org.jetbrains.kotlin:kotlin-reflect:1.9.23", components)
        self.assertIn("org.example:preferred:2.1.0", components)
        self.assertIn("org.example:plain:4.2", components)
        self.assertFalse(any("{strictly" in coordinate or "{prefer" in coordinate for coordinate in components))
        self.assertFalse(any("constraint-only" in coordinate for coordinate in components))
        self.assertTrue(any("constraint-only" in item and "unresolved Gradle rich version constraint" in item for item in unresolved))

    def test_pom_lookup_cap_fails_closed_instead_of_materializing_a_large_tree(self):
        with tempfile.TemporaryDirectory() as temp:
            version_dir = Path(temp) / "cache" / "org.example" / "large-lib" / "1.0.0"
            hash_dir = version_dir / "hash-a"
            hash_dir.mkdir(parents=True)
            for index in range(12):
                (hash_dir / f"entry-{index:02d}.bin").write_bytes(b"cache entry")
            (hash_dir / "z-large-lib-1.0.0.pom").write_text(
                "<project><licenses><license><name>MIT</name></license></licenses></project>",
                encoding="utf-8",
            )
            with patch.object(MODULE, "MAX_POM_SCAN_ENTRIES_PER_COMPONENT", 5):
                declared, urls, pom_hash, source = MODULE.pom_license_metadata(
                    Path(temp) / "cache", "org.example", "large-lib", "1.0.0"
                )
        self.assertEqual(declared, "NOASSERTION")
        self.assertEqual(pom_hash, "")
        self.assertTrue(source.startswith("POM_SCAN_INCOMPLETE"))
        self.assertIn("entry cap", source)

    def test_oversized_sparse_pom_fails_closed_before_hash_or_xml_parse(self):
        with tempfile.TemporaryDirectory() as temp:
            version_dir = Path(temp) / "cache" / "org.example" / "large-lib" / "1.0.0"
            hash_dir = version_dir / "hash-a"
            hash_dir.mkdir(parents=True)
            pom = hash_dir / "large-lib-1.0.0.pom"
            with pom.open("wb") as handle:
                handle.truncate(MODULE.MAX_POM_FILE_BYTES + 1)

            declared, urls, pom_hash, source = MODULE.pom_license_metadata(
                Path(temp) / "cache", "org.example", "large-lib", "1.0.0"
            )

        self.assertEqual(declared, "NOASSERTION")
        self.assertEqual(urls, "")
        self.assertEqual(pom_hash, "")
        self.assertTrue(source.startswith("POM_SCAN_INCOMPLETE"), source)
        self.assertIn(str(MODULE.MAX_POM_FILE_BYTES), source)

    def test_competing_expected_poms_across_cache_hashes_are_unresolved(self):
        with tempfile.TemporaryDirectory() as temp:
            cache = Path(temp) / "cache"
            for hash_name, license_name in (("hash-a", "MIT"), ("hash-b", "Apache-2.0")):
                module_dir = cache / "org.example" / "demo-lib" / "1.2.3" / hash_name
                module_dir.mkdir(parents=True)
                (module_dir / "demo-lib-1.2.3.pom").write_text(
                    f"<project><licenses><license><name>{license_name}</name></license></licenses></project>",
                    encoding="utf-8",
                )

            with patch.object(MODULE.ET, "fromstring", wraps=MODULE.ET.fromstring) as parse_pom:
                declared, urls, pom_hash, source = MODULE.pom_license_metadata(
                    cache, "org.example", "demo-lib", "1.2.3"
                )

        self.assertEqual(declared, "NOASSERTION")
        self.assertEqual(urls, "")
        self.assertEqual(pom_hash, "")
        self.assertIn("POM_SCAN_INCOMPLETE", source)
        self.assertIn("ambiguous competing expected POM files", source)
        parse_pom.assert_not_called()

    @unittest.skipUnless(
        hasattr(MODULE.os, "mkfifo")
        and hasattr(MODULE.os, "O_NONBLOCK")
        and hasattr(MODULE.os, "O_NOFOLLOW")
        and MODULE.os.open in getattr(MODULE.os, "supports_dir_fd", set()),
        "requires POSIX FIFO and no-follow dir_fd open support",
    )
    def test_regular_to_fifo_replacement_is_nonblocking_and_descriptor_is_closed(self):
        with tempfile.TemporaryDirectory() as temp:
            version_dir = Path(temp) / "cache" / "org.example" / "fifo-lib" / "1.0.0"
            hash_dir = version_dir / "hash-a"
            hash_dir.mkdir(parents=True)
            pom = hash_dir / "fifo-lib-1.0.0.pom"
            pom.write_text(
                "<project><licenses><license><name>MIT</name></license></licenses></project>",
                encoding="utf-8",
            )

            real_open = MODULE.os.open
            captured = {"attempted": False, "flags": None, "fd": None}

            def replace_with_fifo(path, flags, mode=0o777, *, dir_fd=None):
                if path == pom.name and dir_fd is not None and not captured["attempted"]:
                    captured["attempted"] = True
                    pom.unlink()
                    MODULE.os.mkfifo(pom)
                    captured["flags"] = flags
                    captured["fd"] = real_open(path, flags, mode, dir_fd=dir_fd)
                    return captured["fd"]
                return real_open(path, flags, mode, dir_fd=dir_fd)

            with patch.object(MODULE.os, "open", side_effect=replace_with_fifo) as patched_open:
                supported = set(MODULE.os.supports_dir_fd)
                supported.add(patched_open)
                with patch.object(MODULE.os, "supports_dir_fd", supported):
                    declared, urls, pom_hash, source = MODULE.pom_license_metadata(
                        Path(temp) / "cache", "org.example", "fifo-lib", "1.0.0"
                    )

            self.assertTrue(captured["attempted"])
            self.assertTrue(captured["flags"] & MODULE.os.O_NONBLOCK)
            self.assertEqual(declared, "NOASSERTION")
            self.assertEqual(pom_hash, "")
            self.assertTrue(source.startswith("POM_SCAN_INCOMPLETE"), source)
            with self.assertRaises(OSError):
                MODULE.os.fstat(captured["fd"])

    def test_bounded_scandir_stops_at_limit_plus_one(self):
        class FakeEntry:
            def __init__(self, name):
                self.name = name
                self.path = "/synthetic/" + name
            def is_symlink(self):
                return False
            def is_dir(self, follow_symlinks=True):
                return False
            def is_file(self, follow_symlinks=True):
                return True

        class FakeScandir:
            def __init__(self):
                self.yielded = 0
            def __enter__(self):
                return self
            def __exit__(self, exc_type, exc, traceback):
                return False
            def __iter__(self):
                for name in ("z", "d", "a", "c", "b", "overflow", "never-read"):
                    self.yielded += 1
                    yield FakeEntry(name)

        fake = FakeScandir()
        with patch.object(BOUNDED_SCAN.os, "scandir", return_value=fake):
            children, error = BOUNDED_SCAN.bounded_sorted_scandir(Path("/synthetic"), 5)
        self.assertIsNone(children)
        self.assertIn("entry cap 5 exceeded", error)
        self.assertEqual(fake.yielded, 6)

        ordered_fake = FakeScandir()
        with patch.object(BOUNDED_SCAN.os, "scandir", return_value=ordered_fake):
            children, error = BOUNDED_SCAN.bounded_sorted_scandir(Path("/synthetic"), 7)
        self.assertIsNone(error)
        self.assertEqual([item.name for item in children], ["a", "b", "c", "d", "never-read", "overflow", "z"])

    def test_shared_portable_path_policy_rejects_win32_aliases(self):
        unsafe_paths = (
            "../LICENSE",
            ".. /.. /.. /LICENSE",
            "licenses/.. ./NOTICE",
            "licenses/name. /NOTICE",
            "licenses/trailing-space /NOTICE",
            "licenses/CON",
            "licenses/PRN.txt",
            "licenses/AUX.notice",
            "licenses/NUL.txt",
            "licenses/CONIN$",
            "licenses/CONOUT$.txt",
            "licenses/COM1.txt",
            "licenses/LPT9/NOTICE",
            "licenses/COM\u00b9.txt",
            "licenses/LPT\u00b2.txt",
            "licenses/LPT\u00b3.txt",
            "licenses/file:stream",
            "licenses/file?.txt",
            "licenses/file*.txt",
            "C:relative/NOTICE",
            "C:/absolute/NOTICE",
            "//server/share/NOTICE",
            "licenses//NOTICE",
            "licenses/./NOTICE",
        )
        for candidate in unsafe_paths:
            with self.subTest(candidate=candidate):
                self.assertIsNone(BOUNDED_SCAN.safe_portable_relative_path(candidate))
                self.assertIsNone(MODULE.safe_archive_member_path(candidate))
        self.assertEqual(
            BOUNDED_SCAN.safe_portable_relative_path("META-INF/LICENSE").as_posix(),
            "META-INF/LICENSE",
        )

    def test_archive_larger_than_pom_cap_is_scanned_under_archive_cap(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            module_dir = root / "cache" / "org.example" / "large-lib" / "1.0.0" / "hash-a"
            module_dir.mkdir(parents=True)
            archive_path = module_dir / "large-lib-1.0.0.jar"
            with ZipFile(archive_path, "w", ZIP_STORED) as archive:
                archive.writestr("payload.bin", b"x" * (MODULE.MAX_POM_FILE_BYTES + 1))
                archive.writestr("META-INF/LICENSE", "Synthetic MIT license evidence\n")

            self.assertGreater(archive_path.stat().st_size, MODULE.MAX_POM_FILE_BYTES)
            self.assertLess(archive_path.stat().st_size, MODULE.MAX_COMPRESSED_ARCHIVE_BYTES)
            texts, status, omissions = MODULE.collect_license_texts(
                root / "cache", "org.example", "large-lib", "1.0.0"
            )

        self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_COPIED_FROM_CACHED_RESOLVED_ARTIFACT")
        self.assertTrue(any(name.endswith("META-INF/LICENSE") for name, _ in texts))
        self.assertEqual(omissions, [])

    def test_archive_over_configured_archive_cap_remains_unresolved(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            module_dir = root / "cache" / "org.example" / "oversized-lib" / "1.0.0" / "hash-a"
            module_dir.mkdir(parents=True)
            archive_path = module_dir / "oversized-lib-1.0.0.jar"
            configured_cap = 512 * 1024
            with ZipFile(archive_path, "w", ZIP_STORED) as archive:
                archive.writestr("payload.bin", b"x" * (configured_cap + 1))
                archive.writestr("META-INF/LICENSE", "Synthetic MIT license evidence\n")

            with patch.object(MODULE, "MAX_COMPRESSED_ARCHIVE_BYTES", configured_cap):
                texts, status, omissions = MODULE.collect_license_texts(
                    root / "cache", "org.example", "oversized-lib", "1.0.0"
                )

        self.assertEqual(texts, [])
        self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
        self.assertTrue(any("regular file size cap" in item for item in omissions), omissions)
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_pom_license_and_license_texts_are_collected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cache = root / "cache"
            module_dir = cache / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            module_dir.mkdir(parents=True)
            pom = module_dir / "demo-lib-1.2.3.pom"
            pom.write_text(
                '<?xml version="1.0"?>'
                '<project xmlns="http://maven.apache.org/POM/4.0.0">'
                '<modelVersion>4.0.0</modelVersion>'
                '<groupId>org.example</groupId><artifactId>demo-lib</artifactId>'
                '<version>1.2.3</version><licenses><license>'
                '<name>MIT License</name><url>https://opensource.org/license/mit</url>'
                '</license></licenses></project>',
                encoding="utf-8",
            )
            archive_path = module_dir / "demo-lib-1.2.3.jar"
            with ZipFile(archive_path, "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/", "")
                archive.writestr("META-INF/LICENSE", "MIT license fixture text\n")
                archive.writestr("META-INF/NOTICE.txt", "Demo notice fixture text\n")
                archive.writestr("licenses/", "")

            declared, urls, pom_hash, source = MODULE.pom_license_metadata(
                cache, "org.example", "demo-lib", "1.2.3"
            )
            texts, status, omissions = MODULE.collect_license_texts(cache, "org.example", "demo-lib", "1.2.3")
            self.assertEqual(declared, "MIT License")
            self.assertEqual(urls, "https://opensource.org/license/mit")
            self.assertEqual(len(pom_hash), 64)
            self.assertIn("demo-lib-1.2.3.pom", source)
            self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_COPIED_FROM_CACHED_RESOLVED_ARTIFACT")
            self.assertEqual(len(texts), 2)
            self.assertTrue(any("LICENSE" in name for name, _ in texts))

    def test_unix_zip_symlink_license_member_is_never_copied(self):
        symlink = ZipInfo("META-INF/LICENSE")
        symlink.create_system = 3
        symlink.external_attr = (MODULE.stat_module.S_IFLNK | 0o777) << 16
        texts, status, omissions = self._collect_fixture_members([
            (symlink, b"../real-license.txt"),
        ])
        self.assertEqual(texts, [])
        self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
        self.assertTrue(any(
            "META-INF/LICENSE" in item and "non-regular Unix ZIP member" in item
            for item in omissions
        ))
        self.assertNotIn(b"../real-license.txt", b"".join(data for _, data in texts))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_unix_zip_symlink_notice_after_regular_license_is_never_copied(self):
        symlink = ZipInfo("META-INF/NOTICE.txt")
        symlink.create_system = 3
        symlink.external_attr = (MODULE.stat_module.S_IFLNK | 0o777) << 16
        texts, status, omissions = self._collect_fixture_members([
            ("META-INF/LICENSE", b"regular synthetic license"),
            (symlink, b"../real-notice.txt"),
        ])
        self.assertEqual(len(texts), 1)
        self.assertTrue(any(name.endswith("META-INF/LICENSE") for name, _ in texts))
        self.assertNotIn(b"../real-notice.txt", b"".join(data for _, data in texts))
        self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
        self.assertTrue(any(
            "META-INF/NOTICE.txt" in item and "non-regular Unix ZIP member" in item
            for item in omissions
        ))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_unsafe_zip_member_paths_are_omitted_and_recorded(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            module_dir = root / "cache" / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            module_dir.mkdir(parents=True)
            with ZipFile(module_dir / "demo-lib-1.2.3.jar", "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/LICENSE", "safe license text\n")
                archive.writestr("licenses/NOTICE.txt", "safe notice text\n")
                archive.writestr(r"META-INF\LICENSE\..\..\..\..\..\escaped.txt", "backslash traversal")
                archive.writestr("../NOTICE", "forward traversal")
                archive.writestr("/META-INF/NOTICE", "absolute path")
                archive.writestr("C:/../../NOTICE", "drive path")
                archive.writestr("C:NOTICE", "drive-relative path")
                archive.writestr("META-INF//NOTICE", "empty path segment")
                archive.writestr("META-INF/./NOTICE", "dot path segment")
                archive.writestr("META-INF/NOTICE" + chr(1) + ".txt", "control character")
                archive.writestr(
                    "META-INF/.. /.. /.. /.. /.. /.. /NOTICE.txt",
                    "Windows trailing-space traversal alias",
                )
                archive.writestr(
                    "META-INF/.. ./..../NOTICE.txt",
                    "Windows trailing-dot traversal aliases",
                )
                archive.writestr(
                    "META-INF/NOTICE. /NOTICE.txt",
                    "Windows trailing-dot/space component alias",
                )

            texts, status, omissions = MODULE.collect_license_texts(
                root / "cache", "org.example", "demo-lib", "1.2.3"
            )
            self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_COPIED_WITH_UNSAFE_ARCHIVE_MEMBERS_OMITTED")
            self.assertEqual(
                {name.rsplit("/", 1)[-1] for name, _ in texts},
                {"LICENSE", "NOTICE.txt"},
            )
            for name, _ in texts:
                self.assertNotIn(chr(92), name)
                self.assertNotIn("/../", name)
                self.assertFalse(name.startswith("/"))

    def test_final_outer_archive_path_is_revalidated_after_joining(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            module_dir = root / "cache" / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            module_dir.mkdir(parents=True)
            with ZipFile(module_dir / "demo-lib-1.2.3.jar", "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/LICENSE", "safe input member\n")

            # Simulate a package-derived output-root component that Windows trims.
            with patch.object(MODULE, "safe_component", return_value="demo-lib."):
                texts, status, omissions = MODULE.collect_license_texts(
                    root / "cache", "org.example", "demo-lib", "1.2.3"
                )

        self.assertEqual(texts, [])
        self.assertEqual(status, "UNSAFE_ARCHIVE_MEMBERS_OMITTED")
        self.assertEqual(omissions, [])

    def test_report_hash_changes_do_not_change_component_review_identity(self):
        with tempfile.TemporaryDirectory() as temp:
            report = Path(temp) / "runtime.txt"
            report.write_text(
                "+--- org.example:demo-lib:1.2.3" + chr(10) + "BUILD SUCCESSFUL in 7s" + chr(10),
                encoding="utf-8",
            )
            first_components = {}
            first_report_hash = MODULE.parse_report(
                report, "ANDROID_PRODUCTION_RUNTIME", first_components
            )
            first_item = first_components["org.example:demo-lib:1.2.3"]
            first_row = {
                "component_type": "MAVEN_GRADLE_MODULE",
                "coordinate": "org.example:demo-lib:1.2.3",
                "version": "1.2.3",
                "scope": "ANDROID_PRODUCTION_RUNTIME",
                "source_evidence": ";".join(sorted(first_item["evidence"])),
            }
            first_key = MODULE.review_key_for_row(first_row)

            report.write_text(
                "+--- org.example:demo-lib:1.2.3" + chr(10) + "BUILD SUCCESSFUL in 11s; unrelated footer changed" + chr(10),
                encoding="utf-8",
            )
            second_components = {}
            second_report_hash = MODULE.parse_report(
                report, "ANDROID_PRODUCTION_RUNTIME", second_components
            )
            second_item = second_components["org.example:demo-lib:1.2.3"]
            second_row = {
                **first_row,
                "source_evidence": ";".join(sorted(second_item["evidence"])),
            }
            second_key = MODULE.review_key_for_row(second_row)

            self.assertNotEqual(first_report_hash, second_report_hash)
            self.assertEqual(first_row["source_evidence"], second_row["source_evidence"])
            self.assertEqual(first_key, second_key)
            for field, changed_value in (
                ("component_type", "ANDROID_SDK_PACKAGE"),
                ("coordinate", "org.example:demo-lib:1.2.4"),
                ("version", "1.2.4"),
                ("scope", "ANDROID_TEST_RUNTIME"),
            ):
                changed_row = dict(first_row)
                changed_row[field] = changed_value
                self.assertNotEqual(first_key, MODULE.review_key_for_row(changed_row))

    def test_collector_separates_scopes_and_keeps_review_open(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cache = root / "cache"
            sdk = root / "sdk"
            out = root / "out"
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
                archive.writestr("META-INF/LICENSE", "Synthetic license text\n")
                archive.writestr("../LICENSE", "unsafe path must remain unresolved")

            hash_variant = cache / "org.example" / "demo-lib" / "1.2.3" / "hash-b"
            hash_variant.mkdir(parents=True)
            with ZipFile(hash_variant / "demo-lib-1.2.3.jar", "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/LICENSE", "conflicting license bytes from another cache hash\n")

            sdk.mkdir()
            (sdk / "licenses").mkdir()
            (sdk / "licenses" / "android-sdk-license").write_text("accepted-license-hash\n", encoding="utf-8")
            package_paths = (
                ("platform-tools/package.xml", "platform-tools", "35.0.0"),
                ("platforms/android-35/package.xml", "platforms;android-35", "35.0.0"),
                ("build-tools/35.0.0/package.xml", "build-tools;35.0.0", "35.0.0"),
                ("ndk/27.2.12479018/package.xml", "ndk;27.2.12479018", "27.2.12479018"),
                ("cmake/3.22.1/package.xml", "cmake;3.22.1", "3.22.1"),
            )
            for relative, sdk_path, version in package_paths:
                path = sdk / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(
                    f'<repository><localPackage path="{sdk_path}"><type-details>'
                    f'<revision><major>1</major><minor>2</minor><micro>3</micro></revision>'
                    '</type-details><uses-license ref="android-sdk-license"/></localPackage></repository>',
                    encoding="utf-8",
                )

            reports = {}
            report_text = {
                "build.txt": "classpath\n+--- org.example:demo-lib:1.2.3\n",
                "runtime.txt": "releaseRuntimeClasspath\n\\--- org.example:demo-lib:1.2.3\n",
                "test.txt": "debugAndroidTestRuntimeClasspath\n\\--- org.example:demo-lib:1.2.3 (c)\n",
                "tools.txt": (
                    "source_sha=" + "a" * 40 + "\n"
                    "rustc 1.87.0\ncargo 1.87.0\n"
                    'openjdk version "17.0.12"\nGradle 8.9\ncmake version 3.22.1\n'
                    "ANDROID_NDK_VERSION=27.2.12479018\n"
                    "ANDROID_PLATFORM=android-35\nANDROID_BUILD_TOOLS=35.0.0\n"
                    "ANDROID_CMAKE=3.22.1\n"
                ),
            }
            for filename, text in report_text.items():
                path = root / filename
                path.write_text(text, encoding="utf-8")
                reports[filename] = path

            summary = MODULE.collect(
                cache,
                sdk,
                reports["build.txt"],
                reports["runtime.txt"],
                reports["test.txt"],
                reports["tools.txt"],
                out,
            )
            inventory_path = out / "android-component-license-inventory.tsv"
            lines = inventory_path.read_text(encoding="utf-8").splitlines()
            self.assertGreater(len(lines), 5)
            self.assertEqual(summary["source_sha"], "a" * 40)
            self.assertEqual(summary["review_status"], "OPEN_PENDING_INDEPENDENT_REVIEW")
            self.assertTrue(
                any("unsafe ZIP member paths omitted" in item for item in summary["unresolved_items"]),
                summary["unresolved_items"],
            )
            self.assertTrue(
                any("conflicting Gradle cache hash variants" in item for item in summary["unresolved_items"]),
                summary["unresolved_items"],
            )
            inventory_text = inventory_path.read_text(encoding="utf-8")
            self.assertIn("_WITH_CACHE_COLLISION", inventory_text)
            self.assertEqual(summary["android_sdk_packages_found"], 5)
            with ZipFile(out / "android-component-license-files.zip") as archive:
                self.assertIsNone(archive.testzip())
                self.assertTrue(any(name.endswith("META-INF/LICENSE") for name in archive.namelist()))
                self.assertTrue(all(info.date_time == (1980, 1, 1, 0, 0, 0) for info in archive.infolist()))
            metadata = json.loads((out / "android-component-license-summary.json").read_text(encoding="utf-8"))
            self.assertEqual(metadata["review_status"], "OPEN_PENDING_INDEPENDENT_REVIEW")
            self.assertEqual(metadata["resolved_gradle_coordinates"], 1)
            self.assertEqual(metadata["android_sdk_packages_missing"], [])

    def test_per_file_cap_after_a_copied_license_is_reported_as_partial(self):
        texts, status, omissions = self._collect_fixture_members([
            ("META-INF/LICENSE", b"small synthetic license"),
            ("META-INF/NOTICE.txt", b"N" * (MODULE.MAX_LICENSE_FILE_BYTES + 1)),
        ])
        self.assertEqual(len(texts), 1)
        self.assertTrue(any(name.endswith("/META-INF/LICENSE") for name, _ in texts))
        self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_PARTIALLY_COPIED_WITH_LIMIT_OMISSIONS")
        self.assertTrue(any("META-INF/NOTICE.txt" in item and "per-file size cap" in item for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_file_count_cap_records_omitted_license_members(self):
        members = [
            (f"META-INF/LICENSE-{index:02d}.txt", b"x")
            for index in range(MODULE.MAX_LICENSE_FILES_PER_COMPONENT + 40)
        ]
        texts, status, omissions = self._collect_fixture_members(members)
        self.assertEqual(len(texts), MODULE.MAX_LICENSE_FILES_PER_COMPONENT)
        self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_PARTIALLY_COPIED_WITH_LIMIT_OMISSIONS")
        self.assertTrue(any("LICENSE-24.txt" in item and "file-count cap" in item for item in omissions))
        self.assertEqual(len(omissions), MODULE.MAX_LICENSE_OMISSION_SAMPLES + 1)
        self.assertIn("file-count=40", omissions[-1])
        self.assertIn("path samples capped at 16", omissions[-1])
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_aggregate_byte_cap_records_later_notice_after_filling_budget(self):
        members = [
            (f"META-INF/LICENSE-{index:02d}.txt", b"L" * MODULE.MAX_LICENSE_FILE_BYTES)
            for index in range(4)
        ]
        members.append(("META-INF/NOTICE.txt", b"later notice"))
        texts, status, omissions = self._collect_fixture_members(members)
        self.assertEqual(len(texts), 4)
        self.assertEqual(sum(len(data) for _, data in texts), MODULE.MAX_COMPONENT_LICENSE_BYTES)
        self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_PARTIALLY_COPIED_WITH_LIMIT_OMISSIONS")
        self.assertTrue(any("META-INF/NOTICE.txt" in item and "aggregate-byte cap" in item for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_member_count_preflight_does_not_trust_forged_eocd_count(self):
        with tempfile.TemporaryDirectory() as temp:
            archive_path = Path(temp) / "forged-count.jar"
            with ZipFile(archive_path, "w", ZIP_DEFLATED) as archive:
                for index in range(6):
                    archive.writestr(f"META-INF/INDEX-{index}.txt", b"irrelevant")
            with archive_path.open("r+b") as handle:
                contents = handle.read()
                eocd_position = contents.rfind(b"PK\x05\x06")
                self.assertGreaterEqual(eocd_position, 0)
                handle.seek(eocd_position + 8)
                handle.write((1).to_bytes(2, "little"))
                handle.write((1).to_bytes(2, "little"))
            self.assertEqual(MODULE.zip_archive_member_count(archive_path, 4), 5)

    def test_oversized_compressed_archive_is_skipped_and_unresolved(self):
        with patch.object(MODULE, "MAX_COMPRESSED_ARCHIVE_BYTES", 64):
            texts, status, omissions = self._collect_fixture_members([
                ("META-INF/LICENSE", b"synthetic license text"),
            ])
        self.assertEqual(texts, [])
        self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_OMITTED_BY_ARCHIVE_SCAN_TRUNCATED")
        self.assertTrue(any(
            "archive file omitted by no-follow cache traversal" in item
            and "regular file size cap 64 bytes exceeded" in item
            for item in omissions
        ))
        self.assertTrue(any("exact uninspected LICENSE/NOTICE omission count is unknown" in item for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_member_scan_cap_skips_archive_with_license_and_notice_beyond_irrelevant_entries(self):
        members = [
            (f"META-INF/INDEX-{index:02d}.txt", b"irrelevant metadata")
            for index in range(4)
        ]
        members.extend([
            ("META-INF/LICENSE", b"license beyond scan cap"),
            ("META-INF/NOTICE.txt", b"notice beyond scan cap"),
        ])
        with patch.object(MODULE, "MAX_ZIP_MEMBERS_PER_COMPONENT", 4):
            texts, status, omissions = self._collect_fixture_members(members)
        self.assertEqual(texts, [])
        self.assertEqual(status, "LICENSE_OR_NOTICE_TEXT_OMITTED_BY_ARCHIVE_SCAN_TRUNCATED")
        self.assertTrue(any("ZIP member scan cap 4" in item for item in omissions))
        self.assertTrue(any("exact uninspected LICENSE/NOTICE omission count is unknown" in item for item in omissions))
        self.assertFalse(any("file-count=" in item for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_forged_small_uncompressed_size_cannot_expand_zip_member_unbounded(self):
        with tempfile.TemporaryDirectory() as temp:
            archive_path = Path(temp) / "forged-size.jar"
            with ZipFile(archive_path, "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/LICENSE", b"\x00" * (8 * 1024 * 1024))

            with ZipFile(archive_path) as archive:
                member = archive.getinfo("META-INF/LICENSE")
                local_header = member.header_offset
                central_header = archive.start_dir

            with archive_path.open("r+b") as handle:
                self.assertGreaterEqual(local_header, 0)
                self.assertGreaterEqual(central_header, 0)
                handle.seek(local_header + 22)
                handle.write((0).to_bytes(4, "little"))
                handle.seek(central_header + 24)
                handle.write((0).to_bytes(4, "little"))

            original_read = ZipExtFile.read
            requested_sizes = []

            def bounded_read(member, size=-1):
                requested_sizes.append(size)
                self.assertGreater(size, 0)
                self.assertLessEqual(size, MODULE.MAX_ZIP_MEMBER_READ_CHUNK_BYTES)
                return original_read(member, size)

            module_dir = (
                Path(temp) / "cache" / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            )
            module_dir.mkdir(parents=True)
            cached_archive = module_dir / archive_path.name
            cached_archive.write_bytes(archive_path.read_bytes())

            with patch.object(ZipExtFile, "read", bounded_read):
                texts, status, omissions = MODULE.collect_license_texts(
                    Path(temp) / "cache", "org.example", "demo-lib", "1.2.3"
                )

        self.assertEqual(texts, [])
        self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
        self.assertTrue(requested_sizes)
        self.assertTrue(any("META-INF/LICENSE" in item for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_unreadable_notice_after_license_keeps_component_unresolved(self):
        with tempfile.TemporaryDirectory() as temp:
            module_dir = (
                Path(temp) / "cache" / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            )
            module_dir.mkdir(parents=True)
            archive_path = module_dir / "demo-lib-1.2.3.jar"
            with ZipFile(archive_path, "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/LICENSE", b"readable synthetic license")
                archive.writestr("META-INF/NOTICE.txt", b"encrypted synthetic notice")

            with ZipFile(archive_path) as archive:
                members = archive.infolist()
                self.assertEqual(len(members), 2)
                local_headers = [member.header_offset for member in members]
                central_headers = []
                central_position = archive.start_dir
                for _member in members:
                    archive.fp.seek(central_position)
                    central_entry = archive.fp.read(46)
                    self.assertEqual(len(central_entry), 46)
                    central_headers.append(central_position)
                    filename_length = int.from_bytes(central_entry[28:30], "little")
                    extra_length = int.from_bytes(central_entry[30:32], "little")
                    comment_length = int.from_bytes(central_entry[32:34], "little")
                    central_position += 46 + filename_length + extra_length + comment_length

            with archive_path.open("r+b") as handle:
                handle.seek(local_headers[1] + 6)
                local_flags = int.from_bytes(handle.read(2), "little")
                handle.seek(local_headers[1] + 6)
                handle.write((local_flags | 1).to_bytes(2, "little"))
                handle.seek(central_headers[1] + 8)
                central_flags = int.from_bytes(handle.read(2), "little")
                handle.seek(central_headers[1] + 8)
                handle.write((central_flags | 1).to_bytes(2, "little"))

            texts, status, omissions = MODULE.collect_license_texts(
                Path(temp) / "cache", "org.example", "demo-lib", "1.2.3"
            )

        self.assertEqual(len(texts), 1)
        self.assertTrue(any(name.endswith("/META-INF/LICENSE") for name, _ in texts))
        self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
        self.assertTrue(any("META-INF/NOTICE.txt" in item and "RuntimeError" in item for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_corrupt_deflate_license_member_is_recorded_as_unresolved(self):
        with tempfile.TemporaryDirectory() as temp:
            module_dir = (
                Path(temp) / "cache" / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            )
            module_dir.mkdir(parents=True)
            archive_path = module_dir / "demo-lib-1.2.3.jar"
            with ZipFile(archive_path, "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/LICENSE", b"synthetic deflate license " * 128)

            with ZipFile(archive_path) as archive:
                member = archive.getinfo("META-INF/LICENSE")
                local_header_offset = member.header_offset
                archive.fp.seek(local_header_offset)
                local_header = archive.fp.read(30)
                self.assertEqual(local_header[:4], b"PK\x03\x04")
                filename_length = int.from_bytes(local_header[26:28], "little")
                extra_length = int.from_bytes(local_header[28:30], "little")
                data_offset = local_header_offset + 30 + filename_length + extra_length
                self.assertGreater(member.compress_size, 0)

            with archive_path.open("r+b") as handle:
                handle.seek(data_offset)
                handle.write(b"\xff" * min(16, member.compress_size))

            texts, status, omissions = MODULE.collect_license_texts(
                Path(temp) / "cache", "org.example", "demo-lib", "1.2.3"
            )

        self.assertEqual(texts, [])
        self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
        self.assertTrue(any("META-INF/LICENSE" in item and "error" in item.lower() for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_symlinked_cache_archives_and_directories_are_bounded_omissions(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            version_dir = root / "cache" / "org.example" / "demo-lib" / "1.2.3"
            hash_dir = version_dir / "hash-a"
            hash_dir.mkdir(parents=True)

            regular_archive = hash_dir / "a-regular-license.jar"
            with ZipFile(regular_archive, "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/LICENSE", "regular cached license text")

            external_archive = root / "outside-notice.jar"
            with ZipFile(external_archive, "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/NOTICE.txt", "external symlink NOTICE must not be followed")
            symlink_archive = hash_dir / "b-symlinked-notice.jar"
            symlink_archive.symlink_to(external_archive)

            external_directory = root / "outside-cache-directory"
            external_directory.mkdir()
            nested_archive = external_directory / "nested-notice.zip"
            with ZipFile(nested_archive, "w", ZIP_DEFLATED) as archive:
                archive.writestr("META-INF/NOTICE.txt", "external directory NOTICE must not be followed")
            symlink_directory = hash_dir / "c-symlinked-cache"
            symlink_directory.symlink_to(external_directory, target_is_directory=True)

            texts, status, omissions = MODULE.collect_license_texts(
                root / "cache", "org.example", "demo-lib", "1.2.3"
            )

        self.assertEqual(len(texts), 1)
        self.assertTrue(any(name.endswith("META-INF/LICENSE") for name, _ in texts))
        returned_text = b"\\n".join(data for _, data in texts)
        self.assertNotIn(b"external symlink NOTICE", returned_text)
        self.assertNotIn(b"external directory NOTICE", returned_text)
        self.assertEqual(
            status,
            "LICENSE_OR_NOTICE_TEXT_PARTIALLY_COPIED_WITH_ARCHIVE_SCAN_TRUNCATED",
        )
        self.assertTrue(any("b-symlinked-notice.jar" in item for item in omissions), omissions)
        self.assertTrue(any("c-symlinked-cache" in item for item in omissions), omissions)
        self.assertTrue(any("Gradle cache symlink omissions: count=2" in item for item in omissions), omissions)
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_cached_archive_file_count_cap_stops_and_marks_scan_unresolved(self):
        with tempfile.TemporaryDirectory() as temp:
            module_dir = (
                Path(temp) / "cache" / "org.example" / "demo-lib" / "1.2.3" / "hash-a"
            )
            module_dir.mkdir(parents=True)
            for index in range(3):
                (module_dir / f"empty-{index}.jar").write_bytes(b"")

            with patch.object(MODULE, "MAX_ARCHIVE_FILES_PER_COMPONENT", 2):
                texts, status, omissions = MODULE.collect_license_texts(
                    Path(temp) / "cache", "org.example", "demo-lib", "1.2.3"
                )

        self.assertEqual(texts, [])
        self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
        self.assertTrue(any("archive-file scan cap 2" in item for item in omissions))
        self.assertTrue(any("exact uninspected LICENSE/NOTICE omission count is unknown" in item for item in omissions))
        self.assertTrue(MODULE.row_needs_independent_disposition({
            "license_declared": "MIT",
            "license_text_status": status,
        }))

    def test_symlinked_group_artifact_and_version_ancestors_are_rejected_without_reads(self):
        for ancestor in ("group", "artifact", "version"):
            with self.subTest(ancestor=ancestor), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                cache = root / "cache"
                outside = root / "outside-coordinate"
                if ancestor == "group":
                    cache.mkdir()
                    (cache / "org.example").symlink_to(outside, target_is_directory=True)
                    external_version = outside / "demo-lib" / "1.2.3"
                elif ancestor == "artifact":
                    (cache / "org.example").mkdir(parents=True)
                    (cache / "org.example" / "demo-lib").symlink_to(
                        outside, target_is_directory=True
                    )
                    external_version = outside / "1.2.3"
                else:
                    (cache / "org.example" / "demo-lib").mkdir(parents=True)
                    (cache / "org.example" / "demo-lib" / "1.2.3").symlink_to(
                        outside, target_is_directory=True
                    )
                    external_version = outside

                hash_dir = external_version / "hash-a"
                hash_dir.mkdir(parents=True)
                (hash_dir / "demo-lib-1.2.3.pom").write_text(
                    "<project><licenses><license><name>EXTERNAL-MIT</name></license></licenses></project>",
                    encoding="utf-8",
                )
                for suffix in (".jar", ".aar", ".zip"):
                    with ZipFile(hash_dir / f"external{suffix}", "w", ZIP_DEFLATED) as archive:
                        archive.writestr(
                            "META-INF/LICENSE",
                            f"external {ancestor} LICENSE bytes must not be read",
                        )
                        archive.writestr(
                            "META-INF/NOTICE.txt",
                            f"external {ancestor} NOTICE bytes must not be read",
                        )

                with (
                    patch.object(MODULE.ET, "parse", wraps=MODULE.ET.parse) as parse_pom,
                    patch.object(MODULE, "ZipFile", wraps=ZipFile) as open_archive,
                ):
                    declared, urls, pom_hash, pom_source = MODULE.pom_license_metadata(
                        cache, "org.example", "demo-lib", "1.2.3"
                    )
                    texts, status, omissions = MODULE.collect_license_texts(
                        cache, "org.example", "demo-lib", "1.2.3"
                    )

                self.assertEqual(declared, "NOASSERTION")
                self.assertEqual(pom_hash, "")
                self.assertIn("POM_SCAN_INCOMPLETE", pom_source)
                self.assertEqual(texts, [])
                self.assertIn("ARCHIVE_SCAN_TRUNCATED", status)
                self.assertTrue(any("symlink" in item.lower() for item in omissions), omissions)
                self.assertTrue(MODULE.row_needs_independent_disposition({
                    "license_declared": declared,
                    "license_text_status": status,
                }))
                parse_pom.assert_not_called()
                open_archive.assert_not_called()

    def test_parent_pom_inheritance_rejects_symlinked_group_ancestor(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cache = root / "cache"
            child_pom_dir = cache / "com.child" / "child-lib" / "1.0.0" / "hash-a"
            child_pom_dir.mkdir(parents=True)
            (child_pom_dir / "child-lib-1.0.0.pom").write_text(
                "<project><parent><groupId>org.parent</groupId>"
                "<artifactId>parent-lib</artifactId><version>9.0.0</version></parent></project>",
                encoding="utf-8",
            )

            outside_parent = root / "outside-parent"
            parent_pom_dir = outside_parent / "parent-lib" / "9.0.0" / "hash-a"
            parent_pom_dir.mkdir(parents=True)
            (parent_pom_dir / "parent-lib-9.0.0.pom").write_text(
                "<project><licenses><license><name>EXTERNAL-PARENT-MIT</name></license></licenses></project>",
                encoding="utf-8",
            )
            (cache / "org.parent").symlink_to(outside_parent, target_is_directory=True)

            with patch.object(
                MODULE.ET, "fromstring", wraps=MODULE.ET.fromstring
            ) as parse_pom:
                declared, urls, pom_hash, source = MODULE.pom_license_metadata(
                    cache, "com.child", "child-lib", "1.0.0"
                )

        self.assertEqual(declared, "NOASSERTION")
        self.assertEqual(len(pom_hash), 64)
        self.assertIn("PARENT_CHAIN_UNRESOLVED", source)
        self.assertIn("POM_SCAN_INCOMPLETE", source)
        self.assertEqual(parse_pom.call_count, 1)

    def test_missing_cache_metadata_is_recorded_not_hidden(self):
        with tempfile.TemporaryDirectory() as temp:
            cache = Path(temp)
            declared, urls, pom_hash, source = MODULE.pom_license_metadata(
                cache, "absent.group", "missing-artifact", "9.9.9"
            )
            texts, status, omissions = MODULE.collect_license_texts(
                cache, "absent.group", "missing-artifact", "9.9.9"
            )
        self.assertEqual(declared, "NOASSERTION")
        self.assertEqual(source, "POM_NOT_FOUND")
        self.assertEqual(texts, [])
        self.assertEqual(status, "ARTIFACT_CACHE_DIRECTORY_NOT_FOUND")


if __name__ == "__main__":
    unittest.main(verbosity=2)
