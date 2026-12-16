#!/usr/bin/env python3
"""Prepare fresh SM120/SM120a PTX goldens and test container replay, never GPU execution.

Run with python -I. Uses only Python's standard library. Strict assembly remains
explicitly blocked until the Rust SASS frontend/encoder/capture exist.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

TARGETS = {"sm_120", "sm_120a"}
MAX_SOURCE = 2 * 1024 * 1024


def digest(data):
    return hashlib.sha256(data).hexdigest()


def write_json(path, value):
    with path.open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(value, stream, indent=2)
        stream.write("\n")


def adapt_ptx(raw, target, version):
    if target not in TARGETS or version != "8.7":
        raise ValueError("unsupported preparation target/version")
    text = raw.decode("utf-8")
    # Deliberately refuse compound .target directives instead of erasing flags.
    version_re = re.compile(r"(?m)^[ \t]*\.version[ \t]+([0-9]+\.[0-9]+)[ \t]*(?=\r?$)")
    target_re = re.compile(r"(?m)^[ \t]*\.target[ \t]+(sm_[0-9]+[a-z]?)[ \t]*(?=\r?$)")
    versions, targets = version_re.findall(text), target_re.findall(text)
    if len(versions) != 1 or len(targets) != 1:
        raise ValueError("expected one simple .version and one simple .target directive")
    adapted = version_re.sub(f".version {version}", text)
    adapted = target_re.sub(f".target {target}", adapted)
    return adapted.encode("utf-8"), {"original_version": versions[0], "original_target": targets[0],
                                  "version": version, "target": target,
                                  "rule": "replace only simple PTX version/target directives"}


def load_manifest(path, source_root):
    spec = json.loads(path.read_text(encoding="utf-8"))
    if spec.get("schema_version") != 1 or spec.get("ptx_version") != "8.7":
        raise ValueError("unsupported manifest schema/PTX version")
    targets = spec.get("targets", [])
    if not targets or len(set(targets)) != len(targets) or not set(targets) <= TARGETS:
        raise ValueError("invalid or duplicate targets")
    root = source_root.resolve(strict=True)
    seen, inputs = set(), []
    for case in spec.get("cases", []):
        key = case["id"]
        if not isinstance(key, str) or not re.fullmatch(r"[A-Za-z0-9_-]+", key) or key in seen:
            raise ValueError("invalid or duplicate case ID")
        seen.add(key)
        relative = Path(case["source"])
        if relative.is_absolute() or ".." in relative.parts:
            raise ValueError("source path must be relative without traversal")
        source = (root / relative).resolve(strict=True)
        if not source.is_relative_to(root) or not source.is_file():
            raise ValueError("source escapes input root or is not a regular file")
        if source.stat().st_size > MAX_SOURCE:
            raise ValueError("PTX source exceeds size limit")
        raw = source.read_bytes()
        if len(raw) > MAX_SOURCE:
            raise ValueError("PTX source grew beyond size limit")
        # The initial reviewed seeds need no per-case flags. Do not execute arbitrary
        # option lists from an external manifest as ptxas file-output arguments.
        if case.get("ptxas_flags", []) != []:
            raise ValueError("per-case compiler options require explicit harness support")
        required = case.get("required_mnemonics", [])
        if not required or not all(isinstance(m, str) and re.fullmatch(r"[A-Z][A-Z0-9_]*", m) for m in required):
            raise ValueError("invalid required mnemonic list")
        inputs.append((case, raw))
    if not inputs:
        raise ValueError("empty corpus is not a passing test")
    return spec, inputs


def command(argv, folder, stem, timeout=90):
    argv = [str(arg) for arg in argv]
    result = {"argv": argv, "cwd": str(folder), "status": "not_run"}
    try:
        proc = subprocess.run(argv, cwd=folder, capture_output=True, timeout=timeout, check=False)
        stdout, stderr = proc.stdout, proc.stderr
        result.update(status="success" if proc.returncode == 0 else "failure", exit_code=proc.returncode)
    except subprocess.TimeoutExpired as exc:
        stdout, stderr = exc.stdout or b"", exc.stderr or b""
        result.update(status="timeout", timeout_seconds=timeout)
    except OSError as exc:
        stdout, stderr = b"", str(exc).encode("utf-8")
        result.update(status="error", error=str(exc))
    (folder / f"{stem}.stdout").write_bytes(stdout)
    (folder / f"{stem}.stderr").write_bytes(stderr)
    result.update(stdout_file=f"{stem}.stdout", stderr_file=f"{stem}.stderr")
    return result, stdout


def require_success(stage, description):
    if stage["status"] != "success":
        raise RuntimeError(f"{description}: {stage['status']}; see stage logs")


def artifact(path, root):
    data = path.read_bytes()
    return {"path": path.relative_to(root).as_posix(), "bytes": len(data), "sha256": digest(data)}


def run_case(case, raw, target, version, out, ptxas, nvdisasm, nvsasm):
    folder = out / target / case["id"]
    folder.mkdir(parents=True)
    record = {"id": case["id"], "requested_target": target, "backend": "sm_120",
              "source": case["source"], "original_sha256": digest(raw),
              "ptxas": {"status": "not_run"}, "nvdisasm": {"status": "not_run"},
              "inspect": {"status": "not_run"}, "replay": {"status": "not_run"},
              "replay_compare": {"status": "not_run"}, "expect_sass": {"status": "not_run"},
              "strict_encode": {"status": "blocked", "reason": "SASS frontend/encoder/capture not implemented"},
              "strict_compare": {"status": "not_run"}, "semantic": {"status": "not_run"},
              "independently_encoded_instructions": 0, "preparation_status": "failure", "artifacts": []}
    try:
        (folder / "original.ptx").write_bytes(raw)
        adapted, transform = adapt_ptx(raw, target, version)
        record["transform"] = transform
        (folder / "input.ptx").write_bytes(adapted)
        record["ptxas"], _ = command([ptxas, f"-arch={target}", "input.ptx", "-o", "v1.cubin"], folder, "ptxas")
        require_success(record["ptxas"], "ptxas")
        # Full ELF disassembly, with encodings: not --print-code, --sort-sections or CFG.
        record["nvdisasm"], sass = command([nvdisasm, "--print-instruction-encoding", "v1.cubin"], folder, "nvdisasm")
        require_success(record["nvdisasm"], "nvdisasm")
        if not sass.strip():
            raise RuntimeError("empty disassembly")
        (folder / "input.sass").write_bytes(sass)
        text = sass.decode("utf-8", errors="replace")
        # This is a mnemonic smoke check only, not the original Hopper regex contract.
        mnemonics = re.findall(r"/\*[0-9a-fA-F]+\*/\s*(?:@!?U?P(?:T|[0-9]+)\s+)?([A-Z][A-Z0-9_]*)(?=[.\s;])", text)
        record["observed_mnemonics"] = sorted(set(mnemonics))
        missing = sorted(set(case["required_mnemonics"]) - set(mnemonics))
        record["expect_sass"] = {"status": "pass" if not missing else "fail", "missing": missing,
                                 "scope": "base mnemonic presence only, not form-level coverage"}
        record["inspect"], _ = command([nvsasm, "inspect", "v1.cubin"], folder, "inspect")
        require_success(record["inspect"], "Rust inspect")
        record["replay"], _ = command([nvsasm, "replay", "v1.cubin", "-o", "replay.cubin", "--target", target], folder, "replay")
        require_success(record["replay"], "Rust replay")
        record["replay_compare"], _ = command([nvsasm, "compare", "v1.cubin", "replay.cubin", "--report", "replay-diff.json"], folder, "compare")
        require_success(record["replay_compare"], "Rust byte comparison")
        equal = (folder / "v1.cubin").read_bytes() == (folder / "replay.cubin").read_bytes()
        record["replay_compare"]["direct_bytes_equal"] = equal
        if not equal or missing:
            raise RuntimeError("replay mismatch or missing required mnemonic")
        record["preparation_status"] = "pass"
    except (OSError, ValueError, RuntimeError) as exc:
        record["error"] = str(exc)
    finally:
        for name in ["original.ptx", "input.ptx", "v1.cubin", "input.sass", "replay.cubin", "replay-diff.json"]:
            path = folder / name
            if path.exists():
                record["artifacts"].append(artifact(path, out))
        write_json(folder / "result.json", record)
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--source-root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True, help="must not already exist")
    parser.add_argument("--cuda-home", type=Path, default=Path("/usr/local/cuda"))
    parser.add_argument("--nvsasm", type=Path, required=True)
    args = parser.parse_args()
    spec, inputs = load_manifest(args.manifest, args.source_root)
    ptxas = (args.cuda_home / "bin/ptxas").resolve(strict=True)
    nvdisasm = (args.cuda_home / "bin/nvdisasm").resolve(strict=True)
    nvsasm = args.nvsasm.resolve(strict=True)
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = {"schema_version": 1, "kind": "preparation-and-replay-only",
              "started_utc": datetime.now(timezone.utc).isoformat(), "manifest_sha256": digest(args.manifest.read_bytes()),
              "harness_sha256": digest(Path(__file__).read_bytes()),
              "required_cases": len(inputs) * len(spec["targets"]), "tools": {}, "cases": [],
              "strict_roundtrip_status": "blocked", "strict_passes": 0, "gpu_kernels_executed": 0}
    write_json(out / "manifest.json", spec)
    try:
        for name, tool in [("ptxas", ptxas), ("nvdisasm", nvdisasm), ("nvsasm", nvsasm)]:
            stage, output = command([tool, "--version"], out, f"version-{name}")
            report["tools"][name] = {"path": str(tool), "sha256": digest(tool.read_bytes()),
                                     "version": output.decode("utf-8", errors="replace"), "probe": stage}
            require_success(stage, f"{name} version probe")
        gpu, output = command(["nvidia-smi", "--query-gpu=name,driver_version,memory.total,compute_cap", "--format=csv,noheader"], out, "gpu")
        report["gpu"] = {"probe": gpu, "description": output.decode("utf-8", errors="replace")}
        for target in spec["targets"]:
            for case, raw in inputs:
                result = run_case(case, raw, target, spec["ptx_version"], out, ptxas, nvdisasm, nvsasm)
                report["cases"].append(result)
                print(f"{target}/{case['id']}: preparation={result['preparation_status']}, strict=blocked", flush=True)
    except (OSError, ValueError, RuntimeError) as exc:
        report["error"] = str(exc)
    report["preparation_passes"] = sum(c["preparation_status"] == "pass" for c in report["cases"])
    report["preparation_status"] = "pass" if report["preparation_passes"] == report["required_cases"] and not report.get("error") else "failure"
    report["finished_utc"] = datetime.now(timezone.utc).isoformat()
    write_json(out / "summary.json", report)
    print(f"Preparation: {report['preparation_passes']}/{report['required_cases']}; strict assembly: BLOCKED (0 passes)")
    return 0 if report["preparation_status"] == "pass" else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError) as error:
        print(f"error: {error}", file=sys.stderr)
        sys.exit(2)
