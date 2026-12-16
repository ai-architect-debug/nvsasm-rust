# nvsasm-rust design

Status: implementation in progress, 2026-12-16. The foundation is implemented; the strict SASS-to-cubin pipeline remains planned. See README.md for available commands.

**Updated scope:** SM80, SM86, SM90/SM90a, SM100/SM100a and SM120/SM120a, plus explicitly validated related variants. SM90a aliases SM90, SM100a aliases SM100 and SM120a aliases SM120, per user request. Preserve the requested PTX target spelling for compilation/provenance. No SM60/61/70/75 backend or bundled 64-bit instruction support will be implemented.

## 1. Goal and boundaries

Rewrite CuAssembler in Rust first, preserving its useful assembly syntax and data-driven instruction encoding. Then add an evidence-validated Hopper backend for H100. The final acceptance test is:

```text
PTX -> ptxas -> v1.cubin -> nvdisasm -> input.sass
                                             |
                          nvsasm-rust <-------+
                               |
                            v2.cubin

len(v1) == len(v2) && every byte of v1 == corresponding byte of v2
```

This test includes the entire ELF file: instructions, scheduling/reuse fields, data, symbols, relocations, CUDA metadata, headers, offsets, ordering, alignment gaps and trailing bytes.

### The necessary addition: lossless metadata

Plain SASS text is not an injective representation of a cubin. Two files can disassemble to the same instruction text while differing in container bytes, metadata or instruction bits. Consequently, no assembler can promise arbitrary whole-file recovery from ordinary `nvdisasm` text alone.

Use a lossless capture step alongside `nvdisasm`:

```text
                         +--> nvdisasm --> input.sass --------+
v1.cubin ----------------+                                   +--> Rust assembler --> v2.cubin
                         +--> capture --> input.nvsmeta ------+
```

The capture retains the exact container and supplements fields not expressed in the disassembly. It must not substitute raw opcode copying for encoding. Later, a self-contained `.nvsasm` format may embed the same metadata and SASS in one file. Merely renaming a plain `.sass` file does not make it lossless.

Initial scope is standalone little-endian CUDA ELF cubins. Fatbin extraction, host executable rewriting, PTX compilation, optimization, instruction scheduling, register allocation and dynamic GPU execution are separate concerns. No silent conversion between target architectures.

## 2. What to port, and what to change deliberately

Reference baseline: `../CuAssembler`, revision `96a9f72baf00f40b9b299653fcef8d3e2b4a3d49`.

| Reference component | Rust responsibility |
| --- | --- |
| `CuAsmParser.py` | `.cuasm` lexer/parser, directives, expressions, symbols, fixups, assembly passes |
| `CuInsParser.py` | SASS operands/modifiers, instruction-form keys and feature vectors |
| `CuInsAssembler.py` | Exact integer/rational encoding-model evaluation and admissibility checks |
| `CuInsAssemblerRepos.py` | Versioned instruction database, lookup and diagnostics |
| `CuControlCode.py`, `CuSMVersion.py` | Target-specific control packing, instruction layout, immediates and relocations |
| `CubinFile.py`, `CuNVInfo.py` | Cubin reading, lossless container representation and CUDA metadata views |
| `CuKernelAssembler.py` | Kernel assembly, label resolution and metadata update policy |
| `CuInsFeeder.py`, `InsAsmRepos/` | Reference extraction and database migration/generation |
| `bin/cuasm.py`, `bin/dsass.py` | Native Rust CLI and inspection commands |

Port observable, documented behavior rather than Python object structure. Keep a compatibility checklist per directive, operand form and architecture. Python is allowed only as a development oracle and one-time migration aid; release assembly must not invoke Python, SymPy, ptxas, or nvdisasm. The explicit `capture` command may invoke nvdisasm.

### Reference constraints affecting the design

- Six shipped instruction databases target SM60/61/70/75/80/86. An SM90 identifier is not a Hopper implementation. The feeder rejects major 9, and architecture selection otherwise falls back to common modifier handling (`CuInsFeeder.py:629-643`, `CuSMVersion.py:139-144`).
- Existing tests produce comparison dumps, not an asserted whole-file identity check (`Tests/test_CuAsmParser.py:31-32`, `CuAsmParser.py:1993-2033`). Rust needs new acceptance tests, not just translated scripts.
- Rebuilding ELF layout, regenerating relocations or reserializing `.nv.info` can lose original ordering/payload bytes. Therefore strict mode does not use a normalizing ELF writer.
- The SM8x descriptor workaround changes the disassembler's input (`README.md:189-207`). Do not adopt a mutating disassembly hack as the canonical round-trip path. Any diagnostic copy must remain distinct from the original.
- Legacy repositories use executable Python-like serialization (`CuInsAssemblerRepos.py:120-125`). Import only a whitelisted grammar into a data-only schema; never evaluate repository text.
- Model coefficients can exceed 128 bits, and some database forms have error records. Use exact arbitrary-precision arithmetic and quarantine contradictions rather than claiming every imported form is valid.
- Carry the CuAssembler MIT notice when porting substantial code. Do not copy all of `TestData` indiscriminately: some CUDA helper headers have NVIDIA-specific terms.

