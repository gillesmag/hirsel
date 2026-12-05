// Blocks cover [__heap_base, MEMORY_BYTES). A live block carries its original
// payer even while execution is inside another lexical byte bound.
typedef struct Payer Payer;
struct Payer { Payer *parent; word room; };
// FORM frame-list slots reserve an aligned tail for this link. A record can
// cross a nested byte bound while the caller's activation still owns the slot.
typedef struct Lent Lent;
struct Lent { Lent *next; addr data; Payer *payer; word charge; };
_Static_assert(sizeof(Lent) <= FRAME_LIST_LINK_BYTES, "frame list link exceeds its slot");
static Lent *lent;

typedef struct Block Block;
// A free block threads its free list through the fields only a live block uses.
struct Block {
    unsigned extent;
    unsigned previous;
    union { Payer *payer; Block *next_free; };
    unsigned live;
    word charge;
    union { void *resource; Block *prev_free; };
};
extern unsigned char __heap_base[];
static Payer root_bytes, *current_bytes;
static addr heap_start(void) { return (uintptr_t)__heap_base; }
static Block *first_block(void) {
    word base = heap_start();
    if (!base || base > MEMORY_BYTES - sizeof(Block)) return 0;
    return (Block *)(uintptr_t)base;
}

// Free blocks sit in segregated lists keyed by the leading bit of their extent
// and the three bits after it (two-level segregated fit). An allocation reads
// two bitmaps and one list head, so its cost is a constant, never the number
// of blocks. A request is rounded up to the next list so that any block in the
// list found fits; only the head of the request's own list is tried besides.
enum { FREE_SL_LOG = 3, FREE_SL = 1 << FREE_SL_LOG, FREE_FL = 32 };
static Block *free_heads[FREE_FL * FREE_SL];
static uint32_t free_fl;
static uint8_t free_sl[FREE_FL];
// Every block spans at least sizeof(Block) bytes and less than 2^32.
static unsigned free_index(word extent) {
    unsigned fl = 63u - (unsigned)__builtin_clzll(extent);
    return fl * FREE_SL + ((unsigned)(extent >> (fl - FREE_SL_LOG)) & (FREE_SL - 1));
}
static void free_insert(Block *b) {
    unsigned i = free_index(b->extent);
    b->next_free = free_heads[i];
    b->prev_free = 0;
    if (b->next_free) b->next_free->prev_free = b;
    free_heads[i] = b;
    free_fl |= 1u << (i / FREE_SL);
    free_sl[i / FREE_SL] |= (uint8_t)(1u << (i % FREE_SL));
}
static void free_remove(Block *b) {
    unsigned i = free_index(b->extent);
    if (b->prev_free) b->prev_free->next_free = b->next_free;
    else free_heads[i] = b->next_free;
    if (b->next_free) b->next_free->prev_free = b->prev_free;
    if (!free_heads[i] && !(free_sl[i / FREE_SL] &= (uint8_t)~(1u << (i % FREE_SL))))
        free_fl &= ~(1u << (i / FREE_SL));
}
// The first block of a list at or above the one `need` rounds up to; every
// block there is at least `need` long.
static Block *free_find(word need) {
    unsigned fl = 63u - (unsigned)__builtin_clzll(need);
    word rounded = need + ((word)1 << (fl - FREE_SL_LOG)) - 1;
    if (rounded >= MEMORY_BYTES) return 0;
    unsigned i = free_index(rounded), f = i / FREE_SL;
    uint32_t sl = free_sl[f] & (0xffu << (i % FREE_SL));
    if (!sl && f + 1 < FREE_FL) {
        uint32_t above = free_fl & (~0u << (f + 1));
        if (above) sl = free_sl[f = (unsigned)__builtin_ctz(above)];
    }
    return sl ? free_heads[f * FREE_SL + (unsigned)__builtin_ctz(sl)] : 0;
}
static Block *free_head(word extent) {
    return extent < MEMORY_BYTES ? free_heads[free_index(extent)] : 0;
}
// Where the payload of `size` bytes starts in `b`, or 0 when it does not fit.
static word block_fit(Block *b, word size, unsigned alignment) {
    if (!b) return 0;
    word start = (uintptr_t)b, end = start + b->extent;
    word payload = (start + sizeof(Block) + sizeof(addr) + alignment-1) & -(word)alignment;
    return payload < end && size <= end - payload ? payload : 0;
}


