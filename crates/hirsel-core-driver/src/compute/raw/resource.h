// Storage, grant and cause cell commit against the creator in one admission.
// The spare can outlive its resource after a finalizer failure, and the grant
// outlives it while blocks the finalizer allocated still name it.
typedef struct {
    Payer *grant;
    Payer *previous_payer;
    Cell *spare, **previous_obligation;
} Resource;

static addr allocate_resource(word charge, word size, unsigned alignment,
                              word grant, word *available) {
    addr ptr = allocate(charge, size, alignment, 0, available);
    if (!ptr) return 0;
    Resource *r = physical_alloc(sizeof(Resource), _Alignof(Resource), 0);
    if (!r) return 0;
    Payer *payer = physical_alloc(sizeof(Payer), _Alignof(Payer), 0);
    if (!payer) return 0;
    *payer = (Payer){.room = grant};
    Cell *spare = physical_alloc(sizeof(Cell), _Alignof(Cell), current_bytes);
    if (!spare) return 0;
    *r = (Resource){.grant = payer, .spare = spare};
    Block *block = owner(ptr);
    block->charge -= grant + CAUSE_CHARGE;
    block->resource = r;
    return ptr;
}

static void finalizer_begin(addr ptr) {
    Resource *r = owner(ptr)->resource;
    r->previous_payer = current_bytes;
    r->previous_obligation = obligation;
    current_bytes = r->grant;
    obligation = &r->spare;
}

static void finalizer_end(addr ptr) {
    Resource *r = owner(ptr)->resource;
    current_bytes = r->previous_payer;
    obligation = r->previous_obligation;
    payer_close(r->grant, payer_of(&owner(ptr)->payer));
    r->grant = 0;
}

static void free_value(addr ptr, word refund) {
    if (!ptr) return;
    if (ptr < heap_start()) { free_owned(ptr,refund); return; }
    Block *block = owner(ptr);
    Resource *r = block->resource;
    if (r) {
        if (r->spare) free_owned((uintptr_t)r->spare, CAUSE_CHARGE);
        if (r->grant) payer_close(r->grant, payer_of(&block->payer));
        physical_free(owner((uintptr_t)r));
        refund = block->charge;
    }
    free_owned(ptr, refund);
}
