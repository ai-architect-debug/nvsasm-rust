# First implementation checkpoint

Historical first-checkpoint results below. Subsequent SM120/SM120a preparation, CUDA ABI 8 fixes and newer test results are recorded in [SM120_TESTING.md](SM120_TESTING.md).

Date: 2026-12-16. Scope: SM80/SM86 first, then SM90/SM90a, SM100/SM100a and SM120. `a` variants alias their base encoder backend; original spelling remains in target records. Older architectures are not supported.

## Implemented

- Three-package Rust workspace; Rust 1.85.1, pinned direct dependencies and Cargo.lock.
- Checked borrowed CUDA ELF64 views with original bytes, sections/segments, raw/duplicate names, NOBITS, primary byte ownership, gaps and tail.
- `inspect`, `compare`, `replay` and SM80/SM86 `control` CLI commands.
- Direct whole-file equality check, byte-difference count, first difference, SHA-256 and JSON output.
- No-clobber output publication; malformed inputs do not leave a final output.
- Exhaustively tested 17-bit scheduling-code text/binary roundtrip; other instruction bits remain unchanged.
- Arbitrary-precision learned-model evaluator, exact division, admissibility/nullspace checks, unknown-modifier rejection and conflicted-model quarantine.
- Safe AST-only development importer, local model-evidence verification and input hashing.
- Explicit backend allowlist and aliases; no inferred unknown generations or suffixes.

## Executed verification

Environment: Windows x86-64, MSVC, project-local Rust 1.85.1. No global PATH changes.

| Check | Result |
| --- | --- |
| `cargo test --workspace --locked` | 21 core + 4 CLI integration tests passed |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed, no warnings |
| `cargo build --workspace --release --locked` | Passed |
| Python importer tests | 5 passed |
| SM80 imported model arithmetic | 385 models / 3,523 feature records verified; 42 models quarantined; zero failures |
| SM86 imported model arithmetic | 405 models / 3,645 feature records verified; 20 models quarantined; zero failures |

The 7,168 passing feature records validate evaluator arithmetic against saved CuAssembler evidence. They **do not** validate a Rust SASS parser, unobserved operand combinations, complete scheduling words or full cubin assembly. Quarantined models are not counted as passes. Evidence consists of existing training records, not held-out validation.

Core tests include all 131,072 scheduling bit patterns; arbitrary-precision cancellation beyond 128 bits; exact/inexact division; underdetermined-model acceptance boundaries; malformed ELF headers/ranges/names; overlapping primary owners; prefix truncation and one-byte mutations. CLI tests cover unchanged replay, target aliases/mismatch, unsupported commands/targets, no overwrite and header/code/gap/tail differences.

## Reproduction

Use README.md commands. In PowerShell, quote the separator when calling the helper script: `tools/cargo-local.ps1 clippy --workspace --all-targets --locked '--' -D warnings`. PowerShell consumes an unquoted `--` when binding script arguments.

The local Rust installation is ignored under `.tools`, release binaries under `target/release`, imported reference evidence under `out`. Reference hashes are recorded in `corpus/reference-inputs.json`. The importer refuses to overwrite an existing output; use fresh paths for a repeated import.

## Honest limitations

- No SASS parser, `.cuasm` directive parser, assembler command, ELF patch/relayout writer, sidecar or nvdisasm capture yet.
- Replay validates structure and copies the original byte image; it independently encodes **zero** instructions.
- No genuine SM80/SM86 cubins were locally available during this pass. Structural fixtures are synthetic and their `.text` payloads are not claimed executable.
- No ptxas/nvdisasm/CUDA/GPU tests have run; NvidiaSDM PTX round-trip remains unimplemented.
- Hopper/Blackwell target names are recognized, but their instruction encoders and control packing are deliberately disabled/unimplemented pending evidence.
- The ELF reader supports little-endian ELF64 ET_REL/ET_EXEC with standard record sizes; extended numbering and overlapping primary header/table/section byte ownership are explicitly rejected. Segment overlaps are allowed as views.
- ELF parsing checks structure and ranges, not complete symbol/relocation/metadata semantics or hardware legality.
- CLI inputs are capped at 256 MiB; model JSON at 64 MiB. The importer accepts at most 16 MiB and bounded AST nesting, but is a local development utility, not a hardened public ingestion service.
- Current native build tested only on Windows/MSVC. Linux is planned; no cross-platform result is claimed.
- Runtime model evaluation is Rust-only. Import currently uses an isolated Python AST utility; native Rust migration tooling and the inference trainer remain future work.

## Next implementation slice

1. Port the SM80/SM86 SASS lexer and feature lowering against `CuInsParser` evidence, without raw opcode inputs.
2. Add structured instructions/operands and positive/negative differential parser tests.
3. Acquire or generate pinned original SM80/SM86 and NvidiaSDM Hopper PTX/cubin/nvdisasm goldens in an available toolkit environment.
4. Implement typed supplemental fields and exact-layout code patching, then strict re-encoding tests.
5. Extend Hopper and Blackwell only after SM80/SM86 compatibility and complete-word evidence are established.
