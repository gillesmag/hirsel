// The Wasm32 compute runtime (V2 R1-R6): this translation unit and the packet
// member packet_rt.c, whose non-hidden symbols together are exactly the surface
// of `compute-rt.json`, which `layout.h` is generated from. Generated code names
// the fixed words and the `hirsel_rt_*` entries; the host names the `hc_*`
// exports; the closing unit of each module defines `hirsel_profile` and
// `hirsel_entry_run`. The hidden `hirsel_runtime_*` services lend runtime.o's
// state to the packet member and are no part of the surface. The runtime makes
// no indirect call: frames run in the closing unit's loop.
#include "layout.h"

#define CAUSE_KIND_START ((word)HIRSEL_CAUSE_KIND_START)
#define CAUSE_CHARGE HIRSEL_CAUSE_CHARGE
#define FRAME_LIST_LINK_BYTES HIRSEL_FRAME_LIST_LINK_BYTES
#define MAP_MIX HIRSEL_MAP_MIX

#include "runtime.h"
Invocation hirsel_invocation;
#include "map.h"
#include "heap.h"

// The abort renderer reads guest memory in place rather than through a reader.
#define HIRSEL_ABORT_FREESTANDING
#define HIRSEL_ABORT_READ(at, out, n) __builtin_memcpy((out), (const void *)(uintptr_t)(at), (n))
#include "abort.c"

#include "causes.h"
#include "steps.h"
#include "resource.h"
#include "packet.h"
#include "abi.h"

// W4.5: the frame that runs next once the current step returns; 0 ends the chain.
uint32_t hirsel_next_frame;

typedef struct {
    uint32_t resume, parent, pc, pad;
    uint64_t caller_site;
} FrameHeader;
_Static_assert(offsetof(FrameHeader, resume) == HIRSEL_FRAME_RESUME, "frame.resume");
_Static_assert(offsetof(FrameHeader, parent) == HIRSEL_FRAME_PARENT, "frame.parent");
_Static_assert(offsetof(FrameHeader, pc) == HIRSEL_FRAME_PC, "frame.pc");
_Static_assert(offsetof(FrameHeader, caller_site) == HIRSEL_FRAME_CALLER_SITE, "frame.caller_site");
_Static_assert(sizeof(FrameHeader) == HIRSEL_FRAME_HEADER, "frame header");

extern void hirsel_entry_run(uint32_t entry, uint64_t frame);

#include "drop.h"

static FrameHeader *entry_frame(void) {
    return (FrameHeader *)(hirsel_profile.activations + HIRSEL_ROOT_FRAME_BYTES);
}

static word *entry_cells(void) {
    return (word *)((unsigned char *)entry_frame() + HIRSEL_FRAME_HEADER);
}

// The root frame's step ends the chain, so the entry's return reaches it last.
void hirsel_rt_root_step(uint64_t frame) {
    (void)frame;
    hirsel_next_frame = 0;
}

// W4.5: the boundary has written the entry's cells; the closing unit writes the
// entry frame's `resume` and runs the chain to its end or to a stop.
void hirsel_rt_run(uint32_t entry) {
    FrameHeader *root = (FrameHeader *)hirsel_profile.activations;
    *root = (FrameHeader){.resume = (uint32_t)(uintptr_t)&hirsel_rt_root_step};
    FrameHeader *frame = entry_frame();
    frame->parent = (uint32_t)(uintptr_t)root;
    frame->pc = 0;
    frame->caller_site = 0;
    hirsel_entry_run(entry, (uintptr_t)frame);
}

