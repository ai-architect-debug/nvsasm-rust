# Fatbin extraction and conversion

`tools/fatbin_tool.py` is a Python 3.10+ standard-library CLI, separate from the
Rust disassembler/encoder. It does not execute GPU code, decompress device code,
interpret fatbin image records, or rewrite cubin ELF flags.

## Commands

Run from the repository root, preferably with Python isolated mode (`-I`). Every
command requires a **new output directory** with an existing parent. Existing
directories, including empty ones, files, and final-component symlinks are refused.

```sh
# .so -> raw, byte-preserved embedded fatbin container(s); no NVIDIA tools needed
python -I tools/fatbin_tool.py extract-fatbin library.so --output-dir raw-fatbins

# fatbin -> cubin(s), using NVIDIA cuobjdump
python -I tools/fatbin_tool.py extract-cubin raw-fatbins/fatbin_0000.fatbin \
  --output-dir extracted-cubins --cuobjdump /usr/local/cuda-12.8/bin/cuobjdump

# .so -> cubin(s) directly, using NVIDIA cuobjdump; does NOT extract raw containers
python -I tools/fatbin_tool.py extract-cubin library.so --output-dir direct-cubins \
  --cuobjdump /usr/local/cuda-12.8/bin/cuobjdump

# cubin -> a new single-image fatbin, using NVIDIA fatbinary
python -I tools/fatbin_tool.py create-fatbin kernel.cubin --output-dir new-fatbin \
  --fatbinary /usr/local/cuda-12.8/bin/fatbinary

# An explicit target is required when the ELF flags do not match an observed header
python -I tools/fatbin_tool.py create-fatbin kernel.cubin --output-dir explicit-fatbin \
  --target sm_120a --fatbinary /usr/local/cuda-12.8/bin/fatbinary
```

Without executable overrides, tools are resolved using `PATH`. Conversion commands
accept `--timeout SECONDS` (default 60, finite and greater than 0, maximum 600), applied
separately to each tool invocation. No shell is used. Use only trusted NVIDIA tools.

Outputs use fixed names, never ELF section names or embedded filenames:

- `extract-fatbin`: `fatbin_0000.fatbin`, `fatbin_0001.fatbin`, ...
- `extract-cubin`: `cubin_0000.cubin`, `cubin_0001.cubin`, ...
- `create-fatbin`: `output.fatbin`
- Every successful command writes `inventory.json` last, recording operation,
  input SHA-256/size, output SHA-256/size, ELF metadata where applicable, original
  section locations for raw extraction, and tool invocation/help fingerprints.

Success prints a JSON summary and returns 0. Operational/format failures print a
JSON error to stderr and return 1; argument errors use argparse and return 2.
Failure can leave the newly reserved directory and partial files, but no successful
completion inventory. Inspect/delete that directory yourself; retry with a new one.
Never treat individual files without a valid complete inventory as a successful run.
Inventories contain the input path and the resolved tool path; keep them private
when those paths are sensitive. Tool versions are not inferred from filenames;
help/output fingerprints provide provenance but are not executable signatures.

## Raw containers versus extracted cubins

A fatbin may include multiple device images, PTX, compressed payloads, and metadata.
`extract-fatbin` copies each recognized outer container **byte for byte**, retaining
all of its opaque contents. It does not just rename the `.so` or the whole section.
Multiple containers in one section and multiple recognized sections are all emitted,
with section index/name and byte offset recorded. Inter-container zero alignment
padding is not part of an emitted container.

`extract-cubin` asks NVIDIA `cuobjdump` to interpret a standalone raw fatbin or a
shared library and extract **ELF cubins only**. PTX-only inputs report an error
because they contain no cubins. This is deliberately separate from raw extraction.
`create-fatbin` wraps one unchanged cubin via NVIDIA `fatbinary`; it does not recreate
an original multi-image container or preserve that original container's compression,
image ordering, PTX, or metadata. A cubin roundtrip is meaningful at cubin byte/hash
level, not as a byte-identical fatbin reconstruction.

## Supported native formats and fail-closed behavior

- ELF64 little-endian ident v1, standard 64-byte ELF/section headers, a bounded
  section table with a section-name table, and checked file-backed section/program
  ranges. Host `e_version` must be 1; cubin `e_version` is toolchain-specific
  (including 111), so it is recorded without imposing the host restriction.
- Host libraries: x86_64 `ET_DYN`, System V or GNU OSABI, ABI version 0.
- Recognized raw sections: `.nv_fatbin`, `__nv_fatbin`, `.nv_relfatbin`,
  `__nv_relfatbin`; nonempty, uncompressed `SHT_PROGBITS` only.
- Outer fatbin header: little-endian magic `0xba55ed50`, version 1, header size 16,
  nonzero bounded payload size. Payload contents and compression remain opaque.
- Consecutive containers start immediately after the previous container or its
  checked zero padding to an 8-byte section-relative boundary. Unexpected trailing
  bytes, unknown headers, and unexplained padding are rejected, not silently lost.
- Cubins: ELF64 `EM_CUDA`, `ET_EXEC` or `ET_REL`; CUDA OSABI/ABI `(0x33, 7)` or
  `(0x41, 8)`. ABI 7 SM generation is the low flags byte (10..99); ABI 8 generation
  is bits 8..15 (100..255). Generation decoding does not assert ISA support.

No arbitrary magic-byte scan, wrapper-pointer traversal, relocation, ELF32,
big-endian ELF, ELF extended numbering, sectionless libraries, COFF/PE, Mach-O,
archives, compressed ELF sections, non-ASCII/overlong section names, or partial,
executable, header/table file-range overlaps are supported. Exact non-executable
cubin section aliases are allowed: real Blackwell `.nv.constant3` and
`.nv.merc.nv.constant.user` share the same bytes. Host-section overlaps still fail.
Recognized fatbin sections with an unsupported layout cause an error rather than partial raw extraction. Unrecognized
section names are not interpreted. If raw extraction fails on a library, direct
`extract-cubin` may still work when its standard host ELF passes validation and
NVIDIA recognizes its embedded device data; it is not a raw-fatbin fallback.

