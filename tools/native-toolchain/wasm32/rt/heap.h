// Blocks cover [__heap_base, MEMORY_BYTES). A live block carries its original
// payer even while execution is inside another lexical byte bound.
//
// An open payer's `parent` is the bound it was entered from. Closing a payer
// gives its room to a parent, and from then on `parent` names the payer that
// pays in its place: blocks and lent records keep naming the closed payer and
// reach the open one through `parent`, so closing costs the same however many
// blocks the payer has. `holds` counts the blocks, lent records and closed
// payers that name a payer, and a closed payer is freed with its last hold:
// a bound whose blocks outlive it keeps its 16-byte record until they go.
typedef struct Payer Payer;
struct Payer { Payer *parent; unsigned holds; word room; };
enum { PAYER_CLOSED = 1u << 31 };
// FORM frame-list slots reserve an aligned tail for this link. A record can
// cross a nested byte bound while the caller's activation still owns the slot.
typedef struct Lent Lent;
struct Lent { Lent *next; addr data; Payer *payer; word charge; };
_Static_assert(sizeof(Lent) <= FRAME_LIST_LINK_BYTES, "frame list link exceeds its slot");
static Lent *lent;

typedef struct Block Block;
// A block starts on an 8-byte boundary with an 8-byte-aligned extent, so the
// low three bits of `tag` carry its flags. Common live blocks (alignment <= 8,
// charge <= UINT32_MAX, no resource) place their payload at `block + 16` with
// no extra back-pointer; `owner(payload)` sees bit 1 clear in `tag`. Blocks
// that need a wider alignment, a 64-bit charge or a resource set `BLOCK_EXTRA`,
// store `BlockExtra` at `block + 16`, and write `block | BLOCK_BACKPTR` right
// before their payload.
enum {
    BLOCK_LIVE = 1u,
    BLOCK_BACKPTR = 2u,
    BLOCK_EXTRA = 4u,
    BLOCK_FLAGS = 7u
};
struct Block {
    unsigned previous;
    union { Payer *payer; Block *next_free; };
    union { unsigned charge32; Block *prev_free; };
    unsigned tag;
};
_Static_assert(sizeof(Block) == 16, "compact block header");
typedef struct {
    word charge;
    void *resource;
    unsigned private_offset;
} BlockExtra;
_Static_assert(sizeof(BlockExtra) == 16, "extended block header");

static unsigned block_extent(const Block *b) { return b->tag & ~BLOCK_FLAGS; }
static unsigned block_live(const Block *b) { return b->tag & BLOCK_LIVE; }
static BlockExtra *block_extra(Block *b) { return (BlockExtra *)(b + 1); }
static word block_charge(const Block *b) {
    return (b->tag & BLOCK_EXTRA) ? ((const BlockExtra *)(b + 1))->charge : (word)b->charge32;
}
static void block_set_charge(Block *b, word charge) {
    if (b->tag & BLOCK_EXTRA) block_extra(b)->charge = charge;
    else b->charge32 = (unsigned)charge;
}
static void *block_resource(const Block *b) {
    return (b->tag & BLOCK_EXTRA) ? ((const BlockExtra *)(b + 1))->resource : 0;
}
static void block_set_resource(Block *b, void *r) { block_extra(b)->resource = r; }

extern unsigned char __heap_base[];
static Payer root_bytes, *current_bytes;
static addr heap_start(void) { return ((addr)(uintptr_t)__heap_base + 7u) & ~7u; }
static Block *first_block(void) {
    word base = heap_start();
    if (!base || base > MEMORY_BYTES - sizeof(Block)) return 0;
    return (Block *)(uintptr_t)base;
}

