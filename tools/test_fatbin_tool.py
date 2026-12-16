#!/usr/bin/env python3
"""Synthetic/unit tests; opt-in NVIDIA roundtrip with NVSASM_CUDA_BIN set."""
from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location("fatbin_tool", Path(__file__).with_name("fatbin_tool.py"))
fat = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fat)


def fatbin(payload=b"opaque payload!!"):
    return struct.pack("<IHHQ", fat.FAT_MAGIC, 1, 16, len(payload)) + payload


def elf(sections=(), *, cubin=False, flags=0x00500550, osabi=None, abi=None):
    """Original, minimal ELF fixtures; no downloaded/vendor binary fixtures."""
    osabi = (0x33 if cubin else 0) if osabi is None else osabi
    abi = (7 if cubin else 0) if abi is None else abi
    rows = [(0,) * 10]
    names = bytearray(b"\0.shstrtab\0")
    name_offsets = []
    for name, _data in sections:
        name_offsets.append(len(names))
        names.extend(name.encode("ascii") + b"\0")
    body = bytearray(64)
    names_offset = len(body)
    body.extend(names)
    rows.append((1, 3, 0, 0, names_offset, len(names), 0, 0, 1, 0))
    for name_offset, (_name, data) in zip(name_offsets, sections):
        body.extend(bytes((-len(body)) % 8))
        offset = len(body)
        body.extend(data)
        rows.append((name_offset, 1, 0, 0, offset, len(data), 0, 0, 8, 0))
    body.extend(bytes((-len(body)) % 8))
    shoff = len(body)
    for row in rows:
        body.extend(fat.SECTION_HEADER.pack(*row))
    ident = b"\x7fELF\x02\x01\x01" + bytes((osabi, abi)) + bytes(7)
    body[:64] = fat.ELF_HEADER.pack(ident, 2 if cubin else 3, 190 if cubin else 62,
                                     1, 0, 0, shoff, flags if cubin else 0,
                                     64, 0, 0, 64, len(rows), 1)
    return bytes(body)


def patch(data, offset, fmt, value):
    changed = bytearray(data)
    struct.pack_into(fmt, changed, offset, value)
    return bytes(changed)


class FatbinTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="fatbin-tests-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.input = self.root / "input.bin"
        self.output = self.root / "out"
        self.cubin = elf(((".text.test", bytes(16)),), cubin=True)

    def write_input(self, data):
        self.input.write_bytes(data)
        return self.input

    def run_cli(self, command, *args):
        stdout, stderr = io.StringIO(), io.StringIO()
        with redirect_stdout(stdout), redirect_stderr(stderr):
            status = fat.main([command, str(self.input), "--output-dir", str(self.output), *args])
        return status, stdout.getvalue(), stderr.getvalue()

    def parse(self, data, kind="shared"):
        self.write_input(data)
        with fat.CheckedFile(self.input) as source:
            return fat.parse_elf(source, kind)

    def inventory(self):
        return json.loads((self.output / "inventory.json").read_text(encoding="utf-8"))

    def assert_failed(self, result, text=None):
        status, stdout, stderr = result
        self.assertEqual(status, 1, (stdout, stderr))
        self.assertEqual(stdout, "")
        report = json.loads(stderr)
        self.assertEqual(report["status"], "error")
        if text:
            self.assertIn(text, report["error"])
        self.assertFalse((self.output / "inventory.json").exists())

    def test_multiple_containers_and_sections_are_preserved(self):
        one, two, three = fatbin(b"one"), fatbin(b"second"), fatbin(b"third")
        joined = one + bytes((-len(one)) % 8) + two
        data = elf(((".nv_fatbin", joined), ("__nv_relfatbin", three)))
        self.write_input(data)
        status, stdout, stderr = self.run_cli("extract-fatbin")
        self.assertEqual((status, stderr), (0, ""))
        self.assertEqual(json.loads(stdout)["outputs"], 3)
        inventory = self.inventory()
        self.assertEqual(inventory["input"]["sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual([row["section_index"] for row in inventory["outputs"]], [2, 2, 3])
        for index, expected in enumerate((one, two, three)):
            name = f"fatbin_{index:04d}.fatbin"
            self.assertEqual((self.output / name).read_bytes(), expected)
            self.assertEqual(inventory["outputs"][index]["sha256"], hashlib.sha256(expected).hexdigest())
        self.assertFalse(any(item.name.startswith(".work-") for item in self.output.iterdir()))

    def test_all_supported_section_spellings(self):
        for name in sorted(fat.FAT_SECTIONS):
            with self.subTest(name=name):
                self.output = self.root / name
                self.write_input(elf(((name, fatbin()),)))
                self.assertEqual(self.run_cli("extract-fatbin")[0], 0)

    def test_no_arbitrary_magic_scan_or_wrapper_dereference(self):
        for name in (".data", ".nvFatBinSegment", ".nv_fatbin.extra"):
            with self.subTest(name=name):
                self.output = self.root / name
                self.write_input(elf(((name, fatbin()),)))
                self.assert_failed(self.run_cli("extract-fatbin"), "no supported raw fatbin section")

    def test_empty_section_fails(self):
        self.write_input(elf(((".nv_fatbin", b""),)))
        self.assert_failed(self.run_cli("extract-fatbin"), "nonempty")

    def test_bad_fatbin_headers_and_ranges(self):
        base = fatbin()
        variants = [patch(base, 0, "<I", 0), patch(base, 4, "<H", 2),
                    patch(base, 6, "<H", 24), patch(base, 8, "<Q", 0),
                    patch(base, 8, "<Q", 2**64 - 1), base[:-1], base + b"trailing", b"\0" * 16]
        for index, variant in enumerate(variants):
            with self.subTest(index=index):
                self.output = self.root / str(index)
                self.write_input(elf(((".nv_fatbin", variant),)))
                self.assert_failed(self.run_cli("extract-fatbin"))

    def test_fatbin_alignment_is_checked(self):
        blob = fatbin(b"odd")
        self.write_input(elf(((".nv_fatbin", blob + b"X" * 5 + fatbin()),)))
        self.assert_failed(self.run_cli("extract-fatbin"), "alignment")

    def test_all_sections_validate_before_any_output(self):
        self.write_input(elf(((".nv_fatbin", fatbin()), ("__nv_relfatbin", b"bad"))))
        self.assert_failed(self.run_cli("extract-fatbin"))
        self.assertEqual(list(self.output.iterdir()), [])

    def test_malformed_elf_headers(self):
        base = elf(((".nv_fatbin", fatbin()),))
        variants = [b"", b"bad", b"\0" * 64, patch(base, 4, "B", 1), patch(base, 5, "B", 2),
                    patch(base, 6, "B", 0), patch(base, 16, "<H", 2), patch(base, 18, "<H", 183),
                    patch(base, 20, "<I", 0), patch(base, 40, "<Q", 2**64 - 1),
                    patch(base, 52, "<H", 63), patch(base, 58, "<H", 63),
                    patch(base, 60, "<H", 0), patch(base, 60, "<H", 0xFFFF),
                    patch(base, 62, "<H", 0xFFFF)]
        for index, variant in enumerate(variants):
            with self.subTest(index=index):
                with self.assertRaises((fat.FormatError, OSError)):
                    self.parse(variant)

    def test_malformed_section_metadata(self):
        base = elf(((".nv_fatbin", fatbin()),))
        shoff = struct.unpack_from("<Q", base, 40)[0]
        variants = [patch(base, shoff, "<I", 1), patch(base, shoff + 64, "<I", 0xFFFFFFFF),
                    patch(base, shoff + 64 + 32, "<Q", fat.MAX_NAMES + 1),
                    patch(base, shoff + 128 + 24, "<Q", 2**64 - 1),
                    patch(base, shoff + 128 + 24, "<Q", 1),
                    patch(base, shoff + 128 + 32, "<Q", 2**64 - 1),
                    patch(base, shoff + 128 + 48, "<Q", 3)]
        for index, variant in enumerate(variants):
            with self.subTest(index=index), self.assertRaises(fat.FormatError):
                self.parse(variant)

    def test_compressed_and_nobits_fat_sections_rejected(self):
        base = elf(((".nv_fatbin", fatbin()),))
        shoff = struct.unpack_from("<Q", base, 40)[0]
        for index, variant in enumerate((patch(base, shoff + 128 + 8, "<Q", 0x800),
                                         patch(base, shoff + 128 + 4, "<I", 8))):
            self.output = self.root / str(index)
            self.write_input(variant)
            self.assert_failed(self.run_cli("extract-fatbin"), "SHT_PROGBITS")

    def test_program_ranges_checked(self):
        base = elf()
        base = patch(base, 32, "<Q", 2**64 - 1)
        base = patch(base, 54, "<H", 56)
        base = patch(base, 56, "<H", 1)
        with self.assertRaises(fat.FormatError):
            self.parse(base)

    def test_non_ascii_names_rejected(self):
        base = elf(((".nv_fatbin", fatbin()),))
        with self.assertRaises(fat.FormatError):
            self.parse(base.replace(b".nv_fatbin", b"\xffnv_fatbin"))

    def test_existing_directory_and_file_are_never_overwritten(self):
        self.write_input(elf(((".nv_fatbin", fatbin()),)))
        self.output.mkdir()
        self.assert_failed(self.run_cli("extract-fatbin"))
        self.assertEqual(list(self.output.iterdir()), [])
        self.output = self.root / "existing.txt"
        self.output.write_bytes(b"sentinel")
        self.assert_failed(self.run_cli("extract-fatbin"))
        self.assertEqual(self.output.read_bytes(), b"sentinel")

    def test_output_same_as_input_is_rejected(self):
        data = elf(((".nv_fatbin", fatbin()),))
        self.write_input(data)
        self.output = self.input
        self.assert_failed(self.run_cli("extract-fatbin"))
        self.assertEqual(self.input.read_bytes(), data)

    def test_copy_uses_exclusive_creation(self):
        self.write_input(b"data")
        destination = self.root / "existing.bin"
        destination.write_bytes(b"original")
        with fat.CheckedFile(self.input) as source:
            with self.assertRaises(FileExistsError):
                source.copy(0, 4, destination)
        self.assertEqual(destination.read_bytes(), b"original")

    def test_symlink_output_is_not_followed(self):
        self.write_input(elf(((".nv_fatbin", fatbin()),)))
        target = self.root / "target"
        target.mkdir()
        try:
            self.output.symlink_to(target, target_is_directory=True)
        except OSError:
            self.skipTest("symlink creation unavailable")
        self.assert_failed(self.run_cli("extract-fatbin"))
        self.assertEqual(list(target.iterdir()), [])

    def test_checked_file_limits_and_ranges(self):
        self.write_input(b"12345")
        with self.assertRaises(fat.FormatError):
            fat.CheckedFile(self.input, limit=4)
        with fat.CheckedFile(self.input) as source:
            for offset, size in ((-1, 1), (0, -1), (5, 1), (2**64, 1)):
                with self.assertRaises(fat.FormatError):
                    source.read(offset, size)

    def test_input_symlink_and_directory_are_rejected(self):
        target = self.root / "target.bin"
        target.write_bytes(b"data")
        try:
            self.input.symlink_to(target)
        except OSError:
            self.skipTest("symlink creation unavailable")
        with self.assertRaises(fat.FormatError):
            fat.CheckedFile(self.input)
        with self.assertRaises(fat.FormatError):
            fat.CheckedFile(self.root)

    @unittest.skipUnless(hasattr(os, "mkfifo"), "FIFO test requires POSIX")
    def test_fifo_rejected_without_blocking(self):
        os.mkfifo(self.input)
        with self.assertRaises(fat.FormatError):
            fat.CheckedFile(self.input)

    def test_changed_input_detected(self):
        self.write_input(b"initial")
        with fat.CheckedFile(self.input) as source:
            self.input.write_bytes(b"changed size")
            with self.assertRaises(fat.FormatError):
                source.check_unchanged()

    def test_image_count_bound(self):
        self.write_input(elf(((".nv_fatbin", fatbin() + fatbin()),)))
        with mock.patch.object(fat, "MAX_IMAGES", 1):
            self.assert_failed(self.run_cli("extract-fatbin"), "too many")

    def test_exact_observed_abi7_abi8_targets_keep_suffix(self):
        for (osabi, abi, flags), expected in fat.OBSERVED_TARGETS.items():
            with self.subTest(target=expected):
                info = self.parse(elf(cubin=True, flags=flags, osabi=osabi, abi=abi), "cubin")
                self.assertEqual(fat.cubin_target(info, None), (expected, "exact-observed-header"))
                self.assertEqual(fat.cubin_target(info, expected)[0], expected)
                if expected.endswith("a"):
                    with self.assertRaises(fat.FormatError):
                        fat.cubin_target(info, expected[:-1])

    def test_unknown_flags_require_explicit_matching_target(self):
        info = self.parse(elf(cubin=True, flags=0x105A055A), "cubin")
        with self.assertRaises(fat.FormatError):
            fat.cubin_target(info, None)
        self.assertEqual(fat.cubin_target(info, "sm_90a"), ("sm_90a", "explicit-generation-only"))
        for target in ("sm_80", "90", "sm90", "sm_90,foo=bar", "sm_90aa", "../sm_90"):
            with self.subTest(target=target), self.assertRaises(fat.FormatError):
                fat.cubin_target(info, target)

    def test_cubin_toolkit_e_version_is_preserved(self):
        data = patch(self.cubin, 20, "<I", 111)
        self.assertEqual(self.parse(data, "cubin")["elf_version"], 111)
        with self.assertRaises(fat.FormatError):
            self.parse(patch(elf(), 20, "<I", 111), "shared")
        with self.assertRaises(fat.FormatError):
            self.parse(patch(data, 6, "B", 2), "cubin")

    def test_cubin_exact_nonexec_alias_only(self):
        base = elf(((".nv.constant3", bytes(16)), (".nv.merc.nv.constant.user", bytes(16))),
                   cubin=True, osabi=0x41, abi=8, flags=0x0600780A)
        shoff = struct.unpack_from("<Q", base, 40)[0]
        payload_offset = struct.unpack_from("<Q", base, shoff + 2 * 64 + 24)[0]
        alias = patch(base, shoff + 3 * 64 + 24, "<Q", payload_offset)
        info = self.parse(alias, "cubin")
        self.assertEqual(info["sections"][2]["offset"], info["sections"][3]["offset"])
        invalid = [patch(alias, shoff + 3 * 64 + 24, "<Q", payload_offset + 8),
                   patch(alias, shoff + 3 * 64 + 32, "<Q", 8),
                   patch(alias, shoff + 3 * 64 + 8, "<Q", 4),
                   patch(alias, shoff + 2 * 64 + 8, "<Q", 4),
                   patch(patch(alias, shoff + 3 * 64 + 24, "<Q", 0), shoff + 3 * 64 + 32, "<Q", 64)]
        for index, variant in enumerate(invalid):
            with self.subTest(index=index), self.assertRaises(fat.FormatError):
                self.parse(variant, "cubin")
        host_alias = patch(patch(alias, 16, "<H", 3), 18, "<H", 62)
        host_alias = patch(patch(host_alias, 7, "B", 0), 8, "B", 0)
        with self.assertRaises(fat.FormatError):
            self.parse(host_alias, "shared")

    def test_unknown_abi_and_wrong_machine_are_rejected(self):
        for data in (elf(cubin=True, abi=9), elf(cubin=True, osabi=0),
                     elf(cubin=True, osabi=0x41, abi=8), elf(cubin=True, flags=120),
                     elf(cubin=False)):
            with self.assertRaises(fat.FormatError):
                self.parse(data, "cubin")

    def test_list_preflight_rejects_unsafe_and_ambiguous_names(self):
        self.assertEqual(fat.listed_cubins("ELF file    1: input.1.sm_80.cubin\n"), ["input.1.sm_80.cubin"])
        for listing in ("", "ELF file 1: ../bad.cubin", "ELF file 1: C:\\bad.cubin", "ELF file 1: /bad.cubin",
                        "ELF file 1: --bad.cubin", "ELF file 1: foo/../bad.cubin", "ELF file 1: CON.cubin",
                        "ELF file 1: a..cubin", "ELF file 0: a.cubin", "ELF file 1: input.cubin",
                        "ELF file 1: a.cubin\nELF file 2: A.cubin", "ELF file 1: a.cubin\nELF file 1: b.cubin",
                        "warning: unknown\nELF file 1: a.cubin"):
            with self.subTest(listing=listing), self.assertRaises(fat.ToolError):
                fat.listed_cubins(listing)

    def fake_tools(self, help_text, callback):
        def run(executable, arguments, cwd, timeout):
            self.assertEqual(timeout, 60.0)
            self.assertTrue((cwd / "input.bin").exists())
            if arguments == ["--help"]:
                return help_text
            return callback(arguments, cwd)
        self.addCleanup(mock.patch.stopall)
        mock.patch.object(fat, "resolve_tool", return_value="/trusted/nvidia-tool").start()
        return mock.patch.object(fat, "run_tool", side_effect=run).start()

    def test_mock_fatbinary_uses_verified_options_and_safe_fixed_names(self):
        self.input = self.root / "evil,profile=sm_10 input.cubin"
        self.write_input(self.cubin)
        def callback(arguments, cwd):
            self.assertEqual(arguments, ["--64", "--create", "created.fatbin", "--image=profile=sm_80,file=input.bin"])
            self.assertEqual((cwd / "input.bin").read_bytes(), self.cubin)
            (cwd / "created.fatbin").write_bytes(fatbin(self.cubin))
            return ""
        self.fake_tools("--64\n--create <file>\n--image=profile=<profile>,file=<file>\n", callback)
        self.assertEqual(self.run_cli("create-fatbin")[0], 0)
        self.assertEqual(self.inventory()["target"], "sm_80")
        self.assertEqual((self.output / "output.fatbin").read_bytes(), fatbin(self.cubin))

    def test_mock_cuobjdump_extracts_raw_fatbin_or_so(self):
        for index, data in enumerate((fatbin(self.cubin), elf(((".nv_fatbin", fatbin(self.cubin)),)))):
            with self.subTest(index=index):
                self.output = self.root / str(index)
                self.write_input(data)
                def callback(arguments, cwd):
                    if arguments == ["--list-elf", "input.bin"]:
                        return "ELF file    1: input.1.sm_80.cubin\n"
                    self.assertEqual(arguments, ["--extract-elf", "all", "input.bin"])
                    (cwd / "input.1.sm_80.cubin").write_bytes(self.cubin)
                    return "Extracting ELF file\n"
                self.fake_tools("--list-elf\n--extract-elf <name>\n", callback)
                self.assertEqual(self.run_cli("extract-cubin")[0], 0)
                self.assertEqual((self.output / "cubin_0000.cubin").read_bytes(), self.cubin)
                self.assertEqual(self.inventory()["outputs"][0]["elf"]["observed_target"], "sm_80")
                mock.patch.stopall()

    def test_help_must_confirm_tool_options(self):
        self.write_input(fatbin())
        runner = self.fake_tools("--extract-elf\n", lambda *_: "")
        self.assert_failed(self.run_cli("extract-cubin"), "--list-elf")
        self.assertEqual(runner.call_count, 1)

    def test_unsafe_listing_stops_before_extraction(self):
        self.write_input(fatbin())
        runner = self.fake_tools("--list-elf\n--extract-elf\n", lambda *_: "ELF file 1: ../bad.cubin\n")
        self.assert_failed(self.run_cli("extract-cubin"), "unsafe")
        self.assertEqual(runner.call_count, 2)

    def test_extraction_inventory_mismatch_fails(self):
        self.write_input(fatbin())
        def callback(arguments, cwd):
            if arguments[0] == "--list-elf":
                return "ELF file 1: one.cubin\n"
            (cwd / "unexpected.cubin").write_bytes(self.cubin)
            return ""
        self.fake_tools("--list-elf\n--extract-elf\n", callback)
        self.assert_failed(self.run_cli("extract-cubin"), "disagree")

    def test_tool_failure_status_and_no_success_inventory(self):
        self.write_input(fatbin())
        self.fake_tools("--list-elf\n--extract-elf\n", mock.Mock(side_effect=fat.ToolError("synthetic failure")))
        self.assert_failed(self.run_cli("extract-cubin"), "synthetic failure")

    def test_missing_tool_is_reported(self):
        self.write_input(fatbin())
        with mock.patch.object(fat.shutil, "which", return_value=None):
            self.assert_failed(self.run_cli("extract-cubin"), "not found")

    def test_timeout_value_is_bounded(self):
        for text in ("0", "-1", "inf", "nan", "601", "bad"):
            with self.subTest(text=text), self.assertRaises(Exception):
                fat.timeout_value(text)
        self.assertEqual(fat.timeout_value("2.5"), 2.5)

    def test_real_subprocess_timeout_exit_output_limit_and_no_shell(self):
        self.assertEqual(fat.run_tool(sys.executable, ["-I", "-c", "print('hello')"], self.root, 5).strip(), "hello")
        for code, timeout, message in (("raise SystemExit(4)", 5, "exited 4"),
                                       ("while True: pass", 0.1, "timeout"),
                                       ("import sys; sys.stdout.write('x' * 1100000)", 5, "exceeded")):
            with self.subTest(message=message), self.assertRaisesRegex(fat.ToolError, message):
                fat.run_tool(sys.executable, ["-I", "-c", code], self.root, timeout)
        marker = self.root / "should-not-exist"
        fat.run_tool(sys.executable, ["-I", "-c", "import sys; print(sys.argv[1])", f"; touch {marker}"], self.root, 5)
        self.assertFalse(marker.exists())


@unittest.skipUnless(os.environ.get("NVSASM_CUDA_BIN"), "set NVSASM_CUDA_BIN for an original NVIDIA integration sample")
class NvidiaIntegrationTests(unittest.TestCase):
    def test_original_shared_library_and_cubin_roundtrip(self):
        cuda = Path(os.environ["NVSASM_CUDA_BIN"]).resolve(strict=True)
        target = os.environ.get("NVSASM_TEST_ARCH", "sm_80")
        self.assertIn(target, ("sm_80", "sm_90", "sm_90a"),
                      "CUDA integration tests are restricted to A100/H100 targets")
        with tempfile.TemporaryDirectory(prefix="fatbin-real-") as temporary:
            root = Path(temporary)
            sample = root / "sample.cu"
            sample.write_text('extern "C" __global__ void original_add_one(int *p) { p[0] += 1; }\n', encoding="ascii")
            nvcc = str(cuda / "nvcc")
            cubin = root / "sample.cubin"
            shared = root / "sample.so"
            subprocess.run([nvcc, f"-arch={target}", "-cubin", str(sample), "-o", str(cubin)], cwd=root, check=True, timeout=120)
            subprocess.run([nvcc, f"-arch={target}", "-shared", "-Xcompiler=-fPIC", str(sample), "-o", str(shared)], cwd=root, check=True, timeout=120)
            def run(command, source, output, *extra):
                result = subprocess.run([sys.executable, "-I", str(Path(__file__).with_name("fatbin_tool.py")),
                                         command, str(source), "--output-dir", str(output), *extra],
                                        cwd=root, capture_output=True, text=True, timeout=180)
                self.assertEqual(result.returncode, 0, result.stderr)
                return json.loads((output / "inventory.json").read_text())
            created = root / "created"
            run("create-fatbin", cubin, created, "--fatbinary", str(cuda / "fatbinary"))
            extracted = root / "extracted"
            run("extract-cubin", created / "output.fatbin", extracted, "--cuobjdump", str(cuda / "cuobjdump"))
            self.assertEqual(cubin.read_bytes(), (extracted / "cubin_0000.cubin").read_bytes())
            raw = root / "raw"
            raw_inventory = run("extract-fatbin", shared, raw)
            direct = root / "direct"
            direct_inventory = run("extract-cubin", shared, direct, "--cuobjdump", str(cuda / "cuobjdump"))
            embedded_hashes = []
            for index, item in enumerate(raw_inventory["outputs"]):
                inventory = run("extract-cubin", raw / item["file"], root / f"embedded-{index}",
                                "--cuobjdump", str(cuda / "cuobjdump"))
                embedded_hashes.extend(row["sha256"] for row in inventory["outputs"])
            self.assertEqual(sorted(embedded_hashes), sorted(row["sha256"] for row in direct_inventory["outputs"]))


if __name__ == "__main__":
    unittest.main()
