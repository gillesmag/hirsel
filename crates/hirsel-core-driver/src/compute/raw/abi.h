// Public compute ABI v1. Keep guest-owned invocation state separate from the
// control and detail projections in exported memory.
enum Status {
    OK, BAD_FRAME, GUEST_FAILURE, RUN_STOP, BAD_ARGUMENT, WIRE_LIMIT, END
};
enum Phase { IDLE, STAGED, RETURNED, FAILED, RETIRED };
enum Detail {
    NO_DETAIL = 0,
    OVERFLOW = 1, BOUNDS, DIVISION, UNWRAP, FAIL, CANCELLED, CAPACITY, OUT_OF_TIME, STACK,
    TRUNCATED = 16, INVALID, UTF8, DUPLICATE, TRAILING, SCHEMA, VALUE, COUNT_OVERFLOW,
    HOST_MEMORY = 32
};
typedef struct {
    uint32_t version, phase, input_offset, input_length, result_offset, result_length;
    uint32_t detail_tag, detail_site;
} Control;
typedef struct {
    uint32_t kind, site;
    word a, b;
    uint32_t message_offset, message_bytes;
} DetailRecord;
_Static_assert(sizeof(Control) == 32 && sizeof(DetailRecord) == 32, "compute ABI v1 record width");

static Control control = {.version = 1};
static DetailRecord detail_record;
static struct {
    enum Phase phase;
    unsigned entry;
    addr input;
    unsigned input_length;
    DetailRecord refusal;
} boundary;

static enum Status run_entry(unsigned entry, addr input, unsigned length, addr *out, unsigned *size);

static void publish(addr result, unsigned size, unsigned detail, unsigned site) {
    control = (Control){1, boundary.phase, boundary.input, boundary.input_length,
                        result, size, detail, site};
}

static enum Status stop_invocation(void) {
    // An unexpected engine failure is distinct from physical allocation refusal.
    if (invocation.status != 2) __builtin_trap();
    boundary.phase = RETIRED;
    boundary.input = 0;
    boundary.input_length = 0;
    publish(0, 0, HOST_MEMORY, 0);
    return RUN_STOP;
}

addr hc_control(void) { return (uintptr_t)&control; }

unsigned hc_begin(unsigned entry, unsigned length, word bytes, word steps, word key_lo, word key_hi) {
    if (boundary.phase != IDLE || entry >= ENTRY_COUNT) return BAD_ARGUMENT;
    if (length > WIRE_INPUT_BYTES) return WIRE_LIMIT;
    invocation = (Invocation){.stack_limit = STACK_BYTES};
    init_map_key(key_lo, key_hi);
    heap_reset(bytes);
    reset_steps(steps);
    reset_causes();
    if (length) {
        boundary.input = (uintptr_t)physical_alloc(length, 1, 0);
        if (stopped()) return stop_invocation();
    }
    boundary.entry = entry;
    boundary.input_length = length;
    boundary.phase = STAGED;
    publish(0, 0, NO_DETAIL, 0);
    return OK;
}

unsigned hc_run(void) {
    if (boundary.phase != STAGED) return BAD_ARGUMENT;
    addr result = 0;
    unsigned size = 0;
    enum Status status = run_entry(boundary.entry, boundary.input, boundary.input_length, &result, &size);
    if (stopped()) return stop_invocation();
    boundary.input = 0;
    boundary.input_length = 0;
    if (causes.head) {
        boundary.phase = FAILED;
        publish(0, 0, cell_kind(causes.head) + OVERFLOW, causes.head->value[3]);
        return GUEST_FAILURE;
    }
    if (status != OK) {
        boundary.phase = FAILED;
        publish(0, 0, boundary.refusal.kind, boundary.refusal.site);
        return status;
    }
    boundary.phase = RETURNED;
    publish(result, size, NO_DETAIL, 0);
    return OK;
}

unsigned hc_detail(unsigned index) {
    if (boundary.phase != FAILED) return BAD_ARGUMENT;
    if (causes.head) {
        const Cell *cell = causes.head;
        while (index && cell) { index--; cell = cell->next; }
        if (!cell) {
            publish(0, 0, NO_DETAIL, 0);
            return END;
        }
        detail_record = (DetailRecord){.kind = cell_kind(cell) + OVERFLOW, .site = cell->value[3]};
        switch (detail_record.kind) {
            case CAPACITY:
                detail_record.b = cell->value[1];
                // fall through
            case OUT_OF_TIME:
                detail_record.a = cell->value[0];
                break;
            case FAIL:
            case UNWRAP:
                detail_record.message_offset = cell->value[0];
                detail_record.message_bytes = cell->value[1];
                break;
        }
    } else {
        if (index || !boundary.refusal.kind) {
            publish(0, 0, NO_DETAIL, 0);
            return END;
        }
        detail_record = boundary.refusal;
    }
    publish((uintptr_t)&detail_record, sizeof(detail_record), detail_record.kind, detail_record.site);
    return OK;
}

unsigned hc_release(void) {
    if (boundary.phase == IDLE || boundary.phase == RETIRED) return BAD_ARGUMENT;
    // Guest cleanup ran in hc_run. Discard the entire invocation partition,
    // including borrowed transport and retained diagnostics.
    heap_reset(0);
    reset_steps(0);
    reset_causes();
    invocation = (Invocation){0};
    boundary.phase = IDLE;
    boundary.entry = 0;
    boundary.input = 0;
    boundary.input_length = 0;
    boundary.refusal = (DetailRecord){0};
    detail_record = (DetailRecord){0};
    publish(0, 0, NO_DETAIL, 0);
    return OK;
}