static void heap_reset(word bytes) {
    lent = 0;
    root_bytes = (Payer){0, bytes};
    current_bytes = &root_bytes;
    while (free_fl) {
        unsigned f = (unsigned)__builtin_ctz(free_fl);
        for (unsigned s = 0; s < FREE_SL; s++) free_heads[f * FREE_SL + s] = 0;
        free_sl[f] = 0;
        free_fl &= free_fl - 1;
    }
    Block *first = first_block();
    if (!first) return;
    *first = (Block){.extent = (unsigned)(MEMORY_BYTES - heap_start())};
    free_insert(first);
}
static Block *next_block(Block *block) {
    word next = (uintptr_t)block + (word)block->extent;
    return next == MEMORY_BYTES ? 0 : (Block *)(uintptr_t)next;
}
static void *physical_alloc(word size, unsigned alignment, Payer *payer) {
    if (alignment < 4) alignment = 4;
    if (size == 0) size = 1;
    if (size >= MEMORY_BYTES) { invocation.status = 2; return 0; }
    // A block of `need` bytes fits wherever it starts. A shorter block of at
    // least `least` bytes may still fit, so the heads of their lists are tried.
    word least = sizeof(Block) + sizeof(addr) + size, need = least + alignment - 1;
    Block *b = free_find(need);
    word payload = block_fit(b, size, alignment);
    if (!payload) payload = block_fit(b = free_head(need), size, alignment);
    if (!payload) payload = block_fit(b = free_head(least), size, alignment);
    if (!payload) { invocation.status = 2; return 0; }
    word start = (uintptr_t)b, end = start + b->extent;
    free_remove(b);
    word used = (payload + size + 7) & ~7ull;
    if (used <= end && end-used >= sizeof(Block) + 8) {
        unsigned len = (unsigned)(used - start);
        Block *suffix = (Block *)(uintptr_t)used;
        *suffix = (Block){.extent=b->extent-len, .previous=len};
        b->extent = len;
        Block *after = next_block(suffix);
        if (after) after->previous = suffix->extent;
        free_insert(suffix);
    }
    b->live = 1;
    b->payer = payer;
    b->resource = 0;
    ((addr *)(uintptr_t)payload)[-1] = (addr)start;
    return (void *)(uintptr_t)payload;
}
static Block *owner(addr payload) { return (Block *)(uintptr_t)((addr *)(uintptr_t)payload)[-1]; }
static void physical_free(Block *b) {
    b->live = 0;
    Block *next = next_block(b);
    if (next && !next->live) { free_remove(next); b->extent += next->extent; }
    if (b->previous) {
        Block *before = (Block *)((unsigned char *)b - b->previous);
        if (!before->live) { free_remove(before); before->extent += b->extent; b = before; }
    }
    next = next_block(b);
    if (next) next->previous = b->extent;
    free_insert(b);
}
static addr allocate(word charge, word size, unsigned align, word overflow, word *available) {
    if (overflow || charge > current_bytes->room) {
        *available = current_bytes->room;
        return 0;
    }
    *available = 0;
    addr ptr = (uintptr_t)physical_alloc(size, align, current_bytes);
    if (ptr) {
        current_bytes->room -= charge;
        owner(ptr)->charge = charge;
    }
    return ptr;
}
static addr lend(addr data, word size, word charge, unsigned overflow, word *available) {
    if (overflow || charge > current_bytes->room) { *available=current_bytes->room; return 0; }
    Lent *entry = (Lent *)(uintptr_t)(data + ((size + 7) & ~7ull));
    *entry = (Lent){lent, data, current_bytes, charge};
    lent = entry;
    current_bytes->room -= charge;
    *available = 0;
    return data;
}

static Lent **lent_entry(addr data) {
    Lent **p = &lent;
    while (*p && (*p)->data != data) p = &(*p)->next;
    return p;
}

static word owned_charge(addr data) {
    if (data >= heap_start()) return owner(data)->charge;
    return (*lent_entry(data))->charge;
}

static void free_owned(addr ptr, word refund) {
    if (!ptr) return;
    if (ptr < heap_start()) {
        Lent **link = lent_entry(ptr);
        Lent *entry = *link;
        *link = entry->next;
        entry->payer->room += refund;
        return;
    }
    Block *b = owner(ptr);
    b->payer->room += refund;
    physical_free(b);
}
static unsigned enter_bytes(word bytes, word *available) {
    if (bytes > current_bytes->room) { *available = current_bytes->room; return 0; }
    *available = 0;
    Payer *child = physical_alloc(sizeof(Payer), _Alignof(Payer), 0);
    if (!child) return 0;
    *child = (Payer){current_bytes,bytes};
    current_bytes->room -= bytes;
    current_bytes = child;
    return 1;
}
static void settle_payer(Payer *child, Payer *parent) {
    parent->room += child->room;
    child->room = 0;
}
static void retag_payer(Payer *child, Payer *parent) {
    for (Lent *p = lent; p; p=p->next) if (p->payer == child) p->payer = parent;
    for (Block *b = first_block(); b; b = next_block(b))
        if (b->live && b->payer == child) b->payer = parent;
}
static void handover(Payer *child, Payer *parent) {
    settle_payer(child, parent);
    retag_payer(child, parent);
}

static void leave_bytes_settled(unsigned retag) {
    Payer *child = current_bytes;
    current_bytes = child->parent;
    if (retag) handover(child, current_bytes);
    else settle_payer(child, current_bytes);
    physical_free(owner((addr)(uintptr_t)child));
}

static void leave_bytes(void) { leave_bytes_settled(1); }
static void leave_bytes_empty(void) { leave_bytes_settled(0); }

typedef struct {
    word charge;
    unsigned active;
} FrameCharge;

