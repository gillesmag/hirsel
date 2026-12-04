// One instance owns all of these objects. Only the raw call boundary resets them.
#include <stdint.h>
#include <stddef.h>
typedef uint64_t word;
typedef uint32_t addr;
// The compute target lays out lanes in little-endian order at both packet widths.
typedef union {
    int8_t i8[32];   uint8_t u8[32];
    int16_t i16[16]; uint16_t u16[16];
    int32_t i32[8];  uint32_t u32[8]; float f32[8];
    int64_t i64[4];  uint64_t u64[4]; double f64[4];
} VectorBytes;
typedef struct Frame Frame;
typedef void (*Resume)(Frame *);
struct Frame {
    Resume resume;
    Frame *parent;
    word caller_site;
    unsigned pc;
};
#if HAS_MAP_OPS
typedef struct { word lanes[4], bytes; } MapHash;
#endif
typedef struct { word w[4]; } GlueEntry;
typedef struct {
    Frame *top;
    unsigned stack_used;
    unsigned stack_limit;
    unsigned status;
    unsigned failed;
    word next_dest_id;
    GlueEntry *glue_items;
    size_t glue_len, glue_cap;
    GlueEntry glue_pop_buf;
#if HAS_MAP_OPS
    MapHash map_hash;
    MapHash map_strong;
    word map_fast[2];
#endif
} Invocation;
static Invocation invocation;
static unsigned char *activation_storage(void);
static size_t activation_capacity(void);
#define FRAME_STRIDE(size) (((size) + FRAME_ALIGN - 1u) & ~(size_t)(FRAME_ALIGN - 1u))
static unsigned stopped(void) { return invocation.status >= 2; }
static word next_dest_id(void) {
    if (invocation.next_dest_id == UINT64_MAX) {
        invocation.status = 5;
        return 0;
    }
    return ++invocation.next_dest_id;
}
static __attribute__((noinline)) Frame *push(Resume resume, size_t size, word caller_site) {
    if (size > activation_capacity() - invocation.stack_used) {
        invocation.status = 4; // Engine reserve exhausted.
        return 0;
    }
    Frame *next = (Frame *)(activation_storage() + invocation.stack_used);
    next->parent = invocation.top;
    next->resume = resume;
    next->caller_site = caller_site;
    next->pc = 0;
    invocation.stack_used += size;
    invocation.top = next;
    return next;
}
static __attribute__((noinline)) void pop(Frame *f) {
    invocation.top = f->parent;
    invocation.stack_used = (unsigned)((unsigned char *)f - activation_storage());
}
static float f32(word bits) {
    uint32_t lo = (uint32_t)bits;
    return __builtin_bit_cast(float, lo);
}
static double f64(word bits) {
    return __builtin_bit_cast(double, bits);
}
static word bits32(float x) {
    return __builtin_isnan(x) ? 0x7fc00000u : __builtin_bit_cast(uint32_t, x);
}
static word bits64(double x) {
    return __builtin_isnan(x) ? 0x7ff8000000000000ull : __builtin_bit_cast(word, x);
}
extern float fmaf(float, float, float);
extern double fma(double, double, double);
extern void hirsel_core_sha256_blocks(uint32_t *, const uint8_t *, uint64_t);
extern void hirsel_core_sha512_blocks(uint64_t *, const uint8_t *, uint64_t);
extern void hirsel_core_sha1_blocks(uint32_t *, const uint8_t *, uint64_t);
extern void hirsel_core_sha1_compress(uint32_t *, const uint8_t *, uint64_t);
extern uint32_t hirsel_core_crc32c(uint32_t, const uint8_t *, uint64_t);
extern uint64_t hirsel_core_crc64nvme(uint64_t, const uint8_t *, uint64_t);
extern uint32_t hirsel_core_crc32c_combine(uint32_t, uint32_t, uint64_t);
extern uint64_t hirsel_core_crc64nvme_combine(uint64_t, uint64_t, uint64_t);
extern uint64_t hirsel_core_xxh3_short(const uint8_t *, uint64_t);
extern void hirsel_core_xxh3_stripes(uint64_t *, const uint8_t *, const uint8_t *, uint64_t);
extern void hirsel_core_argon2id_raw(
    const uint8_t *, uint32_t, const uint8_t *, uint32_t,
    const uint8_t *, uint32_t, const uint8_t *, uint32_t,
    uint32_t, uint32_t, uint32_t, uint8_t *, uint32_t, void *);
extern uint64_t hirsel_core_ed25519_verify(const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t);
extern uint64_t hirsel_core_p256_verify(const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t);
extern uint64_t hirsel_core_p256_verify_der(const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t);
extern uint64_t hirsel_core_p384_verify(const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t);
extern uint64_t hirsel_core_p384_verify_der(const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t);
extern uint64_t hirsel_core_rsa_verify_pkcs1_sha256(const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t);
extern uint64_t hirsel_core_rsa_verify_pss_sha256(const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t, const uint8_t *, uint64_t);
#if HAS_PACKET_OPS
extern word hirsel_core_packet_import_traffic(word profile, word suite, word use,
    uint8_t *secret, word secret_len, word room, word *schedule_out, word *result);
extern word hirsel_core_packet_sealer(word schedule, word space, word domain, word floor, word room,
    word *sealer_out, word *result);
extern word hirsel_core_packet_opener(word schedule, word space, word room, word *opener_out, word *result);
extern word hirsel_core_packet_retire(word schedule, word space);
extern word hirsel_core_packet_seal_into(word sealer, word sequence,
    const uint8_t *plain, word plain_len, const uint8_t *header, word header_len,
    const uint8_t *extra, word extra_len, uint8_t *out, word available, word *result);
extern word hirsel_core_packet_open_into(word opener, word domain, word sequence,
    const uint8_t *header, word header_len, const uint8_t *sealed, word sealed_len,
    const uint8_t *extra, word extra_len, uint8_t *out, word available, word *result);
extern word hirsel_core_packet_schedule_release(word handle);
extern word hirsel_core_packet_sealer_release(word handle);
extern word hirsel_core_packet_opener_release(word handle);
extern void hirsel_core_packet_reset(void);
#endif
static unsigned fits(word p, word size) {
    return p <= MEMORY_BYTES && size <= MEMORY_BYTES - p;
}
// Each dispatcher returns immediately on a refused copy.
static __attribute__((noinline)) unsigned copy_bytes(addr dst, addr src, word size) {
    if (!fits(dst, size) || !fits(src, size)) { invocation.status = 2; return 0; }
    __builtin_memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, size);
    return 1;
}
static word load(word p, unsigned size) {
    if (!fits(p,size)) { invocation.status = 2; return 0; }
    word w = 0;
    __builtin_memcpy(&w, (const void *)(uintptr_t)p, size);
    return w;
}
static void store(word p, word w, unsigned size) {
    if (!fits(p,size)) { invocation.status = 2; return; }
    __builtin_memcpy((void *)(uintptr_t)p, &w, size);
}
static unsigned compare_bytes(addr left, word ln, addr right, word rn) {
    if (!fits(left, ln) || !fits(right, rn)) { invocation.status = 2; return 0; }
    const uint8_t *a = (const uint8_t *)(uintptr_t)left;
    const uint8_t *b = (const uint8_t *)(uintptr_t)right;
    for (word i = 0, n = ln < rn ? ln : rn; i < n; ++i) {
        if (a[i] != b[i]) return a[i] < b[i] ? 255u : 1u;
    }
    return ln == rn ? 0 : ln < rn ? 255u : 1u;
}