// Free blocks sit in segregated lists keyed by the leading bit of their extent
// and the three bits after it (two-level segregated fit). A request is rounded
// up to the next list so that any block in a list at or above it fits, and
// finding one reads two bitmaps and one list head.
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
    unsigned i = free_index(block_extent(b));
    b->next_free = free_heads[i];
    b->prev_free = 0;
    if (b->next_free) b->next_free->prev_free = b;
    free_heads[i] = b;
    free_fl |= 1u << (i / FREE_SL);
    free_sl[i / FREE_SL] |= (uint8_t)(1u << (i % FREE_SL));
}
static void free_remove(Block *b) {
    unsigned i = free_index(block_extent(b));
    if (b->prev_free) b->prev_free->next_free = b->next_free;
    else free_heads[i] = b->next_free;
    if (b->next_free) b->next_free->prev_free = b->prev_free;
    if (!free_heads[i] && !(free_sl[i / FREE_SL] &= (uint8_t)~(1u << (i % FREE_SL))))
        free_fl &= ~(1u << (i / FREE_SL));
}
// Where the payload of `size` bytes starts in `b`, or 0 when it does not fit.
static word block_fit(Block *b, word size, unsigned alignment, unsigned extra) {
    word start = (uintptr_t)b, end = start + block_extent(b);
    word payload = extra
        ? ((start + sizeof(Block) + sizeof(BlockExtra) + sizeof(addr) + alignment - 1) & -(word)alignment)
        : (start + sizeof(Block));
    return payload < end && size <= end - payload ? payload : 0;
}
// A free block for `size` bytes and where its payload starts, or 0 when no
// free block can hold them; memory never grows, so a refusal must be real.
// A block of `need` bytes fits wherever it starts, so the lists at or above
// the one `need` rounds up to are tried first, by their heads. Only when all
// of them are empty are the lists between `least` and that one searched
// block by block. The rounding adds less than one list's width, so the
// search covers the two lists the request straddles (more only for an
// alignment wider than a list), and its cost is bounded by the free blocks
// in them.
static Block *free_fit(word size, unsigned alignment, unsigned extra, word *payload) {
    word least = extra ? (sizeof(Block) + sizeof(BlockExtra) + sizeof(addr) + size)
                       : (sizeof(Block) + size);
    word need = extra ? (least + alignment - 1) : least;
    unsigned fl = 63u - (unsigned)__builtin_clzll(need);
    word rounded = need + ((word)1 << (fl - FREE_SL_LOG)) - 1;
    unsigned top = rounded < MEMORY_BYTES ? free_index(rounded) : FREE_FL * FREE_SL;
    if (top < FREE_FL * FREE_SL) {
        unsigned f = top / FREE_SL;
        uint32_t sl = free_sl[f] & (0xffu << (top % FREE_SL));
        if (!sl && f + 1 < FREE_FL) {
            uint32_t above = free_fl & (~0u << (f + 1));
            if (above) sl = free_sl[f = (unsigned)__builtin_ctz(above)];
        }
        if (sl) {
            Block *b = free_heads[f * FREE_SL + (unsigned)__builtin_ctz(sl)];
            *payload = block_fit(b, size, alignment, extra);
            return b;
        }
    }
    for (unsigned i = least < MEMORY_BYTES ? free_index(least) : top; i < top; i++)
        for (Block *b = free_heads[i]; b; b = b->next_free)
            if ((*payload = block_fit(b, size, alignment, extra))) return b;
    return 0;
}


static Block *next_block(const Block *block) {
    word next = (uintptr_t)block + (word)block_extent(block);
    return next == MEMORY_BYTES ? 0 : (Block *)(uintptr_t)next;
}
// Count live private blocks so the ordinary reset stays independent of heap size.
static unsigned private_blocks;
static unsigned private_offset(Block *b) {
    return (b->tag & BLOCK_EXTRA) ? block_extra(b)->private_offset : 0;
}
static void erase_private(Block *b) {
    unsigned start = private_offset(b);
    if (!start) return;
    volatile unsigned char *block = (volatile unsigned char *)b;
    for (unsigned i = start; i < block_extent(b); ++i) block[i] = 0;
    __atomic_signal_fence(__ATOMIC_SEQ_CST);
    block_extra(b)->private_offset = 0;
    --private_blocks;
}

