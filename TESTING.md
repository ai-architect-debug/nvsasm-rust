# Test and corpus strategy

Status: implementation in progress, 2026-12-16. Core/CLI and single-instruction SASS parsing/encoding tests exist; the full strict cubin round-trip harness and whole-file assembler do not yet exist. Existing NvidiaSDM results are not nvsasm-rust test results. See SASS_ENCODING.md for current checks and IMPLEMENTATION.md for the earlier foundation.

## Current hardware-test policy

Run GPU/CUDA validation **only on A100 and H100**:

| Hardware | Test targets |
| --- | --- |
| A100 | `sm_80` |
| H100 | `sm_90`, `sm_90a` |

Confirm the selected GPU and compatible toolkit before compiling or launching a hardware test. Do not use the former RTX PRO 6000 host or schedule new SM100/SM120 validation. Existing results and raw fixtures remain historical evidence; do not delete or reinterpret them as H100/A100 results.

Broader assembler target support and local CPU-only tests (including existing SM86/Blackwell parser/format fixtures) remain unchanged. The authored launch example defaults to SM80 and documents separate H100 variants. Missing A100/H100 access is a blocked test, not permission to substitute other hardware. No new hardware run is implied by this policy update.

## 1. Three different tests

| Test | What it establishes | What it does not establish |
| --- | --- | --- |
| CuAssembler differential test | Rust reproduces a pinned Python reference's supported parsing/encoding behavior | That either implementation reproduces the original whole cubin |
| Lossless replay | Capture and writing preserve the entire original container | That SASS was independently assembled |
| Strict round trip | Every instruction is encoded independently and v2 matches every byte of v1 | Universal support beyond the pinned corpus/toolchain |

Keep these results separate in every report. A runtime numerical result or identical printed SASS is a fourth, different property.

## 2. Existing local inputs

### CuAssembler regression evidence

The supported reference scope is SM80/SM86 only. Use:

```text
../CuAssembler/CuAsm/InsAsmRepos/DefaultInsAsmRepos.sm_80.txt
../CuAssembler/CuAsm/InsAsmRepos/DefaultInsAsmRepos.sm_86.txt
```

Record their digests and the CuAssembler revision. The safe importer produces data-only models and paired SASS/feature-vector evidence. `cargo xtask verify-models` checks arithmetic and admissibility against those records. `cargo xtask verify-sass ... --target sm80` additionally checks parsed keys/values/modifier order and independent payload encoding. Conflicted forms are quarantined. Neither test establishes whole-cubin equality; see SASS_ENCODING.md.

The initial inventory lacked in-scope goldens; the later CUDA 12.8 preparation generated SM80/SM86 IADD3 ABI cubins and SM120/SM120a PTX/cubin/SASS seeds (see SM120_TESTING.md). These are container/preparation fixtures, not completed independent assembly validation. Generate broader pinned PTX/cubin/cuasm goldens before claiming full compatibility. The existing SM61/SM75 pairs are outside the requested ISA scope.

When in-scope goldens are available, run two independent assertions:

1. Rust assembly equals pinned Python-reference output, except reviewed intentional corrections.
2. Rust strict capture/re-encoding equals every byte of the original cubin.

The second requires lossless metadata; ordinary `.cuasm` may not preserve all original bytes. Synthetic ELF fixtures test structure only, and their arbitrary `.text` bytes are not asserted to be valid GPU instructions.

### NvidiaSDM sources

Use the original authored PTX before considering any proprietary harvest:

| Source | Intended role |
| --- | --- |
| `../NvidiaSDM/demos/src/*.ptx` | Primary human-readable, per-instruction-family kernels |
| `../NvidiaSDM/tools/ktest/examples/saxpy.ptx` | Small multi-instruction integration case |
| `../NvidiaSDM/tools/probes.py` | Generated compile-only PTX variants, broad form coverage |
| `../NvidiaSDM/tools/opcheck.py` | Combined multi-entry cubin plus optional semantic validation |
| `../NvidiaSDM/data/source/ptx_to_sass.tsv` | Historical probe observations, not current round-trip results |
| `../NvidiaSDM/data/source/opcheck.json` | Historical GPU checks, not whole-file equality |

The demo directory was changing during inspection. Discover and freeze paths plus content hashes; do not hardcode a current count or treat file count as coverage.

The inspected sources use PTX 8.5 and `.target sm_90a`. Existing recorded results name CUDA 12.9. Explicitly pin the actual installed toolkit and full build string when generating new goldens; the historical version is evidence, not proof of local tool availability.

Create **separate source/toolchain lanes**, while sharing encoder backends (`sm90a` aliases SM90, `sm100a` aliases SM100):

- `sm_90a`: original compatible demo sources, including architecture-specific forms.
- `sm_90`: explicitly maintained baseline variants whose PTX `.target` and operations are compatible with SM90.

Changing only a `ptxas -arch` argument or `DEMO_ARCH` does not convert an `sm_90a` source into a valid baseline source. Hash and retain generated variants and the transformation rules, and report a variant as a separate case.

### Important limits of the existing runner

