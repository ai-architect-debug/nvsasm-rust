"""CPU-only Driver API mock: never loads a CUDA library or executes a cubin."""
import ctypes as C
from pathlib import Path
import unittest
from unittest.mock import patch

import launch


class FakeDriver:
    def __init__(self, fail=None, occurrence=1, corrupt=False, cleanup_error=False):
        self.fail, self.occurrence = fail, occurrence
        self.corrupt, self.cleanup_error = corrupt, cleanup_error
        self.calls, self.memory, self.freed = [], {}, []
        self.allocated = 0

    def call(self, name, *args, **kwargs):
        self.calls.append(name)
        if name == self.fail and self.calls.count(name) == self.occurrence:
            raise RuntimeError(f"mock {name} failure; {kwargs.get('hint', '')}")
        if name == "cuDeviceGet":
            C.cast(args[0], C.POINTER(C.c_int))[0] = 0
        elif name in ("cuCtxCreate_v2", "cuModuleLoad", "cuModuleGetFunction"):
            C.cast(args[0], C.POINTER(C.c_void_p))[0] = 100
        elif name == "cuMemAlloc_v2":
            self.allocated += 1
            address = 0x100000000 + self.allocated * 0x100000
            C.cast(args[0], C.POINTER(C.c_uint64))[0] = address
            self.memory[address] = bytes(args[1])
        elif name == "cuMemcpyHtoD_v2":
            self.memory[args[0].value] = C.string_at(args[1], args[2])
        elif name == "cuLaunchKernel":
            params = args[9]
            pointers = [C.cast(params[i], C.POINTER(C.c_uint64))[0] for i in range(4)]
            n = C.cast(params[4], C.POINTER(C.c_uint32))[0]
            assert args[1:9] == ((n + 255) // 256, 1, 1, 256, 1, 1, 0, None)
            assert args[10] is None
            array = C.c_uint32 * n
            inputs = [array.from_buffer_copy(self.memory[p]) for p in pointers[:3]]
            output = array(*((sum(values) & launch.MASK) for values in zip(*inputs)))
            if self.corrupt:
                output[0] ^= 1
            self.memory[pointers[3]] = bytes(output)
        elif name == "cuMemcpyDtoH_v2":
            C.memmove(args[0], self.memory[args[1].value], args[2])
        elif name == "cuMemFree_v2":
            self.freed.append(args[0].value)
            del self.memory[args[0].value]
            if self.cleanup_error:
                raise RuntimeError("mock cleanup failure")


class LaunchTests(unittest.TestCase):
    def run_fake(self, fake, **kwargs):
        # The path is checked for existence, but the mock never reads/loads it.
        with patch.object(launch, "Driver", return_value=fake):
            return launch.run_add3(Path(__file__), **kwargs)

    def assert_released(self, fake, module=True, context=True):
        self.assertEqual(len(fake.freed), fake.allocated)
        self.assertEqual(fake.memory, {})
        self.assertEqual("cuModuleUnload" in fake.calls, module)
        self.assertEqual("cuCtxDestroy_v2" in fake.calls, context)
        if context:
            self.assertEqual(fake.calls[-1], "cuCtxDestroy_v2")

    def test_success_and_argument_values(self):
        for n in (1, 256, 257, 4099):
            with self.subTest(n=n):
                fake = FakeDriver()
                values = self.run_fake(fake, n=n, kernel="renamed_add3")
                self.assertEqual(len(values), n)
                self.assertEqual(values[0], (0xFFFFFF00 + 123 + 0x80000000) & launch.MASK)
                self.assert_released(fake)
                self.assertEqual(fake.freed, sorted(fake.freed, reverse=True))

    def test_invalid_inputs_never_load_driver(self):
        bad = [{"n": n} for n in (0, -1, launch.MAX_N + 1, True, 1.5)]
        bad += [{"kernel": k} for k in ("", "bad\0name", "非ASCII")]
        bad += [{"device": d} for d in (-1, True, 0x80000000)]
        with patch.object(launch, "Driver") as driver:
            for kwargs in bad:
                with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                    launch.run_add3(Path(__file__), **kwargs)
            driver.assert_not_called()

    def test_failures_always_attempt_teardown(self):
        cases = [("cuInit", 1, False, False),
                 ("cuModuleLoad", 1, False, True),
                 ("cuModuleGetFunction", 1, True, True),
                 ("cuMemAlloc_v2", 3, True, True),
                 ("cuMemcpyHtoD_v2", 2, True, True),
                 ("cuLaunchKernel", 1, True, True),
                 ("cuCtxSynchronize", 1, True, True),
                 ("cuMemcpyDtoH_v2", 1, True, True)]
        for name, occurrence, module, context in cases:
            fake = FakeDriver(fail=name, occurrence=occurrence)
            with self.subTest(name=name), self.assertRaisesRegex(RuntimeError, name):
                self.run_fake(fake, n=17)
            self.assert_released(fake, module=module, context=context)

    def test_verification_failure_and_cleanup_error(self):
        fake = FakeDriver(corrupt=True, cleanup_error=True)
        with self.assertRaisesRegex(RuntimeError, "Verification failed") as caught:
            self.run_fake(fake, n=17)
        self.assertIn("cleanup errors", " ".join(caught.exception.__notes__))
        self.assert_released(fake)

    def test_cleanup_error_after_success(self):
        fake = FakeDriver(cleanup_error=True)
        with self.assertRaisesRegex(RuntimeError, "cleanup errors"):
            self.run_fake(fake, n=17)
        self.assert_released(fake)


if __name__ == "__main__":
    unittest.main()
