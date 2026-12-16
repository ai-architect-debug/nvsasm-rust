# SM120 test preparation

**Historical record — inactive test target.** The current user-directed hardware-test policy allows only A100 and H100. Do not rerun the RTX/SM120 commands below unless the user changes that policy. Retain the completed results without treating them as current A100/H100 validation.

Test-host notes, 2026-12-16. Host access details are omitted; the corpus material is not part of this repository.

## Authorized host and verified tools

```text
ssh <user>@<sm120-test-host>
```

- GPU: NVIDIA RTX PRO 6000 Blackwell Server Edition.
- Compute capability: 12.0; reported memory: 97,887 MiB.
- Driver: 580.95.05.
- CUDA root: `/usr/local/cuda-12.8` (`/usr/local/cuda` resolves here).
- ptxas: 12.8.93, build `cuda_12.8.r12.8/compiler.35583870_0`.
- nvdisasm: 12.8.90, build `cuda_12.8.r12.8/compiler.35538042_0`.
- Both tools explicitly list `sm_120` and `sm_120a` support.
- Linux x86-64 container; GCC 11.4.0 available.

The Rust target parser now accepts `sm120a`, `sm_120a` and `120a` as aliases of the SM120 encoder backend. Requested target spelling and original ELF flags are retained. The suffix does not enable unvalidated control packing or instruction encoding.

## Isolated workspace

```text
$WORK/
  bootstrap/               # partial initial installer download, not executed
  linux-bootstrap-download/ # retained partial SFTP transfer; not used unverified
  mirror-components/       # completed archives checked against official SHA-256
  toolchain/               # installed isolated Rust 1.85.1 toolchain
  cargo/                   # private Cargo home and offline source configuration
  dependencies/vendor/     # pinned Cargo sources, no remote registry access
  source/project/          # source snapshot, no SVN metadata
  source/inputs/demos/src/ # three reviewed original PTX inputs
  run-001/                 # completed native Linux validation and six-case corpus
  release-regression-001/  # optimized tests and eight-target ABI regressions
```

Rust is pinned to 1.85.1. The initial direct download from the server was stopped because it sustained roughly 9 KB/s. An SFTP toolchain transfer also stalled and was stopped; partial files remain for diagnosis. Installation completed using `rsproxy.cn` component archives, each verified against SHA-256 values independently obtained from the official `static.rust-lang.org` 1.85.1 manifest. Already complete verified archives were reused. No archive was extracted/executed before checksum verification. Cargo dependencies were transferred successfully and vendored from the pinned lockfile; all native builds ran offline. No system package installation was required.

No global shell profiles, system toolkit or existing demo directories are changed. Only this project snapshot and the three original PTX seeds were transferred; proprietary kernel harvests were not transferred. Existing server demo packs are left untouched.

## Test scope

Manifest: `corpus/sm120-seeds.json`.
Runner: `tools/prepare_sm120.py` (Python standard library only; invoke with `python3 -I`).

| Seed | Purpose | Targets |
| --- | --- | --- |
| NvidiaSDM `IADD3.ptx` | Integer/carry arithmetic, two kernels, branches | SM120, SM120a |
| NvidiaSDM `FFMA.ptx` | FP32 rounding/FTZ/saturation/immediates | SM120, SM120a |
| NvidiaSDM `LDC.ptx` | Constant data sections and indexed loads | SM120, SM120a |

Each original source is retained verbatim and hashed. The generated variant changes only its simple `.version` to **8.7** and `.target` to the requested target. A compound/ambiguous target directive is rejected, not silently simplified. Per-case compilation flags are empty for these reviewed seeds.

This produces six required cases. They test common operations, **not SM120a-exclusive instruction coverage**. Existing Hopper `Expect-SASS` regexes remain in the preserved sources but are not used as Blackwell acceptance rules. The initial check verifies only base mnemonic presence and records all observed mnemonics.

### Per-case stages

1. `ptxas -arch=<target> input.ptx -o v1.cubin`.
2. `nvdisasm --print-instruction-encoding v1.cubin` → `input.sass`.
3. Rust `inspect v1.cubin`.
4. Rust `replay v1.cubin -o replay.cubin --target <target>`.
5. Rust `compare v1.cubin replay.cubin --report replay-diff.json`, plus independent direct byte comparison in the runner.
6. Record strict assembly as **blocked**, strict comparison as **not_run**, and GPU execution as **not_run**.

The runner captures tool/executable/source/output hashes, command arrays, versions, logs, status and timestamps. It preserves failures and returns nonzero if any required preparation case fails. Every output directory must be fresh. It does not merge stale results or overwrite existing outputs.

The replay file is deliberately named `replay.cubin`, not `v2.cubin`: zero instructions are independently encoded. Successful preparation must never be reported as a successful SASS assembly round trip.

## Reproduction on the host

The isolated Rust installation is complete. To repeat validation:

```bash
work=$WORK   # the isolated workspace on the test host
bash "$work/source/project/tools/validate_sm120_host.sh" "$work" run-002
```

Use a new run name each time. The validation script performs formatting, Rust tests, strict Clippy, Python tests, release build, and the six-case preparation. Compiler parallelism is capped at four jobs. It makes no CUDA driver launches.

To prepare only, with an already built binary:

```bash
work=$WORK   # the isolated workspace on the test host
project="$work/source/project"
python3 -I "$project/tools/prepare_sm120.py" \
  --manifest "$project/corpus/sm120-seeds.json" \
  --source-root "$work/source/inputs" \
  --cuda-home /usr/local/cuda-12.8 \
  --nvsasm "$project/target/release/nvsasm" \
  --output "$work/fresh-corpus-output"
```

## CUDA ELF ABI discovery