static void heap_reset(word bytes) {
    for (Block *b = first_block(); private_blocks; b = next_block(b))
        if (block_live(b)) erase_private(b);
    lent = 0;
    root_bytes = (Payer){0, 0, bytes};
    current_bytes = &root_bytes;
    while (free_fl) {
        unsigned f = (unsigned)__builtin_ctz(free_fl);
        for (unsigned s = 0; s < FREE_SL; s++) free_heads[f * FREE_SL + s] = 0;
        free_sl[f] = 0;
        free_fl &= free_fl - 1;
    }
    Block *first = first_block();
    if (!first) return;
    *first = (Block){.tag = (unsigned)(MEMORY_BYTES - heap_start())};
    free_insert(first);
}
static Block *owner(addr payload) {
    unsigned w = ((unsigned *)(uintptr_t)payload)[-1];
    return (Block *)(uintptr_t)((w & BLOCK_BACKPTR) ? (w & ~BLOCK_FLAGS) : (payload - sizeof(Block)));
}
// Return a live block to the free lists, merged with free neighbours.
static void block_free(Block *b) {
    erase_private(b);
    unsigned extent = block_extent(b);
    b->tag = extent;
    Block *next = next_block(b);
    if (next && !block_live(next)) { free_remove(next); extent += block_extent(next); b->tag = extent; }
    if (b->previous) {
        Block *before = (Block *)((unsigned char *)b - b->previous);
        if (!block_live(before)) { free_remove(before); extent += block_extent(before); b = before; b->tag = extent; }
    }
    next = next_block(b);
    if (next) next->previous = extent;
    free_insert(b);
}
// Drop one hold on `p`; a closed payer left unheld is freed, releasing the
// hold it had on the payer it names.
static void payer_release(Payer *p) {
    while (p && --p->holds == PAYER_CLOSED) {
        Payer *parent = p->parent;
        block_free(owner((addr)(uintptr_t)p));
        p = parent;
    }
}
// The open payer that pays for what `*slot` names. The slot and every closed
// payer on the way are pointed at it, so each closed payer is passed at most
// once more per reference.
static Payer *payer_of(Payer **slot) {
    Payer *p = *slot;
    if (!p || !(p->holds & PAYER_CLOSED)) return p;
    Payer *open = p->parent;
    while (open->holds & PAYER_CLOSED) open = open->parent;
    // Each payer passed is released only once it names `open`, so a payer
    // freed here never releases one the walk has yet to read.
    Payer *q = p, *passed = 0;
    while (q->parent != open) {
        Payer *next = q->parent;
        open->holds++;
        q->parent = open;
        payer_release(passed);
        passed = q = next;
    }
    payer_release(passed);
    open->holds++;
    *slot = open;
    payer_release(p);
    return open;
}
// Close `child` into the open payer `parent`.
static void payer_close(Payer *child, Payer *parent) {
    parent->room += child->room;
    child->room = 0;
    child->parent = parent;
    parent->holds++;
    child->holds = (child->holds | PAYER_CLOSED) + 1;
    payer_release(child);
}
static void *physical_alloc_ext(word size, unsigned alignment, Payer *payer, unsigned extra) {
    if (alignment < 4) alignment = 4;
    if (size == 0) size = 1;
    if (size >= MEMORY_BYTES) { invocation.status = 2; return 0; }
    if (alignment > 8) extra = 1;
    word payload;
    Block *b = free_fit(size, alignment, extra, &payload);
    if (!b) { invocation.status = 2; return 0; }
    unsigned extent = block_extent(b);
    word start = (uintptr_t)b, end = start + extent;
    free_remove(b);
    word used = (payload + size + 7) & ~7ull;
    if (used <= end && end - used >= sizeof(Block) + 8) {
        unsigned len = (unsigned)(used - start);
        Block *suffix = (Block *)(uintptr_t)used;
        *suffix = (Block){.previous = len, .tag = extent - len};
        extent = len;
        Block *after = next_block(suffix);
        if (after) after->previous = block_extent(suffix);
        free_insert(suffix);
    }
    b->tag = extent | BLOCK_LIVE | (extra ? BLOCK_EXTRA : 0u);
    b->payer = payer;
    if (payer) payer->holds++;
    if (extra) {
        *block_extra(b) = (BlockExtra){0};
        ((unsigned *)(uintptr_t)payload)[-1] = (unsigned)start | BLOCK_BACKPTR;
    } else {
        b->charge32 = 0;
    }
    return (void *)(uintptr_t)payload;
}
static void *physical_alloc(word size, unsigned alignment, Payer *payer) {
    return physical_alloc_ext(size, alignment, payer, 0);
}
static void physical_free(Block *b) {
    Payer *payer = b->payer;
    block_free(b);
    payer_release(payer);
}
// Every block an `alloc` or `grow` takes reads as zero wherever nothing moved
// into it, as in the evaluator: an unwritten holder word is null.
static addr allocate_block(word charge, word size, unsigned align, word overflow,
                           word *available, unsigned extra) {
    if (overflow || charge > current_bytes->room) {
        *available = current_bytes->room;
        return 0;
    }
    *available = 0;
    addr ptr = (uintptr_t)physical_alloc_ext(size, align, current_bytes, extra || charge > UINT32_MAX);
    if (ptr) {
        current_bytes->room -= charge;
        block_set_charge(owner(ptr), charge);
        __builtin_memset((void *)(uintptr_t)ptr, 0, (size_t)size);
    }
    return ptr;
}
static addr allocate(word charge, word size, unsigned align, word overflow, word *available) {
    return allocate_block(charge, size, align, overflow, available, 0);
}
static addr allocate_private(word charge, word size, unsigned align, word overflow, word *available) {
    addr ptr = allocate_block(charge, size, align, overflow, available, 1);
    if (ptr) {
        Block *b = owner(ptr);
        block_extra(b)->private_offset = ptr - (addr)(uintptr_t)b;
        ++private_blocks;
    }
    return ptr;
}
static addr lend(addr data, word size, word charge, unsigned overflow, word *available) {
    if (overflow || charge > current_bytes->room) { *available=current_bytes->room; return 0; }
    Lent *entry = (Lent *)(uintptr_t)(data + ((size + 7) & ~7ull));
    *entry = (Lent){lent, data, current_bytes, charge};
    current_bytes->holds++;
    lent = entry;
    current_bytes->room -= charge;
    *available = 0;
    __builtin_memset((void *)(uintptr_t)data, 0, (size_t)size);
    return data;
}

