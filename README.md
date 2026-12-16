# nvsasm-rust

Rust rewrite of [CuAssembler](../CuAssembler), scoped to **Ampere and newer**: SM80, SM86, SM90/SM90a, SM100/SM100a and SM120/SM120a, plus explicitly validated related variants.

**Aliases requested by the user:** `sm90a` uses the SM90 encoder backend; `sm100a` uses SM100; `sm120a` uses SM120. Original target spelling remains available for ptxas and provenance. No Pascal, Volta or Turing backend is planned.

**Final acceptance criterion:** every supported test's reconstructed cubin must match the original in length and every byte. Matching printed SASS, runtime behavior or only `.text` is insufficient.

## Current implementation

- Cargo workspace: `nvsasm-core`, `nvsasm-cli` (binary `nvsasm`), `xtask`.
- Checked CUDA ELF64 little-endian reader with original bytes, indexed sections, raw names, segments, gaps and tail; exact non-executable data aliases are preserved.
- ABI-aware backend identification for measured CUDA ABI 7 (Ampere/Hopper) and ABI 8 (Blackwell) headers.
- Whole-file byte comparison, SHA-256, first-difference diagnostics and optional JSON report.
- Validated **raw replay**, explicitly not SASS assembly; output files are never overwritten.
- SM80/SM86 17-bit scheduling-control codec; preserves all other instruction bits.
- Arbitrary-precision learned-model evaluator with exact division and nullspace checks; conflicted models are quarantined.
- Non-executing development importer for the SM80/SM86 CuAssembler databases and feature-vector evidence verifier.

**Not implemented:** SASS parser/feature lowering, `.cuasm` directives, capture/sidecar, full instruction encoders, strict SASS-to-cubin assembly, Hopper/Blackwell models or end-to-end CUDA round-trip tests. Recognizing a target or replaying its cubin does not establish ISA support.

See [IMPLEMENTATION.md](IMPLEMENTATION.md) for verified results and limitations. The reference baseline is CuAssembler `96a9f72baf00f40b9b299653fcef8d3e2b4a3d49`.

## Build and test

Rust is pinned to 1.85.1. On a normal Rust installation, run from this directory:

```text
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo run -p nvsasm-cli -- --help
```

This Windows checkout also has an ignored project-local toolchain under `.tools`. No global PATH changes are needed:

```powershell
.\tools\cargo-local.ps1 test --workspace --locked
.\tools\cargo-local.ps1 fmt --all '--' --check
.\tools\cargo-local.ps1 clippy --workspace --all-targets --locked '--' -D warnings
.\tools\cargo-local.ps1 run -p nvsasm-cli '--' --help
```

Validated build environments: **Windows x86-64/MSVC and Linux x86-64/GCC**, both with Rust 1.85.1. The Linux host passed formatting, 28 Rust tests, strict Clippy, 13 Python tests, release build and all six CUDA 12.8 SM120/SM120a preparation/replay cases. CUDA tools are not needed for core unit tests. See [SM120_TESTING.md](SM120_TESTING.md) for precise results and evidence paths.

## Available CLI

After building, use `target/debug/nvsasm` (`nvsasm.exe` on Windows):

```text
nvsasm inspect input.cubin
nvsasm compare v1.cubin v2.cubin --report diff.json
nvsasm replay input.cubin -o replay.cubin --target sm90a
nvsasm control B------:R-:W-:Y:S00 --target sm80
```

`compare` returns 0 for equality, 1 for mismatch, 2 for an operational error. Other commands return 2 on errors. Inputs are bounded to 256 MiB. All outputs/reports require a new path; no overwrite flag is provided. `replay` reads a cubin directly and copies validated bytes; it does not yet consume a sidecar or encode instructions.

## Local SM80/SM86 model check

Create a fresh local output directory, then run (paths relative to this project):

```text
python -I tools/import_cuassembler.py ../CuAssembler/CuAsm/InsAsmRepos/DefaultInsAsmRepos.sm_80.txt out/sm80.models.json
python -I tools/import_cuassembler.py ../CuAssembler/CuAsm/InsAsmRepos/DefaultInsAsmRepos.sm_86.txt out/sm86.models.json
cargo xtask verify-models out/sm80.models.json
cargo xtask verify-models out/sm86.models.json
python -I -m unittest discover -s tools -p "test_*.py" -v
```

Use `tools/cargo-local.ps1 xtask ...` for the local Windows toolchain. The importer refuses existing outputs and only interprets whitelisted AST data, not executable Python. The model check tests saved feature vectors, **not SASS parsing**, and reports quarantined models separately from passes. Imported evidence stays in ignored `out/`; it is not redistributed.

## SM120/SM120a preparation

`tools/prepare_sm120.py` prepares three reviewed NvidiaSDM seeds for both targets, records original/transformed source and tool hashes, invokes ptxas and full nvdisasm, then tests Rust inspect/replay/byte comparison. It does not execute kernels or count replay as strict assembly. See [SM120_TESTING.md](SM120_TESTING.md) for the private RTX PRO 6000 host setup and results.

## Required future round trip

```text
PTX --ptxas--> v1.cubin --nvdisasm--> input.sass
                  +-- capture ----------> input.nvsmeta

input.sass + input.nvsmeta --strict Rust assembly--> v2.cubin
                                      compare every byte with v1
```

Ordinary nvdisasm text is not a generally lossless cubin representation. A sidecar must retain exact layout/non-code bytes and explicit encoding fields omitted from text. The strict encoder must not receive original opcode words. Raw replay is a container test, never a substitute for this goal.

## Documents

- [DESIGN.md](DESIGN.md): architecture and future exactness contract.
- [TESTING.md](TESTING.md): corpus integration and strict acceptance protocol.
- [ROADMAP.md](ROADMAP.md): scoped SM80/SM86 rewrite, then Hopper/Blackwell.
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md): upstream notice and provenance.

The NVIDIA-derived test corpus is not part of this repository. Cargo packages are marked `publish = false`; toolchain, build and generated output directories are ignored by version control.