static unsigned frame_admit(FrameCharge *slot, word charge, unsigned overflow,
                            unsigned replace, word *available) {
    if (overflow || charge > current_bytes->room) {
        *available = current_bytes->room;
        return 0;
    }
    *available = 0;
    current_bytes->room -= charge;
    if (replace) current_bytes->room += slot->charge;
    *slot = (FrameCharge){charge, 1};
    return 1;
}

static void frame_refund(FrameCharge *slot) {
    current_bytes->room += slot->charge;
    slot->active = 0;
}

static addr grow(addr carrier, word charge, unsigned overflow, word size,
                 unsigned alignment, word capacity, word moved, word refund,
                 word *available) {
    addr old = load(carrier, sizeof(addr));
    addr ptr = allocate(charge, size, alignment, overflow, available);
    if (!ptr) return 0;
    if (moved > size || !fits(old,moved)) { invocation.status=2; return 0; }
    if (moved) __builtin_memcpy((void *)(uintptr_t)ptr, (void *)(uintptr_t)old, (size_t)moved);
    store(carrier, ptr, sizeof(addr));
    store(carrier + 16, capacity, 8);
    free_owned(old, refund);
    return ptr;
}

// A terminal sequence owns its block exactly while its capacity is positive.
// The allocator remembers its logical debit independently of the element stride.
static void drop_sequence(addr carrier) {
    if (load(carrier + 16, 8)) {
        addr ptr = load(carrier, sizeof(addr));
        if (ptr) free_owned(ptr, owned_charge(ptr));
    }
}

static void promote_frame(addr carrier, word stride) {
    addr data = load(carrier,4);
    if (!data || data >= heap_start()) return;
    Lent **link = lent_entry(data);
    Lent *entry = *link;
    if (!entry) return;
    word size = load(carrier+16,8) * stride;
    word prefix = load(carrier+8,8) * stride;
    addr copy = (uintptr_t)physical_alloc(size,8,entry->payer);
    if (!copy) return;
    owner(copy)->charge = entry->charge;
    if (prefix) __builtin_memcpy((void *)(uintptr_t)copy,(const void *)(uintptr_t)data,prefix);
    store(carrier,copy,4);
    *link = entry->next;
}

typedef struct RegionNode RegionNode;
struct RegionNode {
    RegionNode *next;
    addr block;
};
typedef struct {
    RegionNode *head;
} Region;

static addr region_open(void) {
    Region *r = physical_alloc(sizeof(Region), _Alignof(Region), 0);
    if (!r) return 0;
    r->head = 0;
    return (addr)(uintptr_t)r;
}

static addr region_alloc(addr reg, word charge, word size, unsigned align,
                         word overflow, word *available, word *entry_out) {
    if (entry_out) *entry_out = 0;
    addr ptr = allocate(charge, size, align, overflow, available);
    if (!ptr) return 0;
    RegionNode *node = physical_alloc(sizeof(RegionNode), _Alignof(RegionNode), 0);
    if (!node) {
        free_owned(ptr, charge);
        return 0;
    }
    Region *r = (Region *)(uintptr_t)reg;
    node->block = ptr;
    node->next = r->head;
    r->head = node;
    if (entry_out) *entry_out = (word)(uintptr_t)node;
    return ptr;
}

static void region_trim(addr block, addr reg, word entry, word previous, word charge) {
    (void)reg;
    (void)entry;
    Block *b = owner(block);
    b->payer->room += previous - charge;
    b->charge = charge;
}

static void region_close(addr reg) {
    if (!reg) return;
    Region *r = (Region *)(uintptr_t)reg;
    RegionNode *n = r->head;
    while (n) {
        RegionNode *next = n->next;
        free_owned(n->block, owned_charge(n->block));
        physical_free(owner((addr)(uintptr_t)n));
        n = next;
    }
    physical_free(owner(reg));
}

static word glue_mark(void) {
    return (word)invocation.glue_len;
}

static void glue_push(word a, word b, word c, word d) {
    if (stopped()) return;
    if (invocation.glue_len == invocation.glue_cap) {
        size_t next_cap = invocation.glue_cap ? invocation.glue_cap * 2 : 32;
        GlueEntry *next = physical_alloc((word)next_cap * sizeof(GlueEntry), _Alignof(GlueEntry), 0);
        if (!next) return;
        if (invocation.glue_items) {
            __builtin_memcpy(next, invocation.glue_items, invocation.glue_len * sizeof(GlueEntry));
            physical_free(owner((addr)(uintptr_t)invocation.glue_items));
        }
        invocation.glue_items = next;
        invocation.glue_cap = next_cap;
    }
    invocation.glue_items[invocation.glue_len++] = (GlueEntry){{a, b, c, d}};
}

static addr glue_pop(word mark) {
    if ((word)invocation.glue_len <= mark) return 0;
    invocation.glue_pop_buf = invocation.glue_items[--invocation.glue_len];
    return (addr)(uintptr_t)&invocation.glue_pop_buf;
}

static void glue_cut(word mark) {
    if (mark < (word)invocation.glue_len) invocation.glue_len = (size_t)mark;
}
