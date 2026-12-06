// The Wasm32 compute runtime (V2 R1-R6): one translation unit whose non-static
// symbols are exactly the surface of `compute-rt.json`, which `layout.h` is
// generated from. Generated code names the fixed words and the `hirsel_rt_*`
// entries; the host names the `hc_*` exports; the closing unit of each module
// defines `hirsel_profile` and `hirsel_entry_run`. The runtime makes no
// indirect call: frames run in the closing unit's loop.
#include "layout.h"

#define CAUSE_KIND_START ((word)HIRSEL_CAUSE_KIND_START)
#define CAUSE_CHARGE HIRSEL_CAUSE_CHARGE
#define FRAME_LIST_LINK_BYTES HIRSEL_FRAME_LIST_LINK_BYTES
#define MAP_MIX HIRSEL_MAP_MIX

#include "runtime.h"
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
