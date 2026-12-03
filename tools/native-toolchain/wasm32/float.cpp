// WebAssembly has no scalar fused multiply-add instruction. Use the implementation
// from the same pinned LLVM source as the code generator and linker.
#define LIBC_COPT_USE_C_ASSERT
#define LIBC_ASSERT(condition) ((condition) ? (void)0 : __builtin_trap())
#define LIBC_MATH (LIBC_MATH_NO_ERRNO | LIBC_MATH_NO_EXCEPT | LIBC_MATH_ASSUME_ROUND_NEAREST_ONLY)
#define LIBC_NAMESPACE hirsel_math
#define LIBC_FULL_BUILD
#include "src/__support/FPUtil/generic/FMA.h"

extern "C" double fma(double x, double y, double z) {
    // A nonzero exact product plus zero rounds once, even when it rounds
    // to negative zero. Keep the generic path for exact zero products,
    // where the signs of both zeros determine the result.
    double result = z == 0.0 && x != 0.0 && y != 0.0
                        ? x * y
                        : hirsel_math::fputil::generic::fma<double>(x, y, z);
    return __builtin_isnan(result) ? __builtin_nan("") : result;
}

extern "C" float fmaf(float x, float y, float z) {
    float result = hirsel_math::fputil::generic::fma<float>(x, y, z);
    return __builtin_isnan(result) ? __builtin_nanf("") : result;
}
