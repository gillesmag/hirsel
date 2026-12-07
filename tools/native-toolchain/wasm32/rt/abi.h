// Public compute ABI v2. Keep guest-owned invocation state separate from the
// control and detail projections in exported memory.
enum Status {
    OK, BAD_FRAME, GUEST_FAILURE, RUN_STOP, BAD_ARGUMENT, WIRE_LIMIT, END
};
enum Phase { IDLE, STAGED, RETURNED, FAILED, RETIRED, HELD };
enum Role { CALL, OPEN, STEP, VIEW };
enum Detail {
    NO_DETAIL = 0,
    OVERFLOW = 1, BOUNDS, DIVISION, UNWRAP, FAIL, CANCELLED, CAPACITY, OUT_OF_TIME, STACK,
    TRUNCATED = 16, INVALID, UTF8, DUPLICATE, TRAILING, SCHEMA, VALUE, COUNT_OVERFLOW,
    HOST_MEMORY = 32, NULL_WALK
};
typedef struct {
    uint32_t version, phase, input_offset, input_length, result_offset, result_length;
    uint32_t detail_tag, detail_site, held_low, held_high;
} Control;
typedef struct {
    uint32_t kind, site;
    word a, b;
    uint32_t message_offset, message_bytes;
} DetailRecord;
typedef struct { addr data; unsigned pad; word length, capacity; } FrameBytes;
_Static_assert(sizeof(Control) == 40 && sizeof(DetailRecord) == 32, "compute ABI v2 record width");

static Control control = {.version = 2};
static DetailRecord detail_record;
static struct {
    // `rest` is the phase this call began from: idle or held.
    enum Phase phase, rest;
    unsigned entry;
    addr input, span;
    unsigned input_length;
    word budget, held;
    DetailRecord refusal;
} boundary;
// The state is the one element of a `List[S]` whose storage the boundary owns.
// The result sequence is the boundary's from the adapter's first write to the release.
static FrameBytes state_slot, result_bytes;

static enum Status run_entry(unsigned entry, addr input, unsigned length);

static void publish(addr result, unsigned size, unsigned detail, unsigned site) {
    word held = boundary.phase == IDLE || boundary.phase == RETIRED ? 0 : boundary.held;
    control = (Control){2, boundary.phase, boundary.input, boundary.input_length,
                        result, size, detail, site, (uint32_t)held, (uint32_t)(held >> 32)};
}

// Nothing is live in the idle and retired phases, so the whole heap is reclaimed at once.
static void wipe(void) {
    reset_packets();
    heap_reset(0);
    state_slot = (FrameBytes){0};
    invocation = (Invocation){0};
    boundary.held = 0;
}

static enum Status stop_invocation(void) {
    reset_packets();
    // An unexpected engine failure is distinct from physical allocation refusal
    // and from an address formed through a null pointer.
    unsigned detail;
    switch (invocation.status) {
    case HIRSEL_STATUS_ADDRESS: detail = HOST_MEMORY; break;
    case HIRSEL_STATUS_NULL: detail = NULL_WALK; break;
    default: __builtin_trap();
    }
    boundary.phase = RETIRED;
    boundary.input = 0;
    boundary.span = 0;
    boundary.input_length = 0;
    boundary.held = 0;
    publish(0, 0, detail, 0);
    return RUN_STOP;
}

addr hc_control(void) { return (uintptr_t)&control; }
addr hc_fixture_grants(void) {
    if (!hirsel_profile.packet_fixture) return 0;
    if (boundary.phase != STAGED || entry_roles[boundary.entry] != OPEN) return 0;
    if (packet_grants[0].live || packet_grants[1].live) return 0;
    return (uintptr_t)packet_grants;
}

unsigned hc_begin(unsigned entry, unsigned length, word bytes, word steps, word key_lo, word key_hi) {
    if ((boundary.phase != IDLE && boundary.phase != HELD) || entry >= ENTRY_COUNT) return BAD_ARGUMENT;
    enum Role role = entry_roles[entry];
    if (boundary.phase == IDLE) {
        if (role == STEP || role == VIEW) return BAD_ARGUMENT;
    } else if (role == OPEN || key_lo || key_hi || boundary.held > bytes) {
        return BAD_ARGUMENT;
    }
    if (length > WIRE_INPUT_BYTES) return WIRE_LIMIT;
    boundary.rest = boundary.phase;
    if (boundary.phase == IDLE) {
        invocation = (Invocation){.stack_limit = STACK_BYTES};
        init_map_key(key_lo, key_hi);
        heap_reset(bytes);
    } else {
        // The state keeps its blocks and the map key it was built with.
        invocation.stack_limit = STACK_BYTES;
        invocation.status = 0;
        invocation.failed = 0;
        invocation.next_dest_id = 0;
        root_bytes.room = bytes - boundary.held;
        current_bytes = &root_bytes;
    }
    reset_steps(steps);
    reset_causes();
    boundary.budget = bytes;
    if (length) {
        boundary.input = boundary.span = (uintptr_t)physical_alloc(length, 1, 0);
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
    enum Status status = run_entry(boundary.entry, boundary.input, boundary.input_length);
    if (stopped()) return stop_invocation();
    if (hirsel_profile.packet_fixture) clear_packet_grants();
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
    publish(result_bytes.length ? result_bytes.data : 0, (unsigned)result_bytes.length, NO_DETAIL, 0);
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
    if (boundary.phase != STAGED && boundary.phase != RETURNED && boundary.phase != FAILED) return BAD_ARGUMENT;
    enum Role role = entry_roles[boundary.entry];
    enum Phase next = boundary.rest;
    if (next == IDLE) {
        if (role == OPEN && boundary.phase == RETURNED && state_slot.length) next = HELD;
    } else if (role == STEP && boundary.phase == FAILED) {
        // The step failed while it held the state through `mut`.
        next = RETIRED;
    }
    if (next == HELD) {
        // Guest cleanup ran in hc_run. What is left besides the state belongs
        // to the boundary: the transport span, the diagnostics and the result.
        if (boundary.span) physical_free(owner(boundary.span));
        drop_chain(causes.head);
        drop_sequence((uintptr_t)&result_bytes);
        if (invocation.glue_items) physical_free(owner((addr)(uintptr_t)invocation.glue_items));
        if (boundary.rest == IDLE && state_slot.data >= heap_start()) {
            // The slot's storage is the boundary's and no charge of the state.
            Block *slot = owner(state_slot.data);
            payer_of(&slot->payer)->room += block_charge(slot);
            block_set_charge(slot, 0);
        }
        boundary.held = boundary.budget - root_bytes.room;
    } else {
        wipe();
    }
    invocation.glue_items = 0;
    invocation.glue_len = invocation.glue_cap = 0;
    result_bytes = (FrameBytes){0};
    reset_steps(0);
    reset_causes();
    boundary.phase = next;
    boundary.entry = 0;
    boundary.input = 0;
    boundary.span = 0;
    boundary.input_length = 0;
    boundary.budget = 0;
    boundary.refusal = (DetailRecord){0};
    detail_record = (DetailRecord){0};
    publish(0, 0, NO_DETAIL, 0);
    return OK;
}

unsigned hc_close(void) {
    if (boundary.phase != HELD) return BAD_ARGUMENT;
    // No guest code runs, so no finalizer of a value in the state runs.
    wipe();
    boundary.phase = IDLE;
    publish(0, 0, NO_DETAIL, 0);
    return OK;
}