These are intentional corrections, not compatibility failures to reproduce blindly. Maintain explicit records of any changed behavior.

## 3. Proposed workspace

Start with a small workspace rather than a crate per class:

```text
nvsasm-rust/
  Cargo.toml                    # workspace, pinned toolchain policy
  Cargo.lock                    # committed for reproducible CLI builds
  crates/
    nvsasm-core/
      src/target/               # SM families, features, instruction layout
      src/elf/                  # checked views and exact-layout writer
      src/nvinfo/               # raw records plus optional typed interpretation
      src/syntax/               # SASS, cuasm directives, safe expressions
      src/ir/                   # lossless file IR and assembly IR
      src/encode/               # feature vectors, models, explicit field rules
      src/assemble/             # labels, fixups, layout and diagnostics
      src/capture/              # SASS/ELF reconciliation and metadata extraction
    nvsasm-cli/                 # inspect, capture, assemble, compare
  xtask/                        # corpus import, differential tests, model tools
  data/                         # schema-versioned instruction databases
  tests/                        # small local fixtures and negative tests
  corpus/                       # manifests and hashes; no accidental private bulk import
  docs/                         # later format specifications and ADRs
  tools/                        # isolated migration/oracle tools, not runtime dependencies
```

Suggested dependencies, selected and pinned when implementation starts: `clap`, `serde`/`serde_json`, `thiserror`, `num-bigint`, `num-rational`, `num-traits`, `sha2`, and `tempfile` for tests. Use `object` or `goblin` as a read/diagnostic aid only if necessary; generic reserialization must not control exact-layout output. Prefer explicit checked reads/writes over unsafe struct casts. Use `proptest` for packing, arithmetic and malformed-input tests.

Build targets: Windows x86-64 for local development and Linux x86-64 for CUDA reference generation. An H100 is not needed to encode or compare files. The toolchain is pinned to Rust 1.85.1; direct dependencies and Cargo.lock are pinned. Both Windows/MSVC and Linux/GCC builds and current foundation tests pass; see SM120_TESTING.md. This does not imply a completed SASS encoder.

## 4. Data model: preserve first, interpret second

### 4.1 Lossless cubin representation

Keep a raw file view and separately decoded semantic views:

- Original ELF header, program-header and section-header bytes, in original order.
- Raw section names/string tables, symbols, relocation entries, metadata and data.
- Exact file offsets, section/segment alignments, file size, gaps and tail.
- `SHT_NOBITS` logical sizes without inventing file-backed payloads.
- Executable section identities and instruction/data classifications.
- Validated ranges and mappings, using checked arithmetic throughout.

Program headers can overlap section extents. Model one canonical set of file byte ranges; headers and sections refer into it rather than duplicating payloads. Validate aliases, overlaps and instruction/control spans before writing. Reject unsupported structures explicitly.

In **exact-layout mode**, all original non-code bytes remain at their original offsets. Instruction count and allocated spans cannot change. Symbols, relocations and `.nv.info` remain raw unless a separately supported edit requires a typed update. No sorting, deduplication, canonicalization, new padding or automatic metadata regeneration on an unchanged round trip.

In **relayout mode**, sections, symbols and recognized metadata may be rebuilt. This is a later editing feature and has no whole-file identity promise. Unknown offset-dependent metadata must block unsafe relayout rather than be copied with stale offsets.

### 4.2 Assembly IR

The semantic IR should distinguish:

- `Target { backend, architecture_specific }`; `sm_90a`, `sm_100a` and `sm_120a` alias the base encoder backend while retaining their requested target spelling.
- Kernel/function, section index and section-relative byte offset.
- Predication and negation; general/uniform registers; general/uniform predicates; zero/true special registers.
- Typed register, immediate, floating-bit-pattern, memory, descriptor, constant-bank and symbolic operands.
- Ordered opcode modifiers, operand-position modifiers and reuse modifiers.
- Explicit scheduling fields and known encoding-variant selectors.
- Source spans, labels, expressions, relocation/fixup kind and provenance.

