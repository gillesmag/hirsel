// A closed compute call has one participant in each lexical step account.
// The current account's remaining steps live in the fixed word
// `hirsel_steps_now`, where the lowering's step window flushes and reloads
// them; an enclosing account keeps its own in `remaining`.
typedef struct Steps Steps;
struct Steps {
    Steps *parent;
    word remaining;
    word budget;
    word id;
};
uint64_t hirsel_steps_now;
static Steps root_steps, *current_steps;
static word next_account;

static void reset_steps(word budget) {
    root_steps = (Steps){.budget = budget, .id = 1};
    hirsel_steps_now = budget;
    current_steps = &root_steps;
    next_account = 1;
}

static unsigned enter_steps(word budget) {
    if (hirsel_steps_now < budget) return 0;
    Steps *child = physical_alloc(sizeof(Steps), _Alignof(Steps), 0);
    if (!child) return 0;
    if (!++next_account) { invocation.status = 5; return 0; }
    *child = (Steps){current_steps, 0, budget, next_account};
    current_steps->remaining = hirsel_steps_now - budget;
    hirsel_steps_now = budget;
    current_steps = child;
    return 1;
}

static unsigned take_steps(word count, word site) {
    if (count <= hirsel_steps_now) {
        hirsel_steps_now -= count;
        return 1;
    }
    hirsel_steps_now = 0;
    record(site, current_steps->budget, 0, CAUSE_KIND_START + 7, current_steps->id);
    return 0;
}

static unsigned work_steps(word units, word shift, word weight, word site) {
    shift &= 63;
    word mask = ((word)1 << shift) - 1;
    word work = (units >> shift) + ((units & mask) != 0);
    word total;
    if (__builtin_add_overflow(work, weight, &total)) total = UINT64_MAX;
    return take_steps(total, site);
}

static void leave_steps(void) {
    Steps *child = current_steps;
    current_steps = child->parent;
    hirsel_steps_now += current_steps->remaining;
    physical_free(owner((addr)(uintptr_t)child));
}

static unsigned catch_steps(void) {
    unsigned caught = causes.head != 0;
    for (Cell *c = causes.head; c; c = c->next) {
        if (cell_kind(c) != 7 || c->account != current_steps->id) caught = 0;
    }
    invocation.result[0] = causes.head ? causes.head->value[3] : 0;
    if (caught) {
        Cell *cells = causes.head;
        if (!*obligation) {
            *obligation = cells;
            cells = cells->next;
            (*obligation)->next = 0;
        }
        drop_chain(cells);
        causes = (Chain){0};
        invocation.status = 0;
        invocation.failed = 0;
    }
    leave_steps();
    return caught;
}

static addr isolate_catch(void) {
    Chain caught = causes;
    if (caught.head && cell_kind(caught.head) == 7) {
        for (Steps *s=current_steps; s; s=s->parent) {
            if (s->id == caught.head->account) {
                close_isolation(0);
                append_chain(&causes, caught);
                invocation.status = 1;
                return 0;
            }
        }
    }
    close_isolation(isolation->used);
    invocation.failed = 0;
    return (uintptr_t)caught.head;
}

static unsigned check_span(word p, word n) {
    if (n && !fits(p, n)) { invocation.status = 2; return 0; }
    return 1;
}

static unsigned compute_argon2id(
    word pwd_p, word pwd_n, word salt_p, word salt_n,
    word key_p, word key_n, word data_p, word data_n,
    word mem_kib_w, word passes_w, word lanes_w,
    word out_len, addr out_carrier, word site,
    word *r0, word *r1, word *r2
) {
    if (pwd_n > 0xffffffffull || salt_n < 8ull || salt_n > 0xffffffffull ||
        key_n > 0xffffffffull || data_n > 32ull ||
        out_len < 4ull || out_len > 0xffffffffull) {
        *r0 = 0; *r1 = 0; *r2 = 1; return 1;
    }
    uint32_t mem_kib = (uint32_t)mem_kib_w;
    uint32_t passes = (uint32_t)passes_w;
    uint32_t lanes = (uint32_t)lanes_w;
    if (lanes < 1u || lanes > 0xffffffu || passes < 1u || mem_kib / 8u < lanes) {
        *r0 = 0; *r1 = 0; *r2 = 1; return 1;
    }
    uint32_t seg = mem_kib / (4u * lanes);
    uint32_t blocks = seg * 4u * lanes;
    word old_len = load(out_carrier + 8, 8);
    word cap = load(out_carrier + 16, 8);
    if (stopped()) return 0;
    word spare = cap >= old_len ? (cap - old_len) : 0;
    if (out_len > spare) {
        *r0 = out_len; *r1 = spare; *r2 = 2; return 1;
    }
    if (!take_steps((word)passes * (word)blocks, site)) return 0;
    word charge = (word)blocks * 1024ull;
    if (charge > current_bytes->room) {
        *r0 = charge; *r1 = current_bytes->room; *r2 = 2; return 1;
    }
    addr out_data = (addr)load(out_carrier, 4);
    if (stopped()) return 0;
    if (!check_span(pwd_p, pwd_n) || !check_span(salt_p, salt_n) ||
        !check_span(key_p, key_n) || !check_span(data_p, data_n) ||
        !check_span((word)out_data + old_len, out_len)) return 0;
    void *work = physical_alloc(charge, 16, 0);
    if (!work) return 0;
    hirsel_core_argon2id_raw(
        pwd_n ? (const uint8_t *)(uintptr_t)pwd_p : 0, (uint32_t)pwd_n,
        salt_n ? (const uint8_t *)(uintptr_t)salt_p : 0, (uint32_t)salt_n,
        key_n ? (const uint8_t *)(uintptr_t)key_p : 0, (uint32_t)key_n,
        data_n ? (const uint8_t *)(uintptr_t)data_p : 0, (uint32_t)data_n,
        mem_kib, passes, lanes,
        (uint8_t *)(uintptr_t)(out_data + old_len), (uint32_t)out_len,
        work
    );
    physical_free(owner((addr)(uintptr_t)work));
    store(out_carrier + 8, old_len + out_len, 8);
    *r0 = 0; *r1 = 0; *r2 = 0;
    return 1;
}
