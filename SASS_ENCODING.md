# SASS parsing and encoding

Implementation checkpoint, 2026-12-16. **SM80/SM86 single-instruction parsing and model-backed encoding are implemented.** Whole-file SASS assembly and Hopper/Blackwell instruction encoding are not yet implemented.

## Available commands

Use `target/release/nvsasm` (`.exe` on Windows), or `cargo run -p nvsasm-cli -- ...`:

```text
nvsasm parse "@!P0 IMAD.WIDE.U32 R2, R3.reuse, -0x10, c[0x0][0x28];" --target sm80
nvsasm encode "MOV R9, R19;" --target sm80 --database out/sm80.sass-models.json --control B------:R-:W-:Y:S00 --pc 0x370
nvsasm encode "NOP;" --target sm80 --database out/sm80.sass-models.json --control B------:R-:W-:Y:S00 -o nop.bin
```

`parse` prints JSON: opcode, instruction-form key, ordered model features/modifiers, typed operand categories and original operand spellings. `encode` additionally prints the model payload, complete 128-bit word, little-endian bytes and explicit scheduling control. `-o` writes exactly **16 bytes**, not a cubin; existing output paths are refused.

`--pc` accepts decimal or `0x` hexadecimal byte addresses and must be 16-byte aligned. It is the instruction's section-relative address, not an ELF file offset. The default is zero; supply the correct address for relative branches. `--control` is mandatory for encoding; no scheduling value is guessed or recovered from hexadecimal comments.

Current error behavior: unknown forms/modifiers, unvalidated architectures, quarantined models, invalid registers/expressions, out-of-span features, nonintegral/overflowing results, and scheduling-field collisions return errors. There is no raw opcode fallback. Selecting SM90/SM90a/SM100/SM100a/SM120/SM120a does not alias their instruction encoding to SM80/SM86.

## Reference import and verification

Run in the project root. Create `out/` if absent; use fresh output filenames:

```text
python -I tools/import_cuassembler.py ../CuAssembler/CuAsm/InsAsmRepos/DefaultInsAsmRepos.sm_80.txt out/sm80.sass-models.json
python -I tools/import_cuassembler.py ../CuAssembler/CuAsm/InsAsmRepos/DefaultInsAsmRepos.sm_86.txt out/sm86.sass-models.json
cargo xtask verify-sass out/sm80.sass-models.json --target sm80 --report out/sm80-sass-check.json
cargo xtask verify-sass out/sm86.sass-models.json --target sm86 --report out/sm86-sass-check.json
```

For this checkout's local Windows toolchain use `tools/cargo-local.ps1 xtask ...` instead of `cargo xtask ...`. The importer interprets whitelisted AST data, not Python code, and now verifies the one-to-one pairing of `InsRepos` values/modifiers/code with `InsRecords` text/PC/code. An inconsistent pairing aborts import. Older model JSON without optional `instruction`/`pc` fields remains usable for runtime encoding and `verify-models`, but `verify-sass` rejects missing SASS evidence.

Reference: CuAssembler revision `96a9f72baf00f40b9b299653fcef8d3e2b4a3d49`. Full imported databases remain local under ignored `out/`. Two small MIT-covered NOP/MOV models without evidence words are included in `crates/nvsasm-cli/tests/fixtures/sm80-mini.json` for permanent CLI tests; see THIRD_PARTY_NOTICES.md.

### Executed paired-evidence results

| Backend | SASS parser records exact | Independently encoded payloads exact | Quarantined records | Quarantined models |
| --- | ---: | ---: | ---: | ---: |
| SM80 | 3,933 / 3,933 | 3,523 / 3,523 eligible | 410 | 42 |
| SM86 | 3,863 / 3,863 | 3,645 / 3,645 eligible | 218 | 20 |
| Total | **7,796 / 7,796** | **7,168 / 7,168 eligible** | **628** | **62** |