The first real SM120a cubin exposed a bug in the initial target decoder: it assumed the SM number was always in the low flags byte. CUDA 12.8 emits a different ABI for Blackwell. The decoder now uses **OSABI plus ABI version**, with regression tests from these measured headers:

| Target | OSABI / ABI | e_flags |
| --- | --- | --- |
| SM80 | `0x33` / 7 | `0x00500550` |
| SM86 | `0x33` / 7 | `0x00560556` |
| SM90 | `0x33` / 7 | `0x005a055a` |
| SM90a | `0x33` / 7 | `0x005a0d5a` |
| SM100 | `0x41` / 8 | `0x06006402` |
| SM100a | `0x41` / 8 | `0x0600640a` |
| SM120 | `0x41` / 8 | `0x06007802` |
| SM120a | `0x41` / 8 | `0x0600780a` |

For the measured ABI 7 layout the backend comes from flags bits 0–7; for ABI 8 it comes from bits 8–15. Unknown ABI/generation combinations are rejected. All original header bytes, including architecture-specific flags, remain unchanged. This is measured CUDA 12.8 support, not a promise about arbitrary future ABIs.

The same original IADD3 source was compiled for all eight spellings as an additional header probe. **All eight real cubins passed Windows inspect and exact raw replay**, without GPU execution. They remain in `abi-probe/` on the host and local ignored `out/sm120-abi-probe/`. This checks container handling, not the instruction encoder.

The observed SM120a cubin includes new `.nv.compat`, `.nv.capmerc.*` and `.nv.merc.*` sections, retained opaquely. LDC fixtures additionally expose `.nv.constant3` and `.nv.merc.nv.constant.user` as exact aliases of the same non-executable payload. The reader now keeps both indexed views with one byte owner; partial overlaps, executable aliases and header/table overlaps still fail. This corrected a real LDC rejection in the first reader.

Disassembly also includes `&wr`, `&req`, `?trans` and `?WAIT...` annotations, and the 64-bit add kernel emits `IADD.64` rather than the Hopper carry sequence. Full raw disassembly must remain the evidence; a future parser must not discard these fields or silently reuse Hopper feature assumptions.

## Validation status

Local Windows checks: **28 Rust tests and 13 Python tests passed**, formatting, strict Clippy and release build passed. All **13 Python tests also pass on the remote Linux host**.

All six source/target variants have compiled and disassembled successfully on CUDA 12.8. The retrieved cubins all pass Windows inspection, required-mnemonic smoke checks and exact raw replay. Evidence is retained remotely under `toolkit-seeds-002/` and locally under ignored `out/sm120-abi-probe/toolkit-seeds-002/`; `windows-seed-results-fixed.json` records the successful comparisons. The earlier failed probe/results remain retained for diagnosis.

A quick shell probe initially failed to rewrite the FFMA source's CRLF target line. The final Python runner handles LF and CRLF without changing line endings and has a regression test for it. This was a preparation bug, not an unsupported instruction.

Native Linux validation **completed successfully** in `run-001` on 2026-12-16. The corpus stage ran from `15:00:56` to `15:00:58` UTC.

| Native Linux check | Result |
| --- | --- |
| Rust 1.85.1 / Cargo 1.85.1 | Installed in isolated prefix |
| `cargo fmt --all -- --check` | Passed |
| `cargo test --workspace --locked` | 23 core + 5 CLI tests passed |
| `cargo test --workspace --release --locked` | The same 28 tests passed in optimized builds |
| Eight real ABI fixtures, SM80 through SM120a | Linux inspect/replay/byte comparison all passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed, zero warnings |
| Python tests | 13 passed |
| `cargo build --workspace --release --locked` | Passed |
| SM120: IADD3, FFMA, LDC | 3/3 compile/disassemble/inspect/replay/compare passed |
| SM120a: IADD3, FFMA, LDC | 3/3 compile/disassemble/inspect/replay/compare passed |
| Strict SASS assembly | Blocked, zero passes |
| GPU kernel execution | Not run, zero launches |

Every case passed the required mnemonic smoke check. All six replay files equal the original cubins in every byte. Downloaded evidence was independently verified on Windows: **36 artifact lengths/SHA-256 hashes checked**, plus direct byte comparison and consistency of all six comparison reports. These are replay checks, not independent instruction encoding.

### Executable and evidence

- Linux executable: `$WORK/source/project/target/release/nvsasm`.
- Executable SHA-256: `56f784f0b79369b2f9648fe0f7c05524255e29e5c944f5bd1e84f72959f142c2`.
- Remote summary: `$WORK/run-001/corpus/summary.json`.
- Local evidence: `out/sm120-linux-run-001/extracted/run-001/` (not versioned).
- Optimized-test and eight-target replay logs: remote `release-regression-001/`, local `out/sm120-linux-run-001/release-regression-001/`.
- Compact versioned result record: [corpus/sm120-linux-results.json](corpus/sm120-linux-results.json).
- Summary SHA-256: `a050f3fd2012d75a4e9b12f5d046b015ea591b30cd1c5ea97703dbaf59a7e976`.
- Downloaded evidence archive SHA-256: `011b1ed834b1efdc23e29d1196d4e287abf4773abe342ea61bdfb1a6bc1e8b29`.
- `run-001/source.sha256` records the exact source files used; local/remote build sources matched before the build.

The full logs, source and transformed PTX, original cubins, SASS, replay cubins and per-case reports are retained. Nothing was committed to SVN and no sensitive material was published.

## Remaining strict-assembly gate

These fixtures prepare the evidence needed for SASS parsing and independent encoding. The full pipeline is still blocked on the SASS frontend, verified SM120 models, typed supplemental fields, sidecar capture and exact-layout code patching. GPU execution and numerical correctness are separate future checks and were not requested as part of this offline preparation.