`../NvidiaSDM/demos/run_demos.py:90-102` uses ptxas and **cuobjdump**, not nvdisasm. It also builds and runs a host program. Its pass criterion is expected-SASS regexes plus host results; it is not binary reconstruction. Its top-level process does not aggregate all per-case failures into a failing exit status, so do not use that exit code as this project's release gate.

The existing probe and semantic outputs remain useful provenance, but must be regenerated or captured with full tool/source fingerprints for this project. A printed “bit-exact” inferred instruction result that excludes control bits is not a full 128-bit or whole-file comparison.

No local golden cubins or SASS outputs were found for the inspected demo corpus. These must be produced in a CUDA-toolkit environment. Do not silently download or import the remote TensorRT harvest. Keep all source/derived material local and respect each input's license and provenance.

## 3. Frozen manifest

Use a data-only manifest with explicit schema version. Store portable relative paths rather than personal host paths. Record local absolute executable paths in an unshared run-provenance file if necessary.

Each case records:

- Stable ID and corpus snapshot ID; source kind (`demo`, `generated-probe`, `legacy-fixture`, `synthetic-container`).
- Source path and SHA-256; generator revision, arguments, seed and output hash if generated.
- Exact PTX version/target, assembly target and required feature profile.
- Full ptxas/nvdisasm version output and, when practical, executable digest.
- Exact argument arrays, environment overrides that affect output, working directory policy and tool timeout.
- Required stages and expected outcomes, including intentionally invalid PTX cases in a separate negative suite.
- Source `Expect-SASS` patterns and per-case ptxas flags such as register constraints.
- Artifact names, lengths and digests for v1, SASS, sidecar and v2.
- Instruction-model schema/version/database digest and Rust build identity.
- Training versus held-out role, declared **before** fitting a model.

Manifests and tiny original fixtures may be versioned. Generated cubins, SASS, reports and private bulk data stay in ignored local output directories unless individually reviewed and intentionally added. A hash does not make an unavailable external input a reproducible fixture: retain approved local sources/goldens outside ephemeral build cleanup.

Use a fresh output directory per run. Do not combine old result JSON files with new inputs. Check the source snapshot did not change between discovery and compile, or compile from an immutable snapshot. The final denominator is the frozen manifest, not whichever cases happened to finish.

## 4. Per-case strict protocol

1. Validate manifest, source hash, target and toolkit availability.
2. Invoke ptxas with the recorded arguments into `v1.cubin`; save complete stdout/stderr and status. An unexpected compile failure is a suite failure.
3. Validate that v1 is a supported cubin and that the recorded target agrees with source/tool/container evidence. Keep `sm_90a` feature provenance even if a field in the cubin identifies only an SM generation.
4. Invoke pinned nvdisasm on the original v1. Capture its complete output as `input.sass` without rewriting, normalizing or patching instruction bits. Record exact options; verify the selected output dialect has all sections/functions/addresses required for mapping.
5. Capture layout and typed supplemental encoding fields into `input.nvsmeta`. Reject incomplete, duplicate, ambiguous or non-covering instruction mappings.
6. Produce an encoder-facing projection that has no original instruction words, full-file executable payloads or unconstrained instruction preserve masks. Keep reference words only in the comparison lane.
7. Run Rust strict assembly. Unsupported operands, forms, modifiers, hidden fields or unexplained bits fail this case. No raw fallback.
8. Check expected SASS patterns separately. This establishes that ptxas actually emitted the intended operation rather than optimizing it away or choosing a different form.
9. Compare v2 with v1: length first, then all bytes. Save SHA-256 for provenance, but perform a direct byte comparison as the equality test.
10. Produce a structured report even on failure. Optional disassembly of v2 is diagnostic, not the oracle for binary identity.
11. Optionally run approved GPU semantic tests as a separate stage, after binary/structural validation. Do not run newly assembled arbitrary cubins automatically on shared hardware.

Every instruction in every executable region must be accounted for. A case named `IADD3` also tests its prologue, address calculations, stores, exit sequence, branch/padding code and all other emitted instructions. Report both the intended opcode and the complete dependency set.

## 5. Stage-specific outcomes

Avoid a single ambiguous `PASS` field. Suggested status domains:

```text
source:       valid | changed | missing
ptxas:        success | failure | timeout | not_run
nvdisasm:     success | failure | unsupported_dialect | timeout | not_run
capture:      success | incomplete | ambiguous | error | not_run
encode:       success | unsupported | error | not_run
compare:      equal | mismatch | not_run
expect_sass:  pass | fail | not_run
semantic:     pass | fail | skip | not_run
```

A required case passes only when every required stage passes. Runtime `skip`, compiler rejection, unsupported encoding and missing tools are not binary-round-trip passes. Intentionally rejected PTX belongs to a separately named negative suite and cannot inflate strict round-trip coverage.

Reports include:

- Manifest case totals, attempted/passed/failed/missing/blocked counts.
- Instruction instance count, unique form count and modifier/operand-variant coverage.
- Independently encoded, replayed and unsupported instruction counts.
- Known supplemental-field use and unexplained-bit count.
- Full-file exact count, per-section equality and model/target/toolchain identity.
- Explicit support/exclusion lists; an “all supported” denominator cannot hide failures in the required release manifest.