Every parser comparison checks the **key, values and modifier order**, not only mnemonic recognition. Parsing is checked even for quarantined model records, but those records never count as encoding passes. Encoding runs from the SASS string through the new parser to compiled model arithmetic; reference opcodes are held only by the verifier.

These are the existing saved training/reference records, **not held-out data or a universal legality proof**. CuAssembler stores instruction payloads with the 17-bit scheduling field removed. `verify-sass` compares that complete stored payload, then inserts/checks explicitly supplied controls. It does not claim recovery of the original scheduling fields or byte-exact reconstruction of a real cubin.

Current Windows validation: **43 Rust tests** pass in debug and release; formatting and strict Clippy pass; release build and `parse`/`encode` smoke tests pass. Python validation: **49 tool tests passed, 2 skipped** (POSIX FIFO and real NVIDIA integration), plus **5 launch-example mock tests passed**. The previous Linux foundation result remains valid for that earlier snapshot, but **this new parser/encoder has not been rerun on Linux**: the authorized SSH endpoint refused connections during this pass. New fatbin CUDA integration and launch-example GPU/C++ checks are likewise not claimed.

## Supported frontend mechanics

- General/uniform registers and predicates, zero/true aliases, guard negation, operand negation/not/inversion/absolute and reuse modifiers.
- Hex integer immediates, signed values, exact `0f` floating payloads and numeric FP16/FP32/FP64 immediates with the reference's encoded precision rules.
- Register/uniform-register/offset addressing, constant banks, uniform constant banks and `desc[URn][...]` operands; normalized R/UR/immediate feature order.
- DEPBAR scoreboard sets, hardware literal operands such as `SR_TID.X`, conversion-width markers, position-dependent modifiers and PLOP3 LUT scattering.
- Numeric PC-relative branches, including the space-separated RET/BRXU operand convention.
- Insignificant spaces, optional final semicolon, comments and nvdisasm-style address/encoding comments. Comments cannot supply encoded bits or a branch PC.
- Bounded ASCII input, nesting, operands and model dimensions; malformed/truncated-input mutation tests; no host expression evaluation.

The public API is `syntax::parse_instruction(text, backend, pc)` and `encode::InstructionEncoder::from_database(...).encode(text, pc, control)`. Encoder state contains compiled coefficients/constraints plus quarantine information, **not reference evidence or a binary template**. `.bytes()` returns the newly encoded word's little-endian representation.

## Limits and next step

- One instruction at a time; no sections, `.cuasm` directives, symbolic label resolution, relocation emission, whole-nvdisasm-file frontend or cubin code patching yet.
- Blackwell scheduling syntax (`&wr`, `&req`, `?trans`, `?WAIT...`) is rejected rather than discarded. SM90/SM100/SM120 remain unvalidated parser/model targets.
- Human-readable NaNs are rejected because payloads are ambiguous; use explicit `0f` bit patterns. Floating-width handling mirrors the saved reference and needs more independent boundary evidence before broad claims.
- Model admissibility is not a hardware-legality validator. Range/shape checks catch many mistakes but cannot prove every register pairing/modifier combination is executable.
- Imported Ampere descriptor models may reflect CuAssembler's descriptor-disassembly bit workaround. Matching their stored payload is not proof of matching an unpatched ptxas cubin. Future exact capture must reconcile hidden fields explicitly.
- The next assembly milestone is full-file parsing, typed supplemental fields/controls, labels/fixups and an exact-layout code writer, followed by held-out cubin round trips. Do not equate this checkpoint with the final 100% whole-file goal.

## Additional requested utilities

- [FATBIN_TOOLS.md](FATBIN_TOOLS.md): `.so -> fatbin`, `.so/fatbin -> cubin`, and `cubin -> fatbin` adapters with bounded native parsing and NVIDIA tools where required.
- [examples/cubin_launch/README.md](examples/cubin_launch/README.md): Python and C++ `run_add3` helpers for an explicitly documented kernel ABI, plus an original PTX sample. They do not infer arbitrary kernel signatures or automatically execute extracted libraries.
