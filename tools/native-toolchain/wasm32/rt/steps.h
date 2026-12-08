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