For mismatches, identify the first file offset, section/header/gap/tail region, expected/actual bytes and XOR bits. For instruction regions include kernel, instruction address, parsed form, expected/actual complete word, scheduling/reuse comparison and encoder evidence ID. Preserve both files and logs for diagnosis; never repair v2 by copying differing bytes from v1.

## 6. Prevent a false assembly pass

Add tests that fail an implementation which merely replays bytes:

- Remove or corrupt hexadecimal instruction comments in SASS; strict output must not change. Use a test-only unbound input path or regenerate the SASS binding, not a bypass of the normal stale-input check.
- Deny the strict encoder access to golden cubins/reference-word records. Test its input projection for accidental executable-byte duplication.
- Change a known register, immediate, modifier, predicate or scheduling field; the independent encoder output must change at the expected validated field. Run this as a model/edit test, not an unchanged-round-trip test.
- Give unchanged assembly with a conflicting reference word; the verifier must fail, not cause the encoder to emit the reference word.
- Include an unsupported instruction and an unknown modifier; strict assembly must fail even when raw words are available elsewhere.
- Require replay mode to report nonzero replay counts and never grant strict coverage.
- Mutate/disallow unexplained instruction bits; a “preserve unknown bits” mechanism must not conceal missing encoding support.

Training and held-out splits are by source family/generation seed, not random individual instructions from near-duplicate kernels. Database updates cannot quietly train on held-out failures and retain the same validation label. Use separate mutation/boundary tests to exercise register limits, signed immediates, floating payloads and conflicting modifier combinations.

## 7. Structural and regression matrix

### Container tests

- Exact no-op reads/writes; zero, one and multiple kernels; multiple program headers.
- Noncanonical ordering, inter-section gaps, alignment bytes and nonempty trailer.
- String/symbol tables, REL/RELA variants encountered in valid inputs, call relocations.
- `.nv.info`, `.nv.info.<kernel>`, constants, shared-memory/NOBITS sections, debug data and unknown attributes.
- Overlapping segment/section views, malformed offsets/sizes, overflow, truncated files and excessive allocation requests.
- Byte coverage: every original byte is represented once in the canonical output image, including bytes no typed structure interprets.

### Instruction tests

- SM80/SM86 128-bit instructions; scheduling/reuse packing and boundary validation. Validate Hopper/Blackwell packing independently before enabling it.
- General/uniform registers and predicates; predicated instructions; register pairs and special registers.
- Signed/unsigned immediates, negative zero, exact float payloads and range errors.
- Branches, calls, labels, relocation-bearing operands, constant-bank and descriptor addressing.
- Complete Hopper words, not only the low 105 bits; reserved/variant bits need verified rules.
- Unsupported opcodes/forms/modifiers and unencodable contradictory model records.

### High-value Hopper seeds

Start with `IADD3.ptx`, `LDC.ptx`, `BRX.ptx` and `CALL.ptx` for arithmetic, constants, jump-table data and calls, after checking their complete emitted instruction dependencies. Expand to memory, atomics, uniform paths and barriers before WGMMA/TMA-heavy cases. `HGMMA.ptx` and `QGMMA.ptx` exercise architecture-specific forms later; a passing mnemonic is not blanket coverage of tensor shapes/modifiers.

Add generated multi-kernel, static-data, relocation, debug/line-info and padding-sensitive cases. Existing semantic demonstrations alone do not deliberately cover every ELF-layout corner case.

## 8. Execution environments

- **Local development:** pure Rust parser/model/container tests and pinned fixture replay/encoding. No GPU/toolkit required once goldens are available.
- **CUDA reference generation:** compatible toolkit, preferably on the existing Linux build environment; ptxas and nvdisasm are sufficient for offline tests. No GPU execution is necessary for byte equality.
- **GPU validation:** H100, driver and original host harness as a separately authorized stage. Dangerous/trapping/long-running demos need explicit timeouts and isolation.

Rust 1.85.1 is installed project-locally under ignored `.tools`; `tools/cargo-local.ps1` uses it without global PATH changes. `ptxas` and `nvdisasm` were not found on the inspected Windows PATH. The authorized RTX PRO 6000 host has CUDA 12.8 and has generated real target/ABI fixtures; see [SM120_TESTING.md](SM120_TESTING.md) for remote preparation and current results. No GPU kernels have been executed by this project.

## 9. Release gate

For a pinned required manifest and toolkit:

```text
required valid cases:       all completed successfully
whole-file equality:        100% of required strict cases
unsupported instructions:   0
raw opcode fallbacks:       0
unexplained instruction bits: 0
unexpected skips/failures:   0
legacy regressions:         0, except reviewed intentional corrections
```

A progress report may show partial support, but cannot advertise this gate as passed until every condition is true. Record `sm_90` and `sm_90a` separately. A release must state its validated corpus and toolchain rather than claim universal H100 instruction coverage.