static Lent **lent_entry(addr data) {
    Lent **p = &lent;
    while (*p && (*p)->data != data) p = &(*p)->next;
    return p;
}

// A free refunds the charge the block or lent record carries.
static void free_owned(addr ptr) {
    if (!ptr) return;
    if (ptr < heap_start()) {
        Lent **link = lent_entry(ptr);
        Lent *entry = *link;
        *link = entry->next;
        payer_of(&entry->payer)->room += entry->charge;
        payer_release(entry->payer);
        return;
    }
    Block *b = owner(ptr);
    payer_of(&b->payer)->room += block_charge(b);
    physical_free(b);
}
static unsigned enter_bytes(word bytes, word *available) {
    if (bytes > current_bytes->room) { *available = current_bytes->room; return 0; }
    *available = 0;
    Payer *child = physical_alloc(sizeof(Payer), _Alignof(Payer), 0);
    if (!child) return 0;
    *child = (Payer){current_bytes, 0, bytes};
    current_bytes->room -= bytes;
    current_bytes = child;
    return 1;
}
static void leave_bytes(void) {
    Payer *child = current_bytes;
    current_bytes = child->parent;
    payer_close(child, current_bytes);
}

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

// Move `moved` bytes of `src` into the fresh block `dst` of `size` bytes. A
// move past the block, or a source past memory, stops the invocation.
static unsigned move_into(addr dst, word size, addr src, word moved) {
    if (moved > size || !fits(src, moved)) { invocation.status = 2; return 0; }
    if (moved) __builtin_memcpy((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)moved);
    return 1;
}

static addr grow(addr carrier, word charge, unsigned overflow, word size,
                 unsigned alignment, word capacity, word moved, word *available) {
    addr old = load(carrier, sizeof(addr));
    addr ptr = old >= heap_start() && private_offset(owner(old))
        ? allocate_private(charge, size, alignment, overflow, available)
        : allocate(charge, size, alignment, overflow, available);
    if (!ptr || !move_into(ptr, size, old, moved)) return 0;
    store(carrier, ptr, sizeof(addr));
    store(carrier + 16, capacity, 8);
    free_owned(old);
    return ptr;
}

// A terminal sequence owns its block exactly while its capacity is positive.
// The allocator remembers its logical debit independently of the element stride.
static void drop_sequence(addr carrier) {
    if (load(carrier + 16, 8)) {
        addr ptr = load(carrier, sizeof(addr));
        if (ptr) free_owned(ptr);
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
    Payer *payer = payer_of(&entry->payer);
    addr copy = (uintptr_t)physical_alloc_ext(size, 8, payer, entry->charge > UINT32_MAX);
    if (!copy) return;
    block_set_charge(owner(copy), entry->charge);
    if (!move_into(copy, size, data, prefix)) return;
    store(carrier,copy,4);
    *link = entry->next;
    payer_release(payer);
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
        free_owned(ptr);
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
    payer_of(&b->payer)->room += previous - charge;
    block_set_charge(b, charge);
}

static void region_close(addr reg) {
    if (!reg) return;
    Region *r = (Region *)(uintptr_t)reg;
    RegionNode *n = r->head;
    while (n) {
        RegionNode *next = n->next;
        free_owned(n->block);
        physical_free(owner((addr)(uintptr_t)n));
        n = next;
    }
    physical_free(owner(reg));
}

static word glue_mark(void) {
    return (word)invocation.glue_len;
}

static void glue_push(addr src, uint32_t size, word h0, word h1, word h2, word h3) {
    if (stopped()) return;
    if (size > 32 || (size && !fits(src, size))) {
        invocation.status = HIRSEL_STATUS_ENGINE;
        return;
    }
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
    GlueEntry entry = {{h0, h1, h2, h3}, size, {0}};
    if (size) __builtin_memcpy(entry.bytes, (const uint8_t *)(uintptr_t)src, size);
    invocation.glue_items[invocation.glue_len++] = entry;
}

static uint32_t glue_pop(word mark, addr dst, uint32_t size, word h0, word h1, word h2, word h3) {
    if ((word)invocation.glue_len <= mark) return 0;
    GlueEntry entry = invocation.glue_items[--invocation.glue_len];
    if (size > 32
        || entry.size != size
        || entry.hash[0] != h0
        || entry.hash[1] != h1
        || entry.hash[2] != h2
        || entry.hash[3] != h3
        || (size && !fits(dst, size))) {
        invocation.status = HIRSEL_STATUS_ENGINE;
        return 0;
    }
    if (size) __builtin_memcpy((uint8_t *)(uintptr_t)dst, entry.bytes, size);
    return 1;
}

static void glue_cut(word mark) {
    if (mark < (word)invocation.glue_len) invocation.glue_len = (size_t)mark;
}