static enum Status run_entry(unsigned entry, addr input, unsigned length) {
    FrameBytes source = {.data = input, .length = length};
    word detail = 0;
    word send = (uintptr_t)&packet_grants[0], receive = (uintptr_t)&packet_grants[1];
    word *cells = entry_cells();
    cells[HIRSEL_ENTRY_SOURCE] = (uintptr_t)&source;
    cells[HIRSEL_ENTRY_INPUT_BYTES] = WIRE_INPUT_BYTES;
    cells[HIRSEL_ENTRY_RESULT] = (uintptr_t)&result_bytes;
    cells[HIRSEL_ENTRY_DETAIL] = (uintptr_t)&detail;
    cells[HIRSEL_ENTRY_STATE] = (uintptr_t)&state_slot;
    if (hirsel_profile.packet_fixture && entry_roles[entry] == OPEN) {
        if (packet_grants[0].live != 1 || packet_grants[1].live != 1) return BAD_ARGUMENT;
        cells[HIRSEL_ENTRY_SEND] = (uintptr_t)&send;
        cells[HIRSEL_ENTRY_RECEIVE] = (uintptr_t)&receive;
    }
    hirsel_rt_run(entry);
    if (stopped() || invocation.failed) return OK;
    unsigned kind = cells[HIRSEL_ENTRY_SOURCE];
    if (kind == WIRE_LIMIT) return WIRE_LIMIT;
    if (kind) {
        boundary.refusal = (DetailRecord){.kind = kind, .a = detail};
        return BAD_FRAME;
    }
    return OK;
}

// W8: the step window found the account short. The account is spent and the
// failure names the site.
void hirsel_rt_steps_out(uint64_t site) {
    hirsel_steps_now = 0;
    record(site, current_steps->budget, 0, CAUSE_KIND_START + 7, current_steps->id);
}

// R5: a run address check failed. Physical memory is the host's to refuse.
void hirsel_rt_stop_address(void) {
    invocation.status = HIRSEL_STATUS_ADDRESS;
}

uint64_t hirsel_rt_mulhi_u64(uint64_t a, uint64_t b) {
    return (uint64_t)(((unsigned __int128)a * b) >> 64);
}

uint64_t hirsel_rt_mulhi_s64(uint64_t a, uint64_t b) {
    return (uint64_t)(((__int128)(int64_t)a * (int64_t)b) >> 64);
}

double hirsel_rt_fma_f64(double a, double b, double c) {
    return fma(a, b, c);
}

float hirsel_rt_fma_f32(float a, float b, float c) {
    return fmaf(a, b, c);
}

// R4: the entries generated code calls, each over the runtime's own function. A
// result past the first goes to `invocation.result`.
_Static_assert(sizeof(FrameCharge) == HIRSEL_FRAME_CHARGE_BYTES, "frame charge");
_Static_assert(offsetof(FrameCharge, active) == HIRSEL_FRAME_CHARGE_ACTIVE, "frame charge.active");
_Static_assert(sizeof(MapHash) == HIRSEL_MAP_STREAM_BYTES, "map stream");

addr hirsel_rt_allocate(word charge, word size, uint32_t align, uint32_t overflow) {
    return allocate(charge, size, align, overflow, &invocation.result[0]);
}

addr hirsel_rt_allocate_resource(word charge, word size, uint32_t align, word grant) {
    return allocate_resource(charge, size, align, grant, &invocation.result[0]);
}

addr hirsel_rt_lend(addr data, word size, word charge, uint32_t overflow) {
    return lend(data, size, charge, overflow, &invocation.result[0]);
}

void hirsel_rt_free_value(addr ptr, word refund) {
    free_value(ptr, refund);
}

void hirsel_rt_promote_frame(addr carrier, word stride) {
    promote_frame(carrier, stride);
}

addr hirsel_rt_grow(addr carrier, word charge, uint32_t overflow, word size, uint32_t align,
                    word capacity, word moved, word refund) {
    return grow(carrier, charge, overflow, size, align, capacity, moved, refund, &invocation.result[0]);
}

addr hirsel_rt_region_open(void) {
    return region_open();
}

addr hirsel_rt_region_alloc(addr region, word charge, word size, uint32_t align, uint32_t overflow) {
    return region_alloc(region, charge, size, align, overflow, &invocation.result[0], &invocation.result[1]);
}

