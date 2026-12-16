// Opt-in Driver API example; only the documented add3 ABI is supported.
#include <cuda.h>
#include <array>
#include <cstdint>
#include <iostream>
#include <limits>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace {
constexpr std::uint32_t max_n = 1u << 20;
constexpr const char* abi_hint =
    "Kernel must match add3's four-device-pointers + uint32 ABI and 256-thread block.";
static_assert(sizeof(void*) == 8 && sizeof(CUdeviceptr) == 8, "64-bit host required");

std::string cuda_error(CUresult result, const char* operation) {
    const char* name = nullptr;
    const char* detail = nullptr;
    cuGetErrorName(result, &name);
    cuGetErrorString(result, &detail);
    return std::string(operation) + ": " + (name ? name : "CUDA_ERROR") +
           " (" + std::to_string(static_cast<int>(result)) + "): " +
           (detail ? detail : "unknown error");
}

void check(CUresult result, const char* operation, const char* hint = "") {
    if (result != CUDA_SUCCESS)
        throw std::runtime_error(cuda_error(result, operation) + ". " + hint);
}

struct Resources {
    CUcontext context = nullptr;
    CUmodule module = nullptr;
    std::array<CUdeviceptr, 4> memory{};
    Resources() = default;
    Resources(const Resources&) = delete;
    Resources& operator=(const Resources&) = delete;

    bool close() noexcept {
        bool ok = true;
        auto release = [&ok](CUresult result, const char* operation) noexcept {
            if (result != CUDA_SUCCESS) {
                ok = false;
                // No exceptions may escape a destructor, including formatting errors.
                try { std::cerr << "Cleanup: " << cuda_error(result, operation) << '\n'; }
                catch (...) {}
            }
        };
        for (auto it = memory.rbegin(); it != memory.rend(); ++it) {
            if (*it) {
                release(cuMemFree(*it), "cuMemFree");
                *it = 0;
            }
        }
        if (module) {
            release(cuModuleUnload(module), "cuModuleUnload");
            module = nullptr;
        }
        if (context) {
            release(cuCtxDestroy(context), "cuCtxDestroy");
            context = nullptr;
        }
        return ok;
    }
    ~Resources() { close(); }
};

std::uint32_t parse_number(const char* text, std::uint32_t max, const char* label) {
    const std::string value(text);
    if (value.empty() || value.find_first_not_of("0123456789") != std::string::npos)
        throw std::invalid_argument(std::string(label) + " must be a nonnegative integer");
    const auto parsed = std::stoull(value);
    if (parsed > max)
        throw std::invalid_argument(std::string(label) + " exceeds " + std::to_string(max));
    return static_cast<std::uint32_t>(parsed);
}
} // namespace

// Contract: (uint32* a, uint32* b, uint32* c, uint32* out, uint32 n).
// The first four arguments are 64-bit device addresses. No ABI inference occurs.
std::vector<std::uint32_t> run_add3(const std::string& cubin,
                                  const std::string& kernel = "add3",
                                  std::uint32_t n = 4099, int device = 0) {
    if (n == 0 || n > max_n)
        throw std::invalid_argument("n must be in 1..1048576");
    if (device < 0)
        throw std::invalid_argument("device must be nonnegative");
    if (cubin.empty() || cubin.find('\0') != std::string::npos || kernel.empty() ||
        kernel.find('\0') != std::string::npos)
        throw std::invalid_argument("cubin and kernel must be nonempty and contain no NUL");
    std::array<std::vector<std::uint32_t>, 4> host;
    for (auto& values : host) values.resize(n);
    for (std::uint32_t i = 0; i < n; ++i) {
        host[0][i] = i * 17u + 0xFFFFFF00u;
        host[1][i] = i * 31u + 123u;
        host[2][i] = i * 7u + 0x80000000u;
        host[3][i] = 0xDEADBEEFu;
    }
    Resources resources;
    check(cuInit(0), "cuInit", "A working NVIDIA driver is required; do not run against stubs.");
    CUdevice dev;
    check(cuDeviceGet(&dev, device), "cuDeviceGet", "Check the device ordinal.");
#if CUDA_VERSION >= 13000
    check(cuCtxCreate(&resources.context, nullptr, 0, dev), "cuCtxCreate");
#else
    check(cuCtxCreate(&resources.context, 0, dev), "cuCtxCreate");
#endif
    check(cuModuleLoad(&resources.module, cubin.c_str()), "cuModuleLoad",
          "Check the cubin, its SM target, GPU and driver compatibility.");
    CUfunction function;
    check(cuModuleGetFunction(&function, resources.module, kernel.c_str()),
          "cuModuleGetFunction", "Missing kernel? Use its exact exported symbol.");
    const std::size_t bytes = static_cast<std::size_t>(n) * sizeof(std::uint32_t);
    for (std::size_t i = 0; i < host.size(); ++i) {
        check(cuMemAlloc(&resources.memory[i], bytes), "cuMemAlloc");
        check(cuMemcpyHtoD(resources.memory[i], host[i].data(), bytes), "cuMemcpyHtoD");
    }
    // Addresses of HOST argument storage, NOT device addresses themselves.
    void* args[] = {&resources.memory[0], &resources.memory[1], &resources.memory[2],
                    &resources.memory[3], &n};
    check(cuLaunchKernel(function, (n + 255) / 256, 1, 1, 256, 1, 1,
                         0, nullptr, args, nullptr), "cuLaunchKernel", abi_hint);
    check(cuCtxSynchronize(), "cuCtxSynchronize", abi_hint);
    check(cuMemcpyDtoH(host[3].data(), resources.memory[3], bytes), "cuMemcpyDtoH");
    for (std::uint32_t i = 0; i < n; ++i) {
        const auto expected = static_cast<std::uint32_t>(
            static_cast<std::uint64_t>(host[0][i]) + host[1][i] + host[2][i]);
        if (host[3][i] != expected)
            throw std::runtime_error("Verification failed at " + std::to_string(i) +
                ": got " + std::to_string(host[3][i]) + ", expected " +
                std::to_string(expected) + "; check kernel logic/ABI.");
    }
    if (!resources.close())
        throw std::runtime_error("CUDA cleanup failed (see diagnostics above)");
    return std::move(host[3]);
}

int main(int argc, char** argv) {
    if (argc < 2 || argc > 5) {
        std::cerr << "Usage: " << argv[0] << " TRUSTED.cubin [kernel [n [device]]]\n";
        return 2;
    }
    try {
        const std::string kernel = argc > 2 ? argv[2] : "add3";
        const auto n = argc > 3 ? parse_number(argv[3], max_n, "n") : 4099u;
        const int device = argc > 4 ? static_cast<int>(parse_number(
            argv[4], std::numeric_limits<int>::max(), "device")) : 0;
        const auto result = run_add3(argv[1], kernel, n, device);
        std::cout << "PASS: " << kernel << ", " << result.size()
                  << " uint32 elements, device " << device << '\n';
        return 0;
    } catch (const std::exception& error) {
        std::cerr << "error: " << error.what() << '\n';
        return 1;
    }
}
