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
    if (entry_roles[entry] == PACKET_OPEN) {
        if (packet_grants[0].state != GRANT_STAGED || packet_grants[1].state != GRANT_STAGED) return BAD_ARGUMENT;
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

// FAIL-15: an address would leave a null pointer.
void hirsel_rt_stop_null(void) {
    invocation.status = HIRSEL_STATUS_NULL;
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

addr hirsel_rt_allocate_private(word charge, word size, uint32_t align, uint32_t overflow) {
    return allocate_private(charge, size, align, overflow, &invocation.result[0]);
}

// Linear memory is visible to the embedder. The zero lane has a fixed
// address and no guest writer; its load stays opaque across Wasm JIT inlining.
word hirsel_rt_ct_barrier(word value) {
    static const volatile word zero;
    return value ^ zero;
}

addr hirsel_rt_allocate_resource(word charge, word size, uint32_t align, word grant, uint32_t private_slot) {
    return allocate_resource(charge, size, align, grant, private_slot, &invocation.result[0]);
}

addr hirsel_rt_lend(addr data, word size, word charge, uint32_t overflow) {
    return lend(data, size, charge, overflow, &invocation.result[0]);
}

void hirsel_rt_free_value(addr ptr) {
    free_value(ptr);
}

void hirsel_rt_promote_frame(addr carrier, word stride) {
    promote_frame(carrier, stride);
}

addr hirsel_rt_grow(addr carrier, word charge, uint32_t overflow, word size, uint32_t align,
                    word capacity, word moved) {
    return grow(carrier, charge, overflow, size, align, capacity, moved, &invocation.result[0]);
}

addr hirsel_rt_region_open(void) {
    return region_open();
}

addr hirsel_rt_region_alloc(addr region, word charge, word size, uint32_t align, uint32_t overflow) {
    return region_alloc(region, charge, size, align, overflow, &invocation.result[0], &invocation.result[1]);
}

static unsigned valid_utf8(const uint8_t *p, word len) {
    for (word i = 0; i < len;) {
        unsigned head = p[i++];
        if (head < 0x80) continue;
        if (head < 0xc2 || head > 0xf4) return 0;
        unsigned tail = head < 0xe0 ? 1 : head < 0xf0 ? 2 : 3;
        if (len - i < tail) return 0;
        unsigned second = p[i];
        if ((head == 0xe0 && second < 0xa0) || (head == 0xed && second >= 0xa0) ||
            (head == 0xf0 && second < 0x90) || (head == 0xf4 && second >= 0x90)) return 0;
        while (tail--) if ((p[i++] & 0xc0) != 0x80) return 0;
    }
    return 1;
}

// A child invocation lives in its caller's activation. The closure sees only
// the child handle and the normal result place. Parent and fit stay private.
typedef struct {
    word root, start, first, count, end, last, finished;
    uint8_t result[32];
    addr parent, fit;
} AppendFrame;
_Static_assert(sizeof(AppendFrame) == 96 && offsetof(AppendFrame, result) == 56,
               "writer callback activation layout");

// The root and callback frame share the caller's activation across suspension.
typedef struct {
    AppendFrame child;
    word data, width, capacity, used, active, failure, id;
    addr block, dest;
    word previous;
} BuildFrame;
_Static_assert(sizeof(BuildFrame) == 168, "root writer activation layout");

uint32_t hirsel_rt_begin_build(addr scratch, addr dest, addr region, word capacity, word callback, word result, word site) {
    BuildFrame *b = (BuildFrame *)(uintptr_t)scratch;
    word width = result & 255, header = width * (callback & 255);
    addr tag = dest + (addr)((result >> 8) & 255);
    if (capacity > (UINT64_MAX >> (64 - 8 * width))) { store(tag, 1, 1); return 0; }
    unsigned overflow = capacity > UINT64_MAX - 23;
    word charge = overflow ? UINT64_MAX : (capacity + 7) & ~(word)7;
    word available = 0;
    addr block = region_alloc(region, charge, overflow ? UINT64_MAX : capacity + 16, 8, overflow, &available, 0);
    if (!block) {
        if (!invocation.status) record(site, charge, available, CAUSE_KIND_START + 6, 0);
        return 2;
    }
    if (header > capacity) { store(tag, 1, 1); return 0; }
    *b = (BuildFrame){.child={.root=(addr)(uintptr_t)&b->data, .first=header,.end=header},
        .data=block+16,.width=width,.capacity=capacity,.used=header,.active=scratch,
        .id=next_dest_id(),.block=block,.dest=dest,.previous=charge};
    return take_steps(1,site) ? 1 : 2;
}

uint32_t hirsel_rt_receive_build(addr scratch, word callback, word result, word site) {
    const BuildFrame *b = (const BuildFrame *)(uintptr_t)scratch;
    if (invocation.failed) return 1;
    addr tag = b->dest + (addr)((result >> 8) & 255);
    unsigned returned = b->child.result[(callback >> 8) & 255];
    if (b->failure == 2) {cause(1,site);return 1;}
    if (b->failure == 1 || returned == 1) {store(tag,1,1);return 0;}
    addr receipt = (addr)(uintptr_t)b->child.result + (addr)(callback >> 16);
    if (returned || b->child.finished != 1 || b->active || load(receipt,8)!=b->id || load(receipt+8,8)) {
        cause(1,site);return 1;
    }
    addr sealed = b->dest + (addr)(result >> 16);
    store(b->block,b->used,8);
    store(b->block+8,b->width,8);
    word words[8] = {b->data,b->used,0,b->width,b->block,0,b->previous,(b->used+7) & ~(word)7};
    __builtin_memcpy((void *)(uintptr_t)sealed,words,sizeof(words));
    store(tag,0,1);
    return 0;
}

// 0 returns Overflow, 1 invokes the closure, 2 takes the ordinary failure edge.
uint32_t hirsel_rt_writer_begin_append(addr parent, addr scratch, addr fit, word plan, word site) {
    AppendFrame *child = (AppendFrame *)(uintptr_t)scratch;
    addr root = (addr)load(parent, 8);
    word failure = load(root + 40, 8);
    word start = load(root + 24, 8), capacity = load(root + 16, 8);
    word width = load(root + 8, 8), header = (plan & 255) * width;
    if (failure == 1) goto overflow;
    if (failure || load(root + 32, 8) != parent || load(parent + 48, 8) ||
        start != load(parent + 32, 8) || (width != 2 && width != 4 && width != 8)) {
        store(root + 40, 2, 8);
        cause(1, site);
        return 2;
    }
    if (start > capacity || header > capacity - start) goto overflow;
    *child = (AppendFrame){.root=root, .start=start, .first=start+header, .end=start+header,
                           .parent=parent, .fit=fit};
    store(root + 24, start + header, 8);
    store(root + 32, scratch, 8);
    if (!take_steps(1, site)) {
        store(root + 32, 0, 8);
        store(root + 40, 2, 8);
        return 2;
    }
    return 1;
overflow:
    store(root + 40, 1, 8);
    store(fit, 0, 1);
    return 0;
}

uint32_t hirsel_rt_writer_receive_append(addr scratch, word plan, word site) {
    const AppendFrame *child = (const AppendFrame *)(uintptr_t)scratch;
    addr root = (addr)child->root, parent = child->parent;
    word failure = load(root + 40, 8);
    if (invocation.failed) {
        if (!failure) store(root + 40, 2, 8);
        store(root + 32, 0, 8);
        return 1;
    }
    unsigned tag = child->result[(plan >> 8) & 255];
    if (failure == 1 || (tag == 1 && !failure)) goto overflow;
    addr receipt = (addr)(uintptr_t)child->result + (addr)(plan >> 16);
    word used = load(root + 24, 8), count = load(parent + 24, 8);
    word width = load(root + 8, 8), max = UINT64_MAX >> (64 - 8 * width);
    if (failure || tag || child->finished != 1 || load(root + 32, 8) ||
        load(parent + 48, 8) || child->start != load(parent + 32, 8) || used <= child->start ||
        load(receipt, 8) != load(root + 48, 8) || load(receipt + 8, 8) != child->start) {
        store(root + 32, 0, 8);
        store(root + 40, 2, 8);
        cause(1, site);
        return 1;
    }
    if (count >= max || used > max) goto overflow;
    store(parent + 24, count + 1, 8);
    store(parent + 32, used, 8);
    store(parent + 40, child->start, 8);
    store(root + 32, parent, 8);
    store(child->fit, 1, 1);
    return 0;
overflow:
    store(root + 32, 0, 8);
    store(root + 40, 1, 8);
    store(child->fit, 0, 1);
    return 0;
}

// The private root is {data, width, capacity, used, active frame, failure}.
// Frames start with {root, start}. Only a sequence has a completed frontier.
static uint32_t writer_append_text(addr frame, const uint8_t *input, word len,
                                   unsigned valid, addr fit, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    if (failure == 1) {
        store(fit, 0, 1);
        return 0;
    }
    if (failure || load(root + 32, 8) != frame) goto bounds;
    word used = load(root + 24, 8), capacity = load(root + 16, 8);
    if (used > capacity || len > capacity - used) {
        store(root + 40, 1, 8);
        store(fit, 0, 1);
        return 0;
    }
    addr data = (addr)load(root, 8);
    store(root + 24, used + len, 8);
    if (!valid || (len && !valid_utf8(input, len))) goto bounds;
    if (len) __builtin_memcpy((void *)(uintptr_t)(data + used), input, len);
    store(fit, 1, 1);
    return 0;
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_push(addr frame, addr source, addr fit, word site) {
    addr data = (addr)load(source, 4);
    word len = load(source + 8, 8);
    return writer_append_text(frame, (const uint8_t *)(uintptr_t)data, len,
                              !len || fits(data, len), fit, site);
}

uint32_t hirsel_rt_writer_scalar(addr frame, uint32_t c, addr fit, word site) {
    uint8_t bytes[4];
    unsigned valid = c <= 0x10ffff && !(c >= 0xd800 && c <= 0xdfff);
    unsigned len = c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
    for (unsigned i = len; i > 1; --i) {
        bytes[i - 1] = 0x80 | (c & 63);
        c >>= 6;
    }
    static const uint8_t lead[4] = {0, 0xc0, 0xe0, 0xf0};
    bytes[0] = lead[len - 1] | c;
    return writer_append_text(frame, bytes, valid ? len : 0, valid, fit, site);
}

uint32_t hirsel_rt_writer_emit_leaf(addr frame, addr source, addr fit, addr id, addr offset,
                                    word code, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    if (failure == 1) goto overflow;
    word used = load(root + 24, 8), capacity = load(root + 16, 8);
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        load(frame + 8, 8) != used) goto bounds;
    unsigned size = code == 0 ? 1 : code == 3 ? 4 : code;
    if (code > 8 || (size != 1 && size != 2 && size != 4 && size != 8)) goto bounds;
    if (used > capacity || size > capacity - used) goto overflow;
    word bits = load(source, size);
    store(root + 24, used + size, 8);
    if ((code == 0 && bits > 1) ||
        (code == 3 && (bits > 0x10ffff || (bits >= 0xd800 && bits <= 0xdfff)))) goto bounds;
    store((addr)load(root, 8) + used, bits, size);
    store(frame + 48, 1, 8);
    store(root + 32, 0, 8);
    store(fit, 1, 1);
    store(id, load(root + 48, 8), 8);
    store(offset, used, 8);
    return 0;
overflow:
    store(root + 40, 1, 8);
    store(fit, 0, 1);
    store(id, 0, 8);
    store(offset, 0, 8);
    return 0;
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_close_text(addr frame, addr fit, addr id, addr offset, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    if (failure == 1) {
        store(fit, 0, 1);
        store(id, 0, 8);
        store(offset, 0, 8);
        return 0;
    }
    word width = load(root + 8, 8), start = load(frame + 8, 8);
    word used = load(root + 24, 8);
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        (width != 2 && width != 4 && width != 8) || used > load(root + 16, 8) ||
        start > used || width > used - start) goto bounds;
    word count = used - start - width;
    if (width < 8 && count >= (1ull << (8 * width))) goto bounds;
    store((addr)load(root, 8) + start, count, width);
    store(frame + 48, 1, 8);
    store(root + 32, 0, 8);
    store(fit, 1, 1);
    store(id, load(root + 48, 8), 8);
    store(offset, start, 8);
    return 0;
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

// The extent table is private constant data emitted from the element's checked
// layout. Reads from the sequence itself must fit below its committed frontier.
static int writer_advance(word *at, word end, word bytes) {
    if (*at > end || bytes > end - *at) return 0;
    *at += bytes;
    return 1;
}

// Levels of the explicit stacks that walk a writer table without recursing: a
// table nests one level per by-value type level, and the checker refuses a
// declaration whose types nest past hirsel_core_front::TYPE_DEPTH.
#define WRITER_TABLE_DEPTH 256

// One extent entry with no inline cases: fixed, counted, sequence or indexed.
static int writer_skip_leaf(addr p, word kind, word width, addr data, word *at, word end) {
    word start = *at;
    if (kind == 0) return writer_advance(at, end, load(p + 8, 8));
    if (!writer_advance(at, end, width)) return 0;
    word count = load(data + start, width);
    if (kind == 1) {
        word stride = load(p + 8, 8);
        if (stride && count > UINT64_MAX / stride) return 0;
        return writer_advance(at, end, count * stride);
    }
    if (kind != 2 && kind != 3) return 0;
    word second = *at;
    if (!writer_advance(at, end, width) || !writer_advance(at, end, load(data + second, width))) return 0;
    return kind == 2 || (count <= UINT64_MAX / width && writer_advance(at, end, count * width));
}

// The inline cases being walked and the next field of each. No skip calls out,
// so one stack serves every skip.
static struct {
    addr fields;
    word next;
} writer_skip_stack[WRITER_TABLE_DEPTH];

static int writer_skip(addr table, word node, word width, addr data, word *at, word end) {
    unsigned depth = 0;
    for (;;) {
        addr p = table + 8 * node;
        word kind = load(p, 8);
        if (kind == 4) {
            word tag = load(p + 8, 8), start = *at;
            if (!writer_advance(at, end, tag)) return 0;
            word which = tag ? load(data + start, tag) : 0;
            if (which >= load(p + 16, 8) || depth == WRITER_TABLE_DEPTH) return 0;
            writer_skip_stack[depth].fields = table + 8 * load(p + 24 + which * 8, 8);
            writer_skip_stack[depth].next = 0;
            ++depth;
        } else if (!writer_skip_leaf(p, kind, width, data, at, end)) {
            return 0;
        }
        for (;;) {
            if (!depth) return 1;
            addr fields = writer_skip_stack[depth - 1].fields;
            word next = writer_skip_stack[depth - 1].next;
            if (next < load(fields, 8)) {
                writer_skip_stack[depth - 1].next = next + 1;
                node = load(fields + 8 + next * 8, 8);
                break;
            }
            --depth;
        }
    }
}

uint32_t hirsel_rt_writer_close_sequence(addr frame, addr fit, addr id, addr offset, addr table, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    if (failure == 1) goto overflow;
    word width = load(root + 8, 8), start = load(frame + 8, 8);
    word first = load(frame + 16, 8), count = load(frame + 24, 8), end = load(frame + 32, 8);
    word capacity = load(root + 16, 8);
    addr data = (addr)load(root, 8);
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        (width != 2 && width != 4 && width != 8) || end != load(root + 24, 8) ||
        end > capacity || !fits(data, capacity) || first > end || start > first ||
        first - start != 2 * width) goto bounds;
    word max = UINT64_MAX >> (64 - 8 * width);
    if (count > max || end > max) goto overflow;
    if (load(table, 8) != UINT64_MAX) {
        if (count > (capacity - end) / width || count > (max - end) / width) goto overflow;
        store(root + 24, end + count * width, 8);
        store(root + 40, 2, 8);
        word node = load(table + (width == 2 ? 0 : width == 4 ? 8 : 16), 8);
        word at = first;
        for (word i = 0; i < count; ++i) {
            if (!take_steps(1, site)) return 1;
            word before = at;
            if (!writer_skip(table, node, width, data, &at, end) || at <= before) goto bounds;
            store(data + end + i * width, before - first, width);
        }
        if (at != end) goto bounds;
        store(root + 40, 0, 8);
    }
    store(data + start, count, width);
    store(data + start + width, end - first, width);
    store(frame + 48, 1, 8);
    store(root + 32, 0, 8);
    store(fit, 1, 1);
    store(id, load(root + 48, 8), 8);
    store(offset, start, 8);
    return 0;
overflow:
    store(root + 40, 1, 8);
    store(fit, 0, 1);
    store(id, 0, 8);
    store(offset, 0, 8);
    return 0;
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_completed(addr dest, addr frame, word index, addr table, word site) {
    addr root = (addr)load(frame, 8);
    if (load(root + 32, 8) != frame || load(root + 40, 8) != 0 || load(frame + 48, 8)) goto bounds;
    word count = load(frame + 24, 8);
    if (index >= count) {
        for (addr i = 0; i < 40; i += 8) store(dest + i, 0, 8);
        return 0;
    }
    word at = load(frame + 16, 8), end = load(frame + 32, 8);
    word width = load(root + 8, 8), used = load(root + 24, 8);
    addr data = (addr)load(root, 8);
    if ((width != 2 && width != 4 && width != 8) || at > end || end > used ||
        used > load(root + 16, 8) || !fits(data, end)) goto bounds;
    word node = load(table + (width == 2 ? 0 : width == 4 ? 8 : 16), 8);
    for (word i = 0; i < index; ++i) {
        if (!take_steps(1, site)) return 1;
        if (!writer_skip(table, node, width, data, &at, end)) goto bounds;
    }
    word start = at;
    if (index == count - 1) at = end;
    else if (!writer_skip(table, node, width, data, &at, end)) goto bounds;
    store(dest, 1, 8);
    store(dest + 8, data + start, 8);
    store(dest + 16, at - start, 8);
    store(dest + 24, 0, 8);
    store(dest + 32, width, 8);
    return 0;
bounds:
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_plain(addr dest, addr frame, word index, word last, word stride, word site) {
    addr root = (addr)load(frame, 8), data = (addr)load(root, 8);
    word first = load(frame + 16, 8), count = load(frame + 24, 8), end = load(frame + 32, 8);
    word width = load(root + 8, 8), used = load(root + 24, 8), previous = load(frame + 40, 8);
    if (!frame || load(root + 32, 8) != frame || load(root + 40, 8) || load(frame + 48, 8) ||
        (width != 2 && width != 4 && width != 8) || !stride || first > end || end > used ||
        used > load(root + 16, 8) || !fits(data, end) || count > UINT64_MAX / stride ||
        count * stride != end - first || (count && previous != end - stride)) {
        cause(1, site);
        return 1;
    }
    word at = first;
    if (last && count) at = previous;
    else if (!last && index < count) {
        for (word i = 0; i < index; ++i) {
            if (!take_steps(1, site)) return 1;
            at += stride;
        }
    } else {
        for (addr i = 0; i < 24; i += 8) store(dest + i, 0, 8);
        return 0;
    }
    store(dest, data + at, 8);
    store(dest + 8, stride, 8);
    store(dest + 16, stride, 8);
    return 0;
}

uint32_t hirsel_rt_writer_last(addr dest, addr frame, word site) {
    addr root = (addr)load(frame, 8);
    if (load(root + 32, 8) != frame || load(root + 40, 8) != 0) {
        cause(1, site);
        return 1;
    }
    word some = load(frame + 24, 8) != 0;
    word last = load(frame + 40, 8);
    store(dest, some, 8);
    store(dest + 8, some ? load(root, 8) + last : 0, 8);
    store(dest + 16, some ? load(frame + 32, 8) - last : 0, 8);
    store(dest + 24, 0, 8);
    store(dest + 32, some ? load(root + 8, 8) : 0, 8);
    return 0;
}

uint32_t hirsel_rt_sequence_offsets(addr dest, addr region, addr source, addr table, word site) {
    addr data = (addr)load(source, 4);
    word len = load(source + 8, 8), at = load(source + 16, 8), width = load(source + 24, 8);
    if (invocation.status) return 1;
    if ((width != 2 && width != 4 && width != 8) || at > len ||
        !fits(data, len) || width > len - at) goto bounds;
    word count = load(data + at, width);
    word first = at + width, payload;
    unsigned copy = load(table, 8) == UINT64_MAX;
    if (copy) {
        if (count > (len - first) / 8) goto bounds;
        payload = count * 8;
    } else {
        if (width > len - first) goto bounds;
        payload = load(data + first, width);
        first += width;
        if (payload > len - first) goto bounds;
    }
    unsigned overflow = count > (UINT64_MAX - 24) / 8;
    word size = overflow ? UINT64_MAX : 24 + count * 8, available = 0;
    addr block = region_alloc(region, size, size, 8, overflow, &available, 0);
    if (!block) {
        if (!invocation.status) record(site, size, available, CAUSE_KIND_START + 6, 0);
        return 1;
    }
    if (copy) {
        if (payload) __builtin_memcpy((void *)(uintptr_t)(block + 24), (const void *)(uintptr_t)(data + first), payload);
    } else {
        word node = load(table + (width == 2 ? 0 : width == 4 ? 8 : 16), 8);
        word cursor = first, end = first + payload;
        for (word i = 0; i < count; ++i) {
            if (!take_steps(1, site)) return 1;
            word offset = cursor - first;
            if (!writer_skip(table, node, width, data, &cursor, end)) goto bounds;
            store(block + 24 + 8*i, offset, 8);
        }
        if (cursor != end) goto bounds;
    }
    store(block, size - 16, 8);
    store(block + 8, 8, 8);
    store(block + 16, count, 8);
    store(dest, block + 16, 8);
    store(dest + 8, size - 16, 8);
    store(dest + 16, 0, 8);
    store(dest + 24, 8, 8);
    return 0;
bounds:
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_clone_locator(addr dest, addr region, addr source, addr table, word site) {
    addr data = (addr)load(source, 4);
    word len = load(source + 8, 8), at = load(source + 16, 8), width = load(source + 24, 8);
    if (invocation.status) return 1;
    if ((width != 2 && width != 4 && width != 8) || at > len || !fits(data, len)) goto bounds;
    word start = 0, bytes = len, offset = at;
    if (load(table, 8) != UINT64_MAX) {
        word node = load(table + (width == 2 ? 0 : width == 4 ? 8 : 16), 8);
        word end = at;
        if (!writer_skip(table, node, width, data, &end, len)) goto bounds;
        start = at;
        bytes = end - at;
        offset = 0;
    }
    unsigned overflow = bytes > UINT64_MAX - 16;
    word charge = overflow ? UINT64_MAX : (bytes + 7) & ~(word)7;
    word available = 0;
    addr block = region_alloc(region, charge, overflow ? UINT64_MAX : bytes + 16, 8, overflow, &available, 0);
    if (!block) {
        if (!invocation.status) record(site, charge, available, CAUSE_KIND_START + 6, 0);
        return 1;
    }
    store(block, bytes, 8);
    store(block + 8, width, 8);
    if (bytes) __builtin_memcpy((void *)(uintptr_t)(block + 16), (const void *)(uintptr_t)(data + start), bytes);
    store(dest, block + 16, 8);
    store(dest + 8, bytes, 8);
    store(dest + 16, offset, 8);
    store(dest + 24, width, 8);
    return 0;
bounds:
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_text_copy_in(addr dest, addr region, addr source, word site) {
    addr data = (addr)load(source, 4);
    word len = load(source + 8, 8);
    if (invocation.status) return 1;
    unsigned overflow = len > UINT64_MAX - 31;
    word charge = overflow ? UINT64_MAX : (len + 15) & ~(word)7;
    word available = 0;
    addr blob = region_alloc(region, charge, overflow ? UINT64_MAX : len + 24, 8, overflow, &available, 0);
    if (!blob) {
        if (!invocation.status) record(site, charge, available, CAUSE_KIND_START + 6, 0);
        return 1;
    }
    if (len && (!fits(data, len) || !valid_utf8((const uint8_t *)(uintptr_t)data, len))) {
        cause(1, site);
        return 1;
    }
    if (len) __builtin_memcpy((void *)(uintptr_t)(blob + 24), (const void *)(uintptr_t)data, len);
    store(blob, len + 8, 8);
    store(blob + 8, 8, 8);
    store(blob + 16, len, 8);
    store(dest, blob + 16, 8);
    store(dest + 8, len + 8, 8);
    store(dest + 16, 0, 8);
    store(dest + 24, 8, 8);
    return 0;
}

void hirsel_rt_finish_builder(addr dest, addr builder, word trim) {
    if (trim) region_trim((addr)load(builder + 32, 8), 0, 0,
                          load(builder + 48, 8), load(builder + 56, 8));
    __builtin_memcpy((void *)(uintptr_t)dest, (const void *)(uintptr_t)builder, 32);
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

unsigned hirsel_rt_fail_causes(addr head) {
    Cell *first = (Cell *)(uintptr_t)head;
    Cell *last = first;
    while (last->next) last = last->next;
    append_chain(&causes, (Chain){first, last});
    invocation.status = 1;
    return 1;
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

void hirsel_rt_glue_push(addr src, uint32_t size, word h0, word h1, word h2, word h3) {
    glue_push(src, size, h0, h1, h2, h3);
}

uint32_t hirsel_rt_glue_pop(word mark, addr dst, uint32_t size, word h0, word h1, word h2, word h3) {
    return glue_pop(mark, dst, size, h0, h1, h2, h3);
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

word hirsel_rt_xxh3_short(addr bytes, word length) {
    return hirsel_core_xxh3_short(guest_bytes(bytes), length);
}

void hirsel_rt_xxh3_stripes(addr state, addr bytes, addr secret, word stripes) {
    hirsel_core_xxh3_stripes((uint64_t *)(uintptr_t)state, guest_bytes(bytes), guest_bytes(secret), stripes);
}

void hirsel_rt_xxh3_blocks(addr state, addr bytes, addr secret, word blocks) {
    hirsel_core_xxh3_blocks((uint64_t *)(uintptr_t)state, guest_bytes(bytes), guest_bytes(secret), blocks);
}

uint32_t hirsel_rt_locator_element(addr dest, addr source, word index, addr plan, word site) {
    if (invocation.status) return 1;
    addr data = (addr)load(source, 4);
    word len = load(source + 8, 8), at = load(source + 16, 8), w = load(source + 24, 8);
    if (!fits(data, len) || at > len || (w != 2 && w != 4 && w != 8) || 2*w > len-at)
        goto bounds;
    word count = load(data + at, w), bytes = load(data + at + w, w);
    at += 2*w;
    if (index >= count || bytes > len-at) goto bounds;
    word end = at + bytes;
    addr table = plan + 8;
    word node = load(table + (w == 2 ? 0 : w == 4 ? 8 : 16), 8);
    if (load(plan, 1)) {
        if (count > (len-end)/w) goto bounds;
        word offset = load(data + end + index*w, w);
        if (!writer_advance(&at, end, offset)) goto bounds;
    } else {
        for (word i = 0; i < index; ++i) {
            if (!take_steps(1, site)) return 1;
            if (!writer_skip(table, node, w, data, &at, end)) goto bounds;
        }
    }
    word next = at;
    if (!writer_skip(table, node, w, data, &next, end)) goto bounds;
    if (!load(plan + 1, 1)) {
        data += at;
        len = next - at;
        at = 0;
    }
    store(dest, data, 8);
    store(dest + 8, len, 8);
    store(dest + 16, at, 8);
    store(dest + 24, w, 8);
    return 0;
bounds:
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_locator_field(addr dest, addr source, addr table, word site) {
    if (invocation.status) return 1;
    addr data = (addr)load(source, 4);
    word len = load(source + 8, 8), at = load(source + 16, 8), width = load(source + 24, 8);
    if (!fits(data, len) || at > len || (width != 2 && width != 4 && width != 8)) goto bounds;
    unsigned slot = width == 2 ? 0 : width == 4 ? 8 : 16;
    addr p = table + load(table + slot, 8);
    word tag = load(p, 8), selected = load(p + 8, 8), link = load(p + 16, 8);
    if (tag > len - at) goto bounds;
    if (tag) {
        word value = load(data + at, tag);
        if (selected == UINT64_MAX ? value == 0 : value != selected) goto bounds;
    }
    if (!writer_advance(&at, len, load(p + 24, 8))) goto bounds;
    word predecessors = load(p + 32, 8);
    p += 40;
    for (word i = 0; i < predecessors; ++i) {
        word plus = load(p, 8), size = load(p + 8, 8);
        p += 16;
        if (!writer_skip(p, load(p + slot, 8), width, data, &at, len) ||
            !writer_advance(&at, len, plus)) goto bounds;
        p += size;
    }
    if (link) {
        if (width > len - at) goto bounds;
        word distance = load(data + at, width);
        if (!distance || distance > at) goto bounds;
        at -= distance;
    }
    addr output = table + load(table + 24, 8);
    if (load(output, 8) != UINT64_MAX) {
        word end = at;
        if (!writer_skip(output, load(output + slot, 8), width, data, &end, len)) goto bounds;
        data += at;
        len = end - at;
        at = 0;
    }
    store(dest, data, 8);
    store(dest + 8, len, 8);
    store(dest + 16, at, 8);
    store(dest + 24, width, 8);
    return 0;
bounds:
    cause(1, site);
    return 1;
}

#include "writers.h"