void hirsel_rt_region_trim(addr block, word previous, word charge) {
    region_trim(block, 0, 0, previous, charge);
}

void hirsel_rt_region_close(addr region) {
    region_close(region);
}

uint32_t hirsel_rt_frame_admit(addr slot, word charge, uint32_t overflow, uint32_t replace) {
    return frame_admit((FrameCharge *)(uintptr_t)slot, charge, overflow, replace, &invocation.result[0]);
}

void hirsel_rt_frame_refund(addr slot) {
    frame_refund((FrameCharge *)(uintptr_t)slot);
}

uint32_t hirsel_rt_enter_bytes(word bytes) {
    return enter_bytes(bytes, &invocation.result[0]);
}

void hirsel_rt_leave_bytes(void) {
    leave_bytes();
}

void hirsel_rt_cause(uint32_t kind, word site) {
    cause(kind, site);
}

void hirsel_rt_record(word site, word data, word length, word tag) {
    record(site, data, length, tag, 0);
}

void hirsel_rt_unwrap(word site, addr value, addr program) {
    record_unwrap(site, value, (const unsigned char *)(uintptr_t)program);
}

uint32_t hirsel_rt_isolate_enter(void) {
    return isolate_enter(&invocation.result[0]);
}

void hirsel_rt_isolate_leave(void) {
    close_isolation(0);
}

addr hirsel_rt_isolate_catch(void) {
    return isolate_catch();
}

uint32_t hirsel_rt_step_enter(word budget) {
    return enter_steps(budget);
}

void hirsel_rt_step_leave(void) {
    leave_steps();
}

uint32_t hirsel_rt_step_catch(void) {
    return catch_steps();
}

uint32_t hirsel_rt_work_steps(word units, word shift, word weight, word site) {
    return work_steps(units, shift, weight, site);
}

word hirsel_rt_dest_id(void) {
    return next_dest_id();
}

uint32_t hirsel_rt_compare_bytes(addr left, word left_length, addr right, word right_length) {
    return compare_bytes(left, left_length, right, right_length);
}

word hirsel_rt_glue_mark(void) {
    return glue_mark();
}

void hirsel_rt_glue_push(word a, word b, word c, word d) {
    glue_push(a, b, c, d);
}

addr hirsel_rt_glue_pop(word mark) {
    return glue_pop(mark);
}

void hirsel_rt_glue_cut(word mark) {
    glue_cut(mark);
}

static const uint8_t *guest_bytes(addr at) {
    return (const uint8_t *)(uintptr_t)at;
}

word hirsel_rt_map_hash_word(word value) {
    return map_hash_word(&invocation.map_hash, value);
}

word hirsel_rt_map_strong_word(word value) {
    return map_hash_word(&invocation.map_strong, value);
}

word hirsel_rt_map_hash_bytes(addr bytes, word length) {
    return map_hash_bytes(&invocation.map_hash, guest_bytes(bytes), length);
}

word hirsel_rt_map_strong_bytes(addr bytes, word length) {
    return map_hash_bytes(&invocation.map_strong, guest_bytes(bytes), length);
}

word hirsel_rt_map_place_word(word value) {
    return map_fold(value ^ invocation.map_fast[0], MAP_MIX);
}

word hirsel_rt_map_place_bytes(addr bytes, word length) {
    return map_fast_bytes(guest_bytes(bytes), length);
}

void hirsel_rt_map_hash_start(addr at) {
    map_start_at(at, &invocation.map_hash);
}

void hirsel_rt_map_strong_start(addr at) {
    map_start_at(at, &invocation.map_strong);
}

void hirsel_rt_map_add_word(addr at, word value) {
    map_add_word_at(at, value);
}

void hirsel_rt_map_add_bytes(addr at, addr bytes, word length) {
    map_add_bytes_at(at, guest_bytes(bytes), length);
}

