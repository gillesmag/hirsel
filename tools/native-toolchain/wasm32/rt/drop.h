// W6, D1, D2: the cleanup worklist. Every kind whose work depends on a type is one `TYPED` item, which
// the closing unit's `hirsel_drop_dispatch` runs by calling the type's drop
// function directly. A drop function reads guest memory, calls
// `hirsel_rt_drop_push` and `hirsel_rt_drop_hook`, and never runs user code, so
// the worklist keeps constant stack. A hook is a step function: the frame path
// transfers to it, and the synchronous path, which a hook can never reach once
// classification is right, stops the instance (W6.3).

typedef struct {
    uint32_t kind, aux, at, pad;
    word index, limit;
} DropItem;
_Static_assert(sizeof(DropItem) == HIRSEL_DROP_ITEM_BYTES, "drop item");

typedef struct {
    FrameHeader header;
    word cells[3];
    uint32_t failed, len, cap, items;
    uint32_t argument, pad;
    DropItem inline_items[HIRSEL_DROP_INLINE_ITEMS];
} DropFrame;
_Static_assert(offsetof(DropFrame, cells) == HIRSEL_FRAME_HEADER, "drop frame cells");
_Static_assert(sizeof(DropFrame) == HIRSEL_DROP_FRAME_BYTES, "drop frame");

extern uint32_t hirsel_drop_dispatch(uint32_t number, uint32_t frame, uint32_t at, uint64_t index, uint64_t limit);

static DropItem *drop_items(DropFrame *d) {
    return d->items ? (DropItem *)(uintptr_t)d->items : d->inline_items;
}

void hirsel_rt_drop_push(uint32_t frame, uint32_t kind, uint32_t aux, uint32_t at, uint64_t index, uint64_t limit) {
    DropFrame *d = (DropFrame *)(uintptr_t)frame;
    if (stopped()) return;
    if (d->len == d->cap) {
        word cap = (word)d->cap * 2;
        DropItem *next = physical_alloc(cap * sizeof(DropItem), _Alignof(DropItem), 0);
        if (!next) return;
        __builtin_memcpy(next, drop_items(d), d->len * sizeof(DropItem));
        if (d->items) physical_free(owner(d->items));
        d->items = (uint32_t)(uintptr_t)next;
        d->cap = (uint32_t)cap;
    }
    drop_items(d)[d->len++] = (DropItem){.kind = kind, .aux = aux, .at = at, .index = index, .limit = limit};
}

// The next transfer runs the hook on `argument`. A resource's hook runs with its
// grant as the payer, and the payer comes back once the hook has returned.
void hirsel_rt_drop_hook(uint32_t frame, uint32_t argument, uint32_t resource) {
    DropFrame *d = (DropFrame *)(uintptr_t)frame;
    d->argument = argument;
    if (!resource) return;
    hirsel_rt_drop_push(frame, HIRSEL_DROP_FINALIZER_END, 0, argument, 0, 0);
    if (stopped()) return;
    finalizer_begin(argument);
}

static void drop_open(DropFrame *d, uint32_t kind, uint32_t aux, uint32_t at) {
    d->failed = 0;
    d->items = 0;
    d->len = 0;
    d->cap = HIRSEL_DROP_INLINE_ITEMS;
    hirsel_rt_drop_push((uint32_t)(uintptr_t)d, kind, aux, at, 0, 0);
}

static void drop_push(DropFrame *d, uint32_t kind, uint32_t aux, addr at, word index, word limit) {
    hirsel_rt_drop_push((uint32_t)(uintptr_t)d, kind, aux, at, index, limit);
}

