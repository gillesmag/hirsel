// The runtime members share these declarations; runtime.c defines the state.
// One instance owns all of these objects. Only the compute ABI resets them.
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
typedef struct { word lanes[4], bytes; } MapHash;
typedef struct { word hash[4]; uint32_t size; uint8_t bytes[32]; } GlueEntry;
// The words before `glue_items` are the fixed word `hirsel_invocation`: the
// lowering reads and writes them at the offsets of layout.h. The rest is the
// runtime's own.
typedef struct {
    unsigned status;
    unsigned failed;
    unsigned stack_limit;
    unsigned pad;
    word result[4];
    word next_dest_id;
    GlueEntry *glue_items;
    size_t glue_len, glue_cap;
    MapHash map_hash;
    MapHash map_strong;
    word map_fast[2];
} Invocation;
_Static_assert(offsetof(Invocation, status) == HIRSEL_INVOCATION_STATUS, "invocation.status");
_Static_assert(offsetof(Invocation, failed) == HIRSEL_INVOCATION_FAILED, "invocation.failed");
_Static_assert(offsetof(Invocation, stack_limit) == HIRSEL_INVOCATION_STACK_LIMIT, "invocation.stack_limit");
_Static_assert(offsetof(Invocation, result) == HIRSEL_INVOCATION_RESULT, "invocation.result");
_Static_assert(offsetof(Invocation, next_dest_id) == HIRSEL_INVOCATION_BYTES, "invocation's fixed words");
extern Invocation hirsel_invocation;
#define invocation hirsel_invocation

// What the closing unit fixes for its module.
typedef struct {
    word memory_bytes;
    unsigned stack_bytes;
    unsigned cleanup_bytes;
    unsigned wire_input_bytes;
    unsigned entry_count;
    const unsigned char *entry_roles;
    unsigned char *activations;
    unsigned activations_bytes;
    unsigned map_key;
    unsigned packet_fixture;
} Profile;
_Static_assert(offsetof(Profile, memory_bytes) == HIRSEL_PROFILE_MEMORY_BYTES, "profile.memory_bytes");
_Static_assert(offsetof(Profile, stack_bytes) == HIRSEL_PROFILE_STACK_BYTES, "profile.stack_bytes");
_Static_assert(offsetof(Profile, cleanup_bytes) == HIRSEL_PROFILE_CLEANUP_BYTES, "profile.cleanup_bytes");
_Static_assert(offsetof(Profile, wire_input_bytes) == HIRSEL_PROFILE_WIRE_INPUT_BYTES, "profile.wire_input_bytes");
_Static_assert(offsetof(Profile, entry_count) == HIRSEL_PROFILE_ENTRY_COUNT, "profile.entry_count");
_Static_assert(offsetof(Profile, entry_roles) == HIRSEL_PROFILE_ENTRY_ROLES, "profile.entry_roles");
_Static_assert(offsetof(Profile, activations) == HIRSEL_PROFILE_ACTIVATIONS, "profile.activations");
_Static_assert(offsetof(Profile, activations_bytes) == HIRSEL_PROFILE_ACTIVATIONS_BYTES, "profile.activations_bytes");
_Static_assert(offsetof(Profile, map_key) == HIRSEL_PROFILE_MAP_KEY, "profile.map_key");
_Static_assert(offsetof(Profile, packet_fixture) == HIRSEL_PROFILE_PACKET_FIXTURE, "profile.packet_fixture");
_Static_assert(sizeof(Profile) == HIRSEL_PROFILE_BYTES, "profile");
extern const Profile hirsel_profile;
#define MEMORY_BYTES (hirsel_profile.memory_bytes)
#define STACK_BYTES (hirsel_profile.stack_bytes)
#define WIRE_INPUT_BYTES (hirsel_profile.wire_input_bytes)
#define ENTRY_COUNT (hirsel_profile.entry_count)
#define entry_roles (hirsel_profile.entry_roles)

static unsigned stopped(void) { return invocation.status >= HIRSEL_STATUS_ADDRESS; }
static word next_dest_id(void) {
    if (invocation.next_dest_id == UINT64_MAX) {
        invocation.status = HIRSEL_STATUS_COUNTER;
        return 0;
    }
    return ++invocation.next_dest_id;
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
// Only a module that holds a packet owner links the packet provider, and only
// then has provider tables to wipe or owners to release, so the runtime names
// the provider weakly and a module without packet operations links none of it.
extern word hirsel_core_packet_schedule_release(word handle) __attribute__((weak));
extern word hirsel_core_packet_sealer_release(word handle) __attribute__((weak));
extern word hirsel_core_packet_opener_release(word handle) __attribute__((weak));
extern void hirsel_core_packet_reset(void) __attribute__((weak));
static unsigned fits(word p, word size) {
    return p <= MEMORY_BYTES && size <= MEMORY_BYTES - p;
}
static unsigned copy_bytes(addr dst, addr src, word size) {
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
