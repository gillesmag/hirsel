// The same pointer ABI as the Cranelift legalization probe. WIDTH and LANES select the shape.
#include <stdint.h>
#if WIDTH == 32
typedef float Float;
typedef uint32_t Word;
typedef int32_t Signed;
#define INFINITY_WORD 0x7f800000u
#define NAN_WORD 0x7fc00000u
#else
typedef double Float;
typedef uint64_t Word;
typedef int64_t Signed;
#define INFINITY_WORD 0x7ff0000000000000ull
#define NAN_WORD 0x7ff8000000000000ull
#endif
typedef Float V __attribute__((ext_vector_type(LANES)));
typedef Word U __attribute__((ext_vector_type(LANES)));
typedef Signed S __attribute__((ext_vector_type(LANES)));
static V load(const void *p) { V v; __builtin_memcpy(&v,p,sizeof v); return v; }
static void observe(void *p, V value) {
    U bits = __builtin_bit_cast(U,value);
    U magnitude = bits & ((Word)-1 >> 1);
    bits = magnitude > INFINITY_WORD ? (U)NAN_WORD : bits;
    __builtin_memcpy(p,&bits,sizeof bits);
}
#define JOIN(a,b,c) a##b##x##c
#define BUILD(a,b,c) JOIN(a,b,c)
#define FN(op) void BUILD(op,WIDTH,LANES)(const void *a, const void *b, const void *c, void *out)
FN(mul_add) { observe(out, __builtin_elementwise_fma(load(a),load(b),load(c))); }
FN(mul_then_add) { observe(out, load(a)*load(b)+load(c)); }
FN(lt) {
    S bits = __builtin_bit_cast(S, load(a)<load(b));
    __builtin_memcpy(out,&bits,sizeof bits);
}
FN(select) {
    S mask = __builtin_bit_cast(S,load(a));
    observe(out, mask < 0 ? load(b) : load(c));
}
FN(shuffle) {
    V value = load(a);
    value[0] = load(b)[LANES-1];
    observe(out, value);
}
#if WIDTH == 64
FN(from_u64) {
    U words = __builtin_bit_cast(U,load(a));
    observe(out,__builtin_convertvector(words,V));
}
#endif