Do not conflate ELF file offsets with instruction addresses. Keep float immediates as exact bit patterns where necessary, including signed zero and NaN payloads; a parse through ordinary decimal floating arithmetic can be lossy. Branch displacement and PC bias are backend rules, not parser heuristics.

Initially retain CuAssembler-compatible feature keys/vectors to make differential testing direct. A more elegant AST must not change positional modifiers or immediate interpretation without a tested translation layer.

### 4.3 Two metadata views, with a hard separation

The provisional `.nvsmeta` is a versioned, data-only lossless sidecar. Its serialization is specified during implementation; begin with JSON metadata plus bounded binary payloads, with all large integers encoded as strings. It contains:

- Schema version, target, tool versions/options, source and disassembly digests.
- Exact container layout and non-instruction payloads, including explicit gaps/tail.
- Mapping from section identity/address to each instruction and any shared control-word group.
- Typed supplemental fields omitted by SASS, their provenance, and per-field reconstruction rules.
- A coverage map assigning ownership of every output byte/bit.

Keep raw reference instruction words in a **verifier-only** record or separate golden cubin. The strict assembler's input projection omits those words. It must also exclude instruction bytes accidentally duplicated inside full-file blobs, segment payloads or shared control blocks.

This creates two APIs:

```rust
// Illustrative interfaces, not implemented Rust.
encode(parsed_instruction, target, typed_extras, pc) -> EncodedInstruction
verify(encoded_instruction, reference_words) -> ExactMatchOrDiff
```

`encode` cannot receive original words or an arbitrary preserve-mask/value. Typed extras can encode scheduling or a known hidden descriptor field; they cannot be an unconstrained raw instruction disguised as metadata. Every extra has a validated domain, bit ownership and mutation test. Unknown/unexplained instruction bits block strict success.

## 5. Three explicitly named modes

| Mode | Purpose | Original opcode replay | Counts as assembler success? |
| --- | --- | --- | --- |
| `replay` | Validate container capture/writing | Allowed, reported | No |
| `strict` | Independently re-encode every instruction and reconstruct exact layout | Forbidden | Yes, after whole-file equality |
| `edit` / later relayout | Produce a deliberately changed program | Only explicit opaque records if requested; never silent fallback | Separate correctness claim |

In strict mode:

1. Parse SASS and bind every instruction to its exact section/offset.
2. Reject duplicates, missing/truncated records, ambiguous address mapping, target mismatch or unsupported syntax.
3. Resolve labels and relocatable expressions with target-specific semantics.
4. Encode operands/modifiers using verified models or explicit bitfield rules.
5. Encode typed scheduling, reuse and supplemental fields; require complete and nonconflicting bit ownership.
6. Fill all executable spans from newly encoded output. Regenerate shared control words where the architecture uses them.
7. Place that output into the preserved container ranges and compare the completed file externally.

All executable instructions count, including prologues, epilogues and padding NOPs. Data embedded in `.text` needs evidence-based classification; a failing opcode cannot be reclassified as data to improve coverage. Ambiguous regions require an explicit reviewed annotation or failure.

`UNDEF`, unknown opcodes and unknown modifiers are errors in strict mode. Raw-word directives are useful for lossless replay but do not grant support. Report their counts even when a replayed file is byte-identical.

## 6. Encoding backend

### 6.1 Port the existing model before inventing a replacement

Port feature extraction, exact linear-system evaluation, rational denominators and nullspace checks. Signed arbitrary-precision intermediate arithmetic is required even if the final instruction fits in 64 or 128 bits.

For an underdetermined learned model, an input is acceptable only when the predicted encoding is invariant across all solutions consistent with the training data. Preserve CuAssembler's admissibility/nullspace behavior; neither silently choose an arbitrary solution nor reject every rank-deficient model. Validate exact divisibility and final width before emitting bytes.

Persist data, not code:

- Target and instruction-form key; parser/normalization/schema versions.
- Ordered feature definitions and modifier vocabulary.
- Exact coefficients, common denominators and admissibility constraints.
- Known masks/constants, field widths and any explicit encoding variants.
- Training evidence identifiers, source/tool hashes and held-out validation summary.
- Contradictions/error records and support state.

Import via a restricted parser for the known legacy constructor/literal grammar. Do not call `eval`, `exec`, or a pickle loader. Test the importer against malicious expressions and excessive allocation requests. An optional development-only exporter using the trusted reference library is a separate, explicit operation, not a way to load arbitrary user databases.

### 6.2 Architecture strategy

