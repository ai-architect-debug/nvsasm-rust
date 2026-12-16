#!/usr/bin/env python3
"""Opt-in launch of a TRUSTED cubin with the documented add3 ABI; no ABI inference."""

import argparse
import ctypes as C
import os
from pathlib import Path
import sys

MAX_N = 1 << 20
MASK = 0xFFFFFFFF
U32, U64, PTR = C.c_uint32, C.c_uint64, C.c_void_p


class Driver:
    def __init__(self):
        name = "nvcuda.dll" if os.name == "nt" else "libcuda.so.1"
        try:
            self.lib = C.WinDLL(name) if os.name == "nt" else C.CDLL(name)
        except OSError as exc:
            raise RuntimeError(f"Cannot load CUDA driver {name}: {exc}. "
                               "Install/use an NVIDIA driver (not a CUDA stub).") from exc
        signatures = {
            "cuInit": [C.c_uint],
            "cuDeviceGet": [C.POINTER(C.c_int), C.c_int],
            "cuCtxCreate_v2": [C.POINTER(PTR), C.c_uint, C.c_int],
            "cuCtxDestroy_v2": [PTR],
            "cuModuleLoad": [C.POINTER(PTR), C.c_char_p],
            "cuModuleUnload": [PTR],
            "cuModuleGetFunction": [C.POINTER(PTR), PTR, C.c_char_p],
            "cuMemAlloc_v2": [C.POINTER(U64), C.c_size_t],
            "cuMemFree_v2": [U64],
            "cuMemcpyHtoD_v2": [U64, PTR, C.c_size_t],
            "cuMemcpyDtoH_v2": [PTR, U64, C.c_size_t],
            "cuLaunchKernel": [PTR] + [C.c_uint] * 7 + [PTR, C.POINTER(PTR), C.POINTER(PTR)],
            "cuCtxSynchronize": [],
            "cuGetErrorName": [C.c_int, C.POINTER(C.c_char_p)],
            "cuGetErrorString": [C.c_int, C.POINTER(C.c_char_p)],
        }
        for symbol, args in signatures.items():
            try:
                fn = getattr(self.lib, symbol)
            except AttributeError as exc:
                raise RuntimeError(f"CUDA driver lacks required entry point {symbol}") from exc
            fn.argtypes, fn.restype = args, C.c_int

    def call(self, symbol, *args, hint=""):
        code = getattr(self.lib, symbol)(*args)
        if code:
            name, text = C.c_char_p(), C.c_char_p()
            self.lib.cuGetErrorName(code, C.byref(name))
            self.lib.cuGetErrorString(code, C.byref(text))
            detail = (text.value or b"unknown error").decode("utf-8", "replace")
            label = (name.value or b"CUDA_ERROR").decode("ascii", "replace")
            raise RuntimeError(f"{symbol}: {label} ({code}): {detail}. {hint}".rstrip())


def run_add3(cubin, kernel="add3", n=4099, device=0):
    """Return verified list[int]; kernel ABI is (u64 a,b,c,out, u32 n).

    Python 3.11+, 64-bit host, NVIDIA driver and compatible GPU required.
    Only pass a trusted kernel implementing uint32 a+b+c modulo 2**32.
    """
    if type(n) is not int or not 1 <= n <= MAX_N:
        raise ValueError(f"n must be an integer in 1..{MAX_N}")
    if type(device) is not int or not 0 <= device <= 0x7FFFFFFF:
        raise ValueError("device must be a nonnegative signed-32-bit integer")
    if not isinstance(kernel, str) or not kernel or "\0" in kernel:
        raise ValueError("kernel must be a nonempty symbol without NUL characters")
    try:
        symbol = kernel.encode("ascii")
    except UnicodeEncodeError as exc:
        raise ValueError("kernel must be an ASCII symbol") from exc
    if C.sizeof(PTR) != 8:
        raise RuntimeError("This example requires a 64-bit Python process")
    path = Path(cubin).resolve(strict=True)
    if not path.is_file():
        raise ValueError("cubin must name a regular file")
    array = U32 * n
    host = [array(*((i * 17 + 0xFFFFFF00) & MASK for i in range(n))),
            array(*((i * 31 + 123) & MASK for i in range(n))),
            array(*((i * 7 + 0x80000000) & MASK for i in range(n))),
            array(*([0xDEADBEEF] * n))]
    driver = Driver()
    ctx, module, function = PTR(), PTR(), PTR()
    buffers = []
    try:
        driver.call("cuInit", 0)
        dev = C.c_int()
        driver.call("cuDeviceGet", C.byref(dev), device, hint="Check the device ordinal.")
        driver.call("cuCtxCreate_v2", C.byref(ctx), 0, dev)
        driver.call("cuModuleLoad", C.byref(module), os.fsencode(path),
                    hint="Check the cubin, its SM target, GPU and driver compatibility.")
        driver.call("cuModuleGetFunction", C.byref(function), module, symbol,
                    hint=f"Missing kernel {kernel!r}? Use its exact exported symbol.")
        for values in host:
            ptr = U64()
            driver.call("cuMemAlloc_v2", C.byref(ptr), n * 4)
            buffers.append(ptr)
            driver.call("cuMemcpyHtoD_v2", ptr, C.cast(values, PTR), n * 4)
        # Each entry points to HOST STORAGE holding one argument's value.
        # Do not place device addresses directly in the kernelParams array.
        count = U32(n)
        args = (PTR * 5)(*(C.cast(C.byref(v), PTR) for v in [*buffers, count]))
        hint = "Kernel must match add3's four-device-pointers + uint32 ABI and 256-thread block."
        driver.call("cuLaunchKernel", function, (n + 255) // 256, 1, 1,
                    256, 1, 1, 0, None, args, None, hint=hint)
        driver.call("cuCtxSynchronize", hint=hint)
        driver.call("cuMemcpyDtoH_v2", C.cast(host[3], PTR), buffers[3], n * 4)
        result = list(host[3])
        for i, actual in enumerate(result):
            expected = (host[0][i] + host[1][i] + host[2][i]) & MASK
            if actual != expected:
                raise RuntimeError(f"Verification failed at {i}: got {actual:#010x}, "
                                   f"expected {expected:#010x}; check kernel logic/ABI.")
        return result
    finally:
        # Attempt EVERY teardown even if one fails; preserve the primary failure.
        primary, errors = sys.exc_info()[1], []
        cleanup = [("cuMemFree_v2", ptr) for ptr in reversed(buffers)]
        if module.value:
            cleanup.append(("cuModuleUnload", module))
        if ctx.value:
            cleanup.append(("cuCtxDestroy_v2", ctx))
        for name, value in cleanup:
            try:
                driver.call(name, value)
            except Exception as exc:
                errors.append(str(exc))
        if errors:
            message = "CUDA cleanup errors: " + "; ".join(errors)
            if primary is not None:
                primary.add_note(message)
            else:
                raise RuntimeError(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cubin", help="trusted cubin with the documented add3 ABI")
    parser.add_argument("kernel", nargs="?", default="add3", help="exact exported symbol")
    parser.add_argument("--n", type=int, default=4099)
    parser.add_argument("--device", type=int, default=0)
    args = parser.parse_args()
    try:
        result = run_add3(args.cubin, args.kernel, args.n, args.device)
    except (OSError, ValueError, RuntimeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        for note in getattr(exc, "__notes__", []):
            print(note, file=sys.stderr)
        return 1
    print(f"PASS: {args.kernel}, {len(result)} uint32 elements, device {args.device}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
