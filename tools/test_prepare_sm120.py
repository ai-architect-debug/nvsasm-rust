"""Offline tests for SM120 preparation; no SSH, CUDA tools or GPU required."""
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("sm120_preparation", Path(__file__).with_name("prepare_sm120.py"))
prep = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prep)
SOURCE = b"// original demo\n.version 8.5\n.target sm_90a\n.address_size 64\n.visible .entry test() { ret; }\n"


class PreparationTests(unittest.TestCase):
    def test_only_directives_are_replaced(self):
        for target in ["sm_120", "sm_120a"]:
            data, provenance = prep.adapt_ptx(SOURCE, target, "8.7")
            self.assertEqual(data, SOURCE.replace(b".version 8.5", b".version 8.7").replace(b".target sm_90a", f".target {target}".encode()))
            self.assertEqual(provenance["original_target"], "sm_90a")

    def test_crlf_and_blank_lines_are_preserved(self):
        raw = SOURCE.replace(b".version", b"\n.version").replace(b"\n", b"\r\n")
        data, _ = prep.adapt_ptx(raw, "sm_120a", "8.7")
        self.assertEqual(data, raw.replace(b".version 8.5", b".version 8.7").replace(b".target sm_90a", b".target sm_120a"))

    def test_ambiguous_targets_are_rejected(self):
        for raw in [SOURCE + b".target sm_90a\n", SOURCE.replace(b"sm_90a", b"sm_90a, texmode_independent"), SOURCE.replace(b".version 8.5", b"// no version")]:
            with self.assertRaises(ValueError):
                prep.adapt_ptx(raw, "sm_120", "8.7")
        with self.assertRaises(ValueError):
            prep.adapt_ptx(SOURCE, "sm_120f", "8.7")

    def test_manifest_validation_and_source_snapshot(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "case.ptx").write_bytes(SOURCE)
            spec = {"schema_version": 1, "ptx_version": "8.7", "targets": ["sm_120", "sm_120a"],
                    "cases": [{"id": "case", "source": "case.ptx", "required_mnemonics": ["EXIT"], "ptxas_flags": []}]}
            manifest = root / "manifest.json"
            manifest.write_text(json.dumps(spec))
            _, inputs = prep.load_manifest(manifest, root)
            (root / "case.ptx").write_bytes(b"changed")
            self.assertEqual(inputs[0][1], SOURCE)
            spec["cases"][0]["source"] = "../escape.ptx"
            manifest.write_text(json.dumps(spec))
            with self.assertRaises(ValueError):
                prep.load_manifest(manifest, root)
            spec["cases"] = []
            manifest.write_text(json.dumps(spec))
            with self.assertRaises(ValueError):
                prep.load_manifest(manifest, root)

    def test_failed_compiler_does_not_count_as_replay_or_strict_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            case = {"id": "case", "source": "case.ptx", "required_mnemonics": ["EXIT"]}
            with patch.object(prep.subprocess, "run", return_value=subprocess.CompletedProcess([], 1, b"", b"invalid PTX")):
                result = prep.run_case(case, SOURCE, "sm_120", "8.7", root, "ptxas", "nvdisasm", "nvsasm")
            self.assertEqual(result["ptxas"]["status"], "failure")
            self.assertEqual(result["replay_compare"]["status"], "not_run")
            self.assertEqual(result["strict_encode"]["status"], "blocked")
            self.assertEqual(result["preparation_status"], "failure")
            self.assertTrue((root / "sm_120/case/result.json").exists())

    def test_timeout_and_missing_tool_are_distinct(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with patch.object(prep.subprocess, "run", side_effect=subprocess.TimeoutExpired(["tool"], 1, output=b"partial")):
                status, output = prep.command(["tool"], root, "timeout", timeout=1)
            self.assertEqual(status["status"], "timeout")
            self.assertEqual(output, b"partial")
            with patch.object(prep.subprocess, "run", side_effect=FileNotFoundError("missing")):
                status, _ = prep.command(["tool"], root, "missing")
            self.assertEqual(status["status"], "error")

    def test_successful_replay_is_never_strict_assembly(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            case = {"id": "case", "source": "case.ptx", "required_mnemonics": ["EXIT"]}

            def fake_tool(argv, cwd, **kwargs):
                if argv[0] == "ptxas":
                    (cwd / "v1.cubin").write_bytes(b"mock cubin")
                elif argv[0] == "nvdisasm":
                    return subprocess.CompletedProcess(argv, 0, b"/*0010*/ EXIT ; /* 0x1234 */\n", b"")
                elif "replay" in argv:
                    (cwd / "replay.cubin").write_bytes((cwd / "v1.cubin").read_bytes())
                elif "compare" in argv:
                    (cwd / "replay-diff.json").write_text('{"equal": true}')
                return subprocess.CompletedProcess(argv, 0, b"ok", b"")

            with patch.object(prep.subprocess, "run", side_effect=fake_tool):
                result = prep.run_case(case, SOURCE, "sm_120a", "8.7", root, "ptxas", "nvdisasm", "nvsasm")
            self.assertEqual(result["preparation_status"], "pass")
            self.assertTrue(result["replay_compare"]["direct_bytes_equal"])
            self.assertEqual(result["strict_encode"]["status"], "blocked")
            self.assertEqual(result["strict_compare"]["status"], "not_run")
            self.assertEqual(result["independently_encoded_instructions"], 0)
            self.assertEqual(result["semantic"]["status"], "not_run")

    def test_json_output_is_no_clobber(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.json"
            prep.write_json(path, {"original": True})
            with self.assertRaises(FileExistsError):
                prep.write_json(path, {"replacement": True})
            self.assertEqual(json.loads(path.read_text()), {"original": True})


if __name__ == "__main__":
    unittest.main()
