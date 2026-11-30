// Each obligation supplies its cell before user code runs. Raising a cause,
// joining chains and delivering a caught chain require no allocation.
typedef struct Cell Cell;
struct Cell {
    word value[4]; // message data, length, capacity/kind and source site
    Cell *next;
    word account;
    unsigned char unwrap_detail[HIRSEL_ABORT_BYTES];
};
typedef struct { Cell *head, *tail; } Chain;
typedef struct Isolation Isolation;
struct Isolation {
    Isolation *parent;
    Chain saved;
    Cell *replacement;
    Cell **obligation;
    unsigned used;
    unsigned stack_limit;
};

static Cell startup_cell, *primary_cell, **obligation;
static Chain causes;
static Isolation *isolation;

static void reset_causes(void) {
    startup_cell = (Cell){0};
    primary_cell = &startup_cell;
    obligation = &primary_cell;
    causes = (Chain){0};
    isolation = 0;
}

static unsigned cell_kind(const Cell *cell) {
    word tag = cell->value[2];
    return tag < CAUSE_KIND_START ? 4 : (unsigned)(tag - CAUSE_KIND_START);
}

static void append_chain(Chain *chain, Chain added) {
    if (!added.head) return;
    if (chain->tail) chain->tail->next = added.head;
    else chain->head = added.head;
    chain->tail = added.tail;
}

static void record(word site, word data, word length, word tag, word account) {
    Cell *cell = *obligation;
    *obligation = 0;
    *cell = (Cell){.value = {data, length, tag, site}, .account = account};
    if (isolation && isolation->obligation == obligation) isolation->used = 1;
    append_chain(&causes, (Chain){cell,cell});
    invocation.status = 1;
}

static void cause(unsigned kind, word site) {
    record(site, 0, 0, CAUSE_KIND_START + kind, 0);
}

static void abort_memory(void *unused, uint64_t at, unsigned char *out, unsigned n) {
    (void)unused;
    __builtin_memcpy(out, (const unsigned char *)(uintptr_t)at, n);
}

static void record_unwrap(word site, addr value, const unsigned char *program) {
    cause(3, site);
    Cell *cell = causes.tail;
    cell->value[0] = (uintptr_t)cell->unwrap_detail;
    cell->value[1] = hirsel_abort_render(cell->unwrap_detail, program, value, 0, abort_memory);
}

static void drop_chain(Cell *cell) {
    while (cell) {
        Cell *next = cell->next;
        if (cell_kind(cell) == 4 && cell->value[2]) {
            addr ptr = cell->value[0];
            free_owned(ptr, owned_charge(ptr));
        }
        if (cell != &startup_cell) free_owned((uintptr_t)cell, CAUSE_CHARGE);
        cell = next;
    }
}

static unsigned isolate_enter(word *available) {
    Cell *spare = (Cell *)(uintptr_t)allocate(CAUSE_CHARGE, sizeof(Cell), _Alignof(Cell), 0, available);
    if (!spare) return 0;
    Isolation *scope = physical_alloc(sizeof(Isolation), _Alignof(Isolation), 0);
    if (!scope) return 0;
    *scope = (Isolation){.parent=isolation, .saved=causes, .replacement=spare,
                         .obligation=obligation, .stack_limit=invocation.stack_limit};
    isolation = scope;
    causes = (Chain){0};
    invocation.status = 0;
    return 1;
}

static void close_isolation(unsigned replace) {
    Isolation *scope = isolation;
    if (replace) *scope->obligation = scope->replacement;
    else free_owned((uintptr_t)scope->replacement, CAUSE_CHARGE);
    causes = scope->saved;
    isolation = scope->parent;
    invocation.stack_limit = scope->stack_limit;
    invocation.status = causes.head != 0;
    physical_free(owner((uintptr_t)scope));
}