- Port SM80/SM86 first using their checked-in instruction databases and new 128-bit-layout fixtures. No earlier-architecture ISA is in scope.
- Add genuine SM80/SM86 cubin/PTX goldens under a pinned toolkit; model evidence alone does not establish full assembly compatibility.
- Then add SM90/SM90a, SM100/SM100a and SM120/SM120a with independently validated encodings. Missing fixtures remain explicit gaps.
- `sm90a` aliases backend `sm90`; `sm100a` aliases `sm100`; `sm120a` aliases `sm120`. This shares an encoder, not ptxas source-target spelling. Never silently alias a different generation to Ampere tables.
- Related targets require an explicit allowlist extension and tests; an unknown suffix/generation is rejected rather than guessed.

For SM7x/8x, the reference packs a 17-bit scheduling field starting at bit 105 (`CuSMVersion.py:75-80`); reuse and other high bits are separate. Treat Hopper packing as a hypothesis to validate independently. A model that masks out bits 105-127 is not a complete 128-bit encoder.

### 6.3 Hopper support is form-level, not opcode-name-level

First cover instructions that ptxas emits for the simplest whole kernels, including setup, control flow and padding. Then expand through integer/float, memory, uniform, synchronization, tensor and architecture-specific instructions.

Key model identity by target, operand form and modifier/variant family, not mnemonic alone. One `LDG` or `HGMMA` match says nothing about every operand, descriptor, modifier or shape variant. Keep `sm_90a`-specific WGMMA/TMA-related features and their legal forms explicit. The installed toolkit and source `.target` are authoritative inputs; do not assume every tensor/TMA operation has identical feature requirements.

Use NvidiaSDM's inferred fields as research evidence, not an automatically trusted database. Existing inference omits high control bits and has mismatches. Rebuild and validate against complete original instruction words, with held-out PTX cases and explicit boundary/mutation tests.

## 7. Assembly passes and safety checks

1. Lex and parse without shell evaluation or host-language expression evaluation.
2. Collect section/function/symbol identities and source locations.
3. Lay out instruction slots using the selected architecture; exact mode verifies the captured layout rather than reallocating it.
4. Resolve labels, fixups, constants and known relocation expressions.
5. Encode every instruction and control group; detect overflow, unknown forms and conflicting bit assignments.
6. Update only supported metadata in edit mode; retain raw metadata in unchanged exact mode.
7. Write a new temporary output and atomically finalize on success. Never overwrite v1 or replace an existing file without an explicit option.

Malformed ELF ranges, inconsistent metadata, target disagreement, unsupported nvdisasm dialects, oversized model data and integer overflow produce diagnostics, not panics or best-effort output. Set resource limits for parsers and model loading. Invoke external tools with argument arrays, not shell-built command strings.

## 8. Planned full CLI

Only the commands listed as available in README.md are implemented. The following is the future interface; current `replay` reads a cubin directly and has no sidecar yet.

```text
nvsasm inspect input.cubin
nvsasm capture input.cubin --nvdisasm <path> --sass input.sass --meta input.nvsmeta
nvsasm assemble input.sass --meta input.nvsmeta --mode strict -o output.cubin
nvsasm replay input.nvsmeta --reference reference.records -o replay.cubin
nvsasm compare input.cubin output.cubin --report diff.json
nvsasm assemble legacy.cuasm --format cuasm -o output.cubin
cargo xtask roundtrip --corpus corpus/manifest.json --mode strict
```

Capture uses the original, unpatched cubin and records the exact nvdisasm invocation. Pin and test a full-file, non-CFG output mode with encoding display where available; do not assume the default output or a particular flag spelling across CUDA versions. Encoding comments are verifier evidence only and must be removable without changing strict output.

For exact unchanged round trips, reject stale source/sidecar pairs. Edit mode must explicitly relax the source digest binding while retaining target/layout checks and validating edit-sensitive metadata. Exit nonzero on any failed required stage, unsupported instruction or byte mismatch.

## 9. Success claim and limitations

“100% binary match” means every selected, valid reference case in a frozen manifest passed strict re-encoding and exact whole-file comparison, with zero unsupported instructions, raw fallbacks or unexplained encoding bits. Publish counts and exclusions locally with that claim.

This proves identity for that corpus and toolchain, not every possible H100 instruction form or future CUDA toolkit. A new compiler version, new form or changed nvdisasm dialect requires a new validation lane. GPU execution is valuable additional validation but does not replace byte comparison.

See [TESTING.md](TESTING.md) for the concrete corpus protocol and [ROADMAP.md](ROADMAP.md) for the implementation gates.