word hirsel_rt_map_finish(addr at) {
    return map_finish_at(at);
}

void hirsel_rt_sha256_blocks(addr state, addr bytes, word length) {
    hirsel_core_sha256_blocks((uint32_t *)(uintptr_t)state, guest_bytes(bytes), length);
}

void hirsel_rt_sha512_blocks(addr state, addr bytes, word length) {
    hirsel_core_sha512_blocks((uint64_t *)(uintptr_t)state, guest_bytes(bytes), length);
}

void hirsel_rt_sha1_blocks(addr state, addr bytes, word length) {
    hirsel_core_sha1_blocks((uint32_t *)(uintptr_t)state, guest_bytes(bytes), length);
}

void hirsel_rt_sha1_compress(addr state, addr bytes, word length) {
    hirsel_core_sha1_compress((uint32_t *)(uintptr_t)state, guest_bytes(bytes), length);
}

uint32_t hirsel_rt_crc32c(uint32_t crc, addr bytes, word length) {
    return hirsel_core_crc32c(crc, guest_bytes(bytes), length);
}

word hirsel_rt_crc64nvme(word crc, addr bytes, word length) {
    return hirsel_core_crc64nvme(crc, guest_bytes(bytes), length);
}

uint32_t hirsel_rt_crc32c_combine(uint32_t a, uint32_t b, word length) {
    return hirsel_core_crc32c_combine(a, b, length);
}

word hirsel_rt_crc64nvme_combine(word a, word b, word length) {
    return hirsel_core_crc64nvme_combine(a, b, length);
}

word hirsel_rt_xxh3_short(addr bytes, word length) {
    return hirsel_core_xxh3_short(guest_bytes(bytes), length);
}

void hirsel_rt_xxh3_stripes(addr state, addr bytes, addr secret, word stripes) {
    hirsel_core_xxh3_stripes((uint64_t *)(uintptr_t)state, guest_bytes(bytes), guest_bytes(secret), stripes);
}

uint32_t hirsel_rt_argon2id(addr password, word password_length, addr salt, word salt_length,
                            addr key, word key_length, addr data, word data_length,
                            word memory_kib, word passes, word lanes, word out_length,
                            addr out_carrier, word site) {
    return compute_argon2id(password, password_length, salt, salt_length, key, key_length, data,
                            data_length, memory_kib, passes, lanes, out_length, out_carrier, site,
                            &invocation.result[0], &invocation.result[1], &invocation.result[2]);
}

static unsigned check_spans(addr a, word an, addr b, word bn, addr c, word cn) {
    return check_span(a, an) && check_span(b, bn) && check_span(c, cn);
}

// Each span is checked before the kernel reads it, in the kernel's order.
#define VERIFY(name)                                                                   \
    word hirsel_rt_##name(addr a, word an, addr b, word bn, addr c, word cn) {         \
        if (!check_spans(a, an, b, bn, c, cn)) return 0;                               \
        return hirsel_core_##name(guest_bytes(a), an, guest_bytes(b), bn, guest_bytes(c), cn); \
    }
VERIFY(ed25519_verify)
VERIFY(p256_verify)
VERIFY(p256_verify_der)
VERIFY(p384_verify)
VERIFY(p384_verify_der)
#undef VERIFY

#define RSA_VERIFY(name)                                                                      \
    word hirsel_rt_##name(addr a, word an, addr b, word bn, addr c, word cn, addr d, word dn) { \
        if (!check_spans(a, an, b, bn, c, cn) || !check_span(d, dn)) return 0;                \
        return hirsel_core_##name(guest_bytes(a), an, guest_bytes(b), bn, guest_bytes(c), cn,  \
                                  guest_bytes(d), dn);                                         \
    }
RSA_VERIFY(rsa_verify_pkcs1_sha256)
RSA_VERIFY(rsa_verify_pss_sha256)
#undef RSA_VERIFY