// Runs items until the list is empty, the instance stops, or a drop function
// names a hook, which it returns.
static uint32_t drop_run(DropFrame *d) {
    while (d->len && !stopped()) {
        DropItem item = drop_items(d)[--d->len];
        switch (item.kind) {
        case HIRSEL_DROP_TYPED: {
            // A range drops element `index` before `index + 1`.
            if (item.limit) {
                if (item.index >= item.limit) break;
                drop_push(d, HIRSEL_DROP_TYPED, item.aux, item.at, item.index + 1, item.limit);
                if (stopped()) return 0;
            }
            uint32_t hook = hirsel_drop_dispatch(item.aux, (uint32_t)(uintptr_t)d, item.at, item.index, item.limit);
            if (hook && !stopped()) return hook;
        } break;
        case HIRSEL_DROP_FREE_RESOURCE: free_value(item.at); break;
        case HIRSEL_DROP_FINALIZER_END: finalizer_end(item.at); break;
        case HIRSEL_DROP_FREE_SEQ: drop_sequence(item.at); break;
        case HIRSEL_DROP_FREE_BOX: free_owned(item.at); break;
        case HIRSEL_DROP_CAUSES: drop_chain((Cell *)(uintptr_t)load(item.at, 4)); break;
        case HIRSEL_DROP_PACKET_OWNER: {
            word key = load(item.at, 8);
            if (!stopped() && key) drop_packet_owner(key);
        } break;
        case HIRSEL_DROP_PACKET_GRANT: {
            word key = load(item.at, 8);
            if (!stopped() && key) drop_packet_grant(key);
        } break;
        case HIRSEL_DROP_FROZEN_BYTES:
            if (load(item.at + 16, 8)) {
                word meta = load(item.at + 8, 8);
                addr block = (meta & 1) ? (addr)(meta & ~1ull) : (addr)load(item.at, 4);
                if (block) free_owned(block);
            }
            break;
        // A box, a counted node and an environment free their block after the
        // value inside it is dropped. When the enclosing box's own FREE_BOX is
        // immediately beneath this tail pointer read, that box has no further
        // fields to visit, so freeing it now keeps deep box/counted chains O(1).
        case HIRSEL_DROP_BOX: {
            addr box = (addr)load(item.at, 4);
            if (stopped() || !box) break;
            if (d->len && drop_items(d)[d->len - 1].kind == HIRSEL_DROP_FREE_BOX) {
                free_owned(drop_items(d)[--d->len].at);
            }
            drop_push(d, HIRSEL_DROP_FREE_BOX, 0, box, 0, 0);
            drop_push(d, HIRSEL_DROP_TYPED, item.aux, box, 0, 0);
        } break;
        case HIRSEL_DROP_COUNTED: {
            addr node = (addr)load(item.at, 4);
            if (stopped() || !node) break;
            if (d->len && drop_items(d)[d->len - 1].kind == HIRSEL_DROP_FREE_BOX) {
                free_owned(drop_items(d)[--d->len].at);
            }
            drop_push(d, HIRSEL_DROP_RELEASE_NODE, item.aux, node, 0, 0);
        } break;
        case HIRSEL_DROP_RELEASE_NODE: {
            if (!item.at) break;
            word count = load(item.at, 8);
            if (stopped()) break;
            store(item.at, count - 1, 8);
            if (count != 1) break;
            drop_push(d, HIRSEL_DROP_FREE_BOX, 0, item.at, 0, 0);
            drop_push(d, HIRSEL_DROP_TYPED, item.aux, item.at + 8, 0, 0);
        } break;
        case HIRSEL_DROP_OWN_FN: {
            addr env = (addr)load(item.at + HIRSEL_OWN_FN_ENV, 4);
            if (stopped() || !env) break;
            word type = load(env, 8);
            if (stopped()) break;
            drop_push(d, HIRSEL_DROP_FREE_BOX, 0, env, 0, 0);
            drop_push(d, HIRSEL_DROP_TYPED, (uint32_t)type, env + 8, 0, 0);
        } break;
        // A sequence or map owns its block exactly while its capacity is positive;
        // its elements drop first. A columns item names its carrier, whose rows the
        // drop function finds from the data address and capacity there.
        case HIRSEL_DROP_SEQ_START:
        case HIRSEL_DROP_MAP_START:
        case HIRSEL_DROP_COLUMNS_START: {
            if (!load(item.at + 16, 8)) break;
            addr data = item.kind == HIRSEL_DROP_COLUMNS_START ? item.at : (addr)load(item.at, 4);
            word length = load(item.at + 8, 8);
            if (stopped()) break;
            drop_push(d, HIRSEL_DROP_FREE_SEQ, 0, item.at, 0, 0);
            if (length) drop_push(d, HIRSEL_DROP_TYPED, item.aux, data, 0, length);
        } break;
        default: __builtin_unreachable();
        }
    }
    return 0;
}

static void drop_close(DropFrame *d) {
    if (d->items) physical_free(owner(d->items));
    if (stopped()) return;
    invocation.failed = d->failed;
}

static void drop_now(uint32_t kind, uint32_t aux, uint32_t at, uint64_t site) {
    DropFrame d;
    d.header = (FrameHeader){.caller_site = site};
    drop_open(&d, kind, aux, at);
    if (drop_run(&d)) invocation.status = HIRSEL_STATUS_ENGINE;
    drop_close(&d);
}

void hirsel_rt_drop(uint32_t at, uint32_t type, uint64_t site) {
    drop_now(HIRSEL_DROP_TYPED, type, at, site);
}

void hirsel_rt_release(uint32_t node, uint32_t type, uint64_t site) {
    drop_now(HIRSEL_DROP_RELEASE_NODE, type, node, site);
}

// The caller wrote the header and the first item's cells. On entry the frame and
// a hook's transfer area must fit in `activations[]` (W7.1); a hook's return
// resumes here with its failure merged.
void hirsel_rt_drop_step(uint64_t frame) {
    DropFrame *d = (DropFrame *)(uintptr_t)frame;
    hirsel_next_frame = 0;
    if (d->header.pc == 0) {
        word end = (uintptr_t)hirsel_profile.activations + hirsel_profile.activations_bytes;
        if (frame + HIRSEL_DROP_FRAME_STRIDE + HIRSEL_FRAME_HEADER + HIRSEL_FRAME_CELL > end) {
            invocation.status = HIRSEL_STATUS_ENGINE;
            return;
        }
        drop_open(d, (uint32_t)d->cells[HIRSEL_DROP_FRAME_KIND], (uint32_t)d->cells[HIRSEL_DROP_FRAME_AUX],
                  (uint32_t)d->cells[HIRSEL_DROP_FRAME_AT]);
    } else {
        d->failed |= invocation.failed;
        invocation.failed = 0;
    }
    uint32_t hook = drop_run(d);
    if (hook) {
        FrameHeader *next = (FrameHeader *)((unsigned char *)d + HIRSEL_DROP_FRAME_STRIDE);
        *next = (FrameHeader){.resume = hook, .parent = (uint32_t)frame};
        ((word *)(next + 1))[0] = d->argument;
        d->header.pc = 1;
        hirsel_next_frame = (uint32_t)(uintptr_t)next;
        return;
    }
    drop_close(d);
    if (!stopped()) hirsel_next_frame = d->header.parent;
}
