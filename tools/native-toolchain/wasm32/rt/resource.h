// Storage, grant and cause cell commit against the creator in one admission.
// The spare can outlive its resource after a finalizer failure, and the grant
// outlives it while blocks the finalizer allocated still name it.
typedef struct {
    Payer *grant;
    Payer *previous_payer;
    Cell *spare, **previous_obligation;
} Resource;

static addr allocate_resource(word charge, word size, unsigned alignment,
                              word grant, unsigned private_slot, word *available) {
    addr ptr = private_slot ? allocate_private(charge, size, alignment, 0, available)
                            : allocate_block(charge, size, alignment, 0, available, 1);
    if (!ptr) return 0;
    Resource *r = physical_alloc(sizeof(Resource), _Alignof(Resource), 0);
    if (!r) return 0;
    Payer *payer = physical_alloc(sizeof(Payer), _Alignof(Payer), 0);
    if (!payer) return 0;
    *payer = (Payer){.room = grant};
    Cell *spare = physical_alloc(sizeof(Cell), _Alignof(Cell), current_bytes);
    if (!spare) return 0;
    block_set_charge(owner((uintptr_t)spare), CAUSE_CHARGE);
    *r = (Resource){.grant = payer, .spare = spare};
    Block *block = owner(ptr);
    block_set_charge(block, block_charge(block) - (grant + CAUSE_CHARGE));
    block_set_resource(block, r);
    return ptr;
}

static void finalizer_begin(addr ptr) {
    Resource *r = block_resource(owner(ptr));
    r->previous_payer = current_bytes;
    r->previous_obligation = obligation;
    current_bytes = r->grant;
    obligation = &r->spare;
}

static void finalizer_end(addr ptr) {
    Resource *r = block_resource(owner(ptr));
    current_bytes = r->previous_payer;
    obligation = r->previous_obligation;
    payer_close(r->grant, payer_of(&owner(ptr)->payer));
    r->grant = 0;
}

static void free_value(addr ptr) {
    if (!ptr) return;
    Resource *r = ptr < heap_start() ? 0 : block_resource(owner(ptr));
    if (r) {
        if (r->spare) free_owned((uintptr_t)r->spare);
        if (r->grant) payer_close(r->grant, payer_of(&owner(ptr)->payer));
        physical_free(owner((uintptr_t)r));
    }
    free_owned(ptr);
}
