# Launch the authored add3 kernel

These are **opt-in, private examples** for loading an explicitly supplied, trusted
cubin and launching one named kernel using the CUDA **Driver API**. Neither
launcher scans or automatically executes project artifacts. Python uses only its
standard library; C++ links the driver library, not `cudart`.

**Current test policy: A100 and H100 only.** Use SM80 on A100 and SM90/SM90a on H100. Verify the selected GPU with `nvidia-smi` before running either launcher. Do not run these examples on RTX/Blackwell devices. The helpers do not infer a kernel ABI or automatically select a matching target.

## Exact parameter contract

Both launchers support **only** this schema, in this order:

```ptx
.param .u64 a,
.param .u64 b,
.param .u64 c,
.param .u64 out,
.param .u32 n
```

The first four values are 64-bit device addresses of contiguous `uint32` arrays,
not host pointers. The kernel must compute
`out[i] = (a[i] + b[i] + c[i]) mod 2**32` for `0 <= i < n`, ignoring other threads.
It must work with a 256-thread one-dimensional block, no dynamic shared memory,
and nonaliasing arrays. `n` is restricted to `1..1048576` (default `4099`, which
exercises the last partial block). The default device ordinal is `0`.

`add3.ptx` is an authored bounds-checked implementation with PTX `.version 7.8`
and `.target sm_80` for A100. Supplying another symbol name does **not** make either
launcher a generic kernel tester or infer that symbol's signature. Only use a
symbol implementing this exact ABI and computation. CUDA cannot reliably reject
all signature mismatches: they can cause invalid accesses or silent corruption.
A cubin is executable code, not a sandboxed input.

## Build the cubin

Use an existing compatible CUDA toolkit. The default PTX requires CUDA 11.8+
(PTX 7.8); the H100 variants below use PTX 8.5 and require CUDA 12.6+.
Commands run in this directory. Use new output paths and do not overwrite goldens.

```sh
# A100 only
ptxas -arch=sm_80 add3.ptx -o add3.sm80.cubin
```

Generate separate H100 variants without modifying the A100 source. This command
works with Python on Windows or Linux, preserves line endings, and refuses existing
variant files:

```sh
python -I -c "from pathlib import Path; s=Path('add3.ptx').read_bytes(); variants=[(t,s.replace(b'.version 7.8',b'.version 8.5').replace(b'.target sm_80',('.target '+t).encode())) for t in ('sm_90','sm_90a')]; [(Path('add3.'+t+'.ptx').open('xb').write(data)) for t,data in variants]"
# H100 only
ptxas -arch=sm_90 add3.sm_90.ptx -o add3.sm90.cubin
ptxas -arch=sm_90a add3.sm_90a.ptx -o add3.sm90a.cubin
```

An A100 cannot execute SM90/SM90a code. For H100 tests use the explicitly compiled
H100 variants rather than treating an SM80 image as evidence for SM90 encoding.
SM90a has architecture-specific compatibility restrictions. These examples do not
install CUDA, connect to remote machines, or infer another architecture.

The target/PTX-version changes above have not yet been compiled or run on either
GPU; CPU-only mock tests do not establish hardware validation.

## Python (64-bit Python 3.11+)

```sh
python launch.py ./add3.sm80.cubin
python launch.py ./add3.sm80.cubin add3 --n 257 --device 0
# On H100, use the matching image:
python launch.py ./add3.sm90a.cubin add3 --n 257 --device 0
```

Callable interface (import `launch` from this directory):

```python
from launch import run_add3

values = run_add3("./add3.sm80.cubin", kernel="add3", n=4099, device=0)
# values is list[int], already checked element-by-element modulo 2**32.
```

The launcher loads `libcuda.so.1` on Linux or `nvcuda.dll` on Windows. The toolkit
is not needed to run Python once a compatible cubin exists. An unavailable driver
produces a clear load error; missing symbols, module compatibility problems and
launch/synchronization failures include the CUDA error and a diagnostic hint.

## C++ (64-bit, C++17)

Linux, with an existing toolkit and driver development library on the linker path:

```sh
CUDA_HOME=/usr/local/cuda
g++ -std=c++17 -O2 -Wall -Wextra -I"$CUDA_HOME/include" \
    launch.cpp -o launch_add3 -lcuda
./launch_add3 ./add3.sm80.cubin
./launch_add3 ./add3.sm80.cubin add3 257 0
```

If the linker cannot find `-lcuda`, add `-L/path/to/driver/library` before `-lcuda`.
For **linking only**, a toolkit stub can be used instead:

```sh
g++ -std=c++17 -O2 -Wall -Wextra -I"$CUDA_HOME/include" \
    launch.cpp -o launch_add3 -L"$CUDA_HOME/lib64/stubs" -lcuda
```

Some toolkit layouts put stubs in
`$CUDA_HOME/targets/x86_64-linux/lib/stubs`. **Never add the stub directory to
`LD_LIBRARY_PATH` or a runtime rpath.** Execution needs the real NVIDIA driver's
`libcuda.so.1`. If that library is absent, the OS loader reports the missing
library before `main`; otherwise `cuInit` reports driver initialization errors.
The Python example can report a missing driver directly without a link step.

C++ CLI: `launch_add3 TRUSTED.cubin [kernel [n [device]]]`.
The source also provides
`std::vector<std::uint32_t> run_add3(const std::string& cubin, const std::string& kernel = "add3", std::uint32_t n = 4099, int device = 0)`.
It supports the CUDA 12.x and 13.x `cuCtxCreate` header signatures.

## Validation and cleanup

Both implementations fill deterministic inputs including unsigned overflow,
initialize output to a sentinel, allocate four device buffers, load the module,
resolve the exact symbol, launch, synchronize, copy back, and compare every
result. `kernelParams` contains pointers to **host argument storage** holding the
four device addresses and the `uint32` count; it does not contain device addresses
directly. Inputs, parameters and output remain alive throughout the launch.

Python uses `finally` and C++ uses RAII. They attempt to release every successfully
allocated buffer, the module, and the newly created context on success or error.
Cleanup failures cannot prevent later cleanup attempts and are reported without
hiding the original error. A failed CUDA driver/context may itself prevent
successful release; the examples cannot guarantee recovery from device loss or
an OS-killed process.

CPU-only tests (no CUDA library load or GPU execution):

```sh
python -B test_launch.py
```

The tests exercise the Python argument packing, 64-bit addresses, partial-block
launch geometry, unsigned overflow checks, invalid arguments, allocation/load/
launch/copy failure teardown, and cleanup-error handling using a mock driver.
Passing them does not validate PTX assembly, C++ compilation, driver ABI behavior,
or GPU execution. No hardware run is required or performed by these tests.
