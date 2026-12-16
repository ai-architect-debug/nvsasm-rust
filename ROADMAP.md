# Implementation roadmap

Updated 2026-12-16. The project is now a Rust workspace; the full SASS assembler is not implemented. See README.md and IMPLEMENTATION.md for actual capabilities and test results.

**Hardware validation is now restricted to A100 (`sm_80`) and H100 (`sm_90`/`sm_90a`).** Blackwell/RTX hardware test work is paused; prior results are historical only. CPU-only regression tests and the implementation target scope below remain unchanged.

## Target scope and aliases

Only Ampere and newer are in scope: **SM80, SM86, SM90/SM90a, SM100/SM100a and SM120/SM120a**, plus explicitly validated related variants. `sm90a` aliases SM90, `sm100a` aliases SM100 and `sm120a` aliases SM120. Keep original spellings for PTX/toolchain provenance. Do not silently alias different generations or unknown variants.

No Pascal, Volta, Turing, SM61/SM75 milestone or legacy bundled-control implementation. The CuAssembler rewrite is scoped to SM80/SM86 first, then Hopper and Blackwell.

## M0 — Bootstrap and freeze evidence (started)

- Cargo workspace: core library, CLI, xtask; pinned Rust 1.85.1 and dependencies.
- Whole-file byte comparison, lengths, first difference, SHA-256 and failure exit codes.
- Upstream MIT notice and source hashes.
- Safe development-only SM80/SM86 model importer; no Python runtime dependency.
- Still needed: genuine SM80/SM86 cubin/PTX goldens and pinned ptxas/nvdisasm outputs.

Gate: formatting, strict Clippy and tests; input snapshots; equal files pass while changed headers, code, gaps and tail fail. Model arithmetic and whole-file equality remain distinct claims.

## M1 — Lossless container foundation (started)

- Checked little-endian CUDA ELF64 views, raw section names and indexed identities.
- Exact original bytes, gaps, tail, opaque metadata and NOBITS logical sizes.
- Explicit replay command with no-clobber output; not SASS assembly.
- SM80/SM86 scheduling codec, exhaustive bit-pattern roundtrip tests.
- Still needed: lossless sidecar, executable/data classification and strict encoder-facing projection with reference bytes removed.

Gate: synthetic malformed/structural tests plus genuine in-scope cubins once available. Never infer ISA support from the ability to read a cubin.

## M2 — SASS frontend and model evaluator (started)

- Exact arbitrary-precision evaluation, division, nullspace admissibility and contradiction quarantine.
- Check imported feature-vector records against saved expected encodings.
- Implemented: Rust single-instruction SASS parser and CuAssembler-compatible feature lowering; all 7,796 saved SM80/SM86 parser records match exactly.
- Implemented: `parse`/`encode` CLI; 7,168 non-conflicted reference payloads encode exactly with explicit scheduling controls.
- Still needed: held-out parser/encoding evidence, broader hardware legality checks and full-file integration; 62 conflicted models remain quarantined.

Gate: all admitted positive examples and independent mutation/boundary tests pass. Conflicted forms remain unsupported. The encoder receives no original opcode word. Model-record evaluation alone does not complete this milestone.

## M3 — Complete SM80/SM86 assembly

- `.cuasm` directives, safe expressions, labels, symbols, relocations and CUDA metadata.
- Pinned nvdisasm adapter and SASS/ELF reconciliation.
- Exact-layout patch writer and separate compatibility rebuild writer.
- Capture sidecar with typed supplemental fields and independent verification records.

Gate: separately test Python-output parity and whole-file equality against genuine original cubins. Strict tests remove encoding comments and forbid raw fallback. Missing hidden fields or unexplained bits block acceptance.

## M4 — Complete the scoped Rust rewrite

- Runtime SM80/SM86 profiles, native inference/training and local provenance.
- Explicit compatibility matrix and reviewed fixes for legacy parser/writer defects.
- No Python, SymPy, ptxas or nvdisasm runtime dependency for assembly.
- Peripheral compiler interception and descriptor mutation tools are out of scope.

Gate: parser/model/container tests and held-out examples pass; unsupported cases fail explicitly. No Hopper/Blackwell support claim based on identifiers alone.

## M5 — Hopper, then Blackwell

- SM90/SM90a backend first using original NvidiaSDM PTX. SM100/SM100a and SM120/SM120a remain implementation targets, but new Blackwell hardware/CUDA validation is paused under the A100/H100-only policy; retain prior SM120 preparation as historical evidence.
- Preserve source target spellings even when they alias an encoder backend.
- Full 128-bit validation: scheduling, reuse, hidden descriptors, branches, reserved/variant bits.
- Cover every instruction emitted in each kernel, including setup and padding.
- Add related targets only through explicit allowlist changes and tests.

Gate: seed cases pass strict independent encoding and exact whole-file comparison; zero raw fallback and unexplained bits. Separate toolchain/source validation lanes do not require duplicated encoder implementations.

## M6 — Required-corpus 100% binary match

For each pinned required corpus/toolchain:

- Every valid PTX case builds v1, disassembles, captures, assembles and compares.
- v1 and v2 have identical lengths and bytes.
- Zero unsupported instructions, raw fallbacks, unexplained bits or unexpected skips.
- Model mutation and held-out tests prevent replay from masquerading as assembly.
- Optional GPU checks are a separate stage, never a substitute for byte comparison.

No universal architecture claim beyond validated forms/toolchains. New compiler versions and targets require new evidence.

## Later work

Self-contained `.nvsasm` packaging; same-size edits with metadata effects; safe relayout and instruction insertion/removal; fatbin/host-object integration; performance work after measured correctness.