The initial hard limits are 1 GiB input, 512 MiB per fatbin/cubin, 1 GiB total
extracted cubins, 16,384 sections/program headers, 4,096 containers/cubins,
1 MiB section-name table/tool output, 256-byte section names, and 1 MiB read chunks.
Files are snapshotted into a private work directory inside the newly created output
directory before external tools run. Metadata changes during snapshotting are
rejected; inputs must not be concurrently modified. Special files and input symlinks
are rejected (including FIFOs before opening). The workspace is not an OS security
sandbox: NVIDIA parser vulnerabilities and malicious executables are outside this
adapter's protection. External-tool disk growth is checked after invocation rather
than controlled by a disk quota; timeout/output caps are not a full resource sandbox.

Before `cuobjdump` extracts anything, `--list-elf` must yield the supported
`ELF file N: name.cubin` format. Only bounded ASCII basenames are allowed: no path
separators, drive prefixes, traversal, reserved Windows device names, duplicates,
or case-fold collisions. Unknown diagnostics/list formats fail closed. Extraction
uses the same snapshot, and the resulting regular-file inventory must agree exactly
with the list. Tool-created names remain confined to temporary work and are not
used for final output filenames. This may conservatively reject valid but unusually
named CUDA images instead of trusting their filenames.

## Targets and NVIDIA command contracts

The eight exact observed CUDA 12.8.93 headers in `corpus/cuda128-elf-abi.json`
are the only automatic target mappings: `sm_80`, `sm_86`, `sm_90`, `sm_90a`,
`sm_100`, `sm_100a`, `sm_120`, `sm_120a`. The `a` variants are never normalized to
base profiles. Explicit targets conflicting with one of these exact observations
are rejected, including a dropped/added suffix.

For other flags, `--target sm_NN`, `sm_NNa`, or `sm_NNf` is mandatory. The numeric
generation must match the measured ABI layout; suffix semantics are **not inferred**
for unrecognized flags. The inventory labels this weaker validation
`explicit-generation-only`, and the caller is responsible for selecting the correct
suffix. Actual profile support remains the installed NVIDIA tool's responsibility.
Cubin bytes, including every flag, are passed through unchanged.

Each conversion first runs the selected executable's `--help` and checks that its
required switches are advertised. Then, inside an isolated working directory, it
uses these argument-array contracts:

```text
cuobjdump --list-elf input.bin
cuobjdump --extract-elf all input.bin
fatbinary --64 --create created.fatbin --image=profile=sm_80,file=input.bin
```

For `fatbinary`, `-64` is used instead if that is the advertised 64-bit spelling;
help must also describe `profile`/`file` image fields. Fixed local filenames avoid
comma/option injection through the image argument. Help preflight is a fail-closed
compatibility check, not proof that every future toolkit release is compatible.

## Tests and verification status

```sh
python -I tools/test_fatbin_tool.py -v
```

The ordinary suite uses original synthetic ELF/fatbin fixtures, unit-mocked NVIDIA
commands, and real Python subprocesses to check timeout/output limits, exit codes,
and shell-free argument handling. It checks bounds, malformed headers, section
names/overlaps, multiple containers, hashes, no-clobber behavior, path safety,
ABI 7/8 generation and suffix handling, and error/no-success-inventory status.

An opt-in Linux integration test compiles a tiny **original** CUDA kernel into a
cubin and a shared library in a fresh temporary directory. Under the current policy,
run it only on an A100/H100 test host. `NVSASM_TEST_ARCH` accepts only `sm_80`
(default, A100), `sm_90` or `sm_90a` (H100); other values fail before compilation.
It checks:

1. `cubin -> fatbinary -> fatbin -> cuobjdump -> cubin` is byte-identical.
2. Native raw-fatbin extraction from the generated `.so`, followed by cubin
   extraction, yields the same cubin hashes as direct `.so -> cuobjdump` extraction.

```sh
# A100 host
NVSASM_CUDA_BIN=/usr/local/cuda/bin NVSASM_TEST_ARCH=sm_80 python3 -I tools/test_fatbin_tool.py -v
# H100 host
NVSASM_CUDA_BIN=/usr/local/cuda/bin NVSASM_TEST_ARCH=sm_90a python3 -I tools/test_fatbin_tool.py -v
```

This test requires `nvcc`, `fatbinary`, `cuobjdump`, and a working host C++ compiler.
It neither loads the `.so` nor runs GPU code. To keep all scratch work in an
authorized parent directory, set `TMPDIR` to a new isolated subdirectory first.

**Current verification:** on Windows, 37 tests ran: 35 passed and 2 were skipped
(POSIX FIFO and NVIDIA integration). The parser also accepted all 12 existing
real cubins under `out/sm120-linux-run-001/extracted/run-001/corpus`: six each for
`sm_120` and `sm_120a`, including `sm_120a/LDC/v1.cubin` and its exact constant-section
alias. Targets were retained. That is structural ELF validation, not a conversion
roundtrip.
The real CUDA integration test has **not run**: no local NVIDIA tools were found,
and the authorized remote endpoint was unavailable on both connection attempts.
Consequently, NVIDIA help text, real extraction-list spelling, shared-library
embedding, and end-to-end CUDA roundtrip remain unverified in this session. The
runtime help gates and opt-in test expose that dependency rather than claiming a
real NVIDIA result from mocks. No existing remote library or project data was read,
transferred, modified, or published.
