#include "fault_fixture.h"
#include <stdio.h>

extern uint8_t hirsel_core_test_run_scripted(const HirselCoreProcessConfig *, HirselCoreEntry, uint64_t);

static struct Trace {
    uint64_t hash, events, refusals;
    size_t count, release_limit;
    char releases[129];
} trace;
static uint64_t seed;

static void event(void *state, HirselCoreEvent e) {
    struct Trace *t = state;
    if (t->release_limit) {
        if (e.kind == HIRSEL_CORE_EVENT_CAPACITY) t->refusals++;
        if (t->refusals && e.kind == HIRSEL_CORE_EVENT_ARC_RELEASE && t->count < t->release_limit)
            t->releases[t->count++] = '0' + e.value;
    } else {
        uint64_t words[] = {e.kind, e.task, e.object, e.value};
        for (size_t i = 0; i < sizeof words / sizeof words[0]; i++)
            t->hash = (t->hash ^ words[i]) * 1099511628211u;
        t->events++;
    }
}

static uint8_t run_seeded(const HirselCoreProcessConfig *cfg, HirselCoreEntry entry) {
    return hirsel_core_test_run_scripted(cfg, entry, seed);
}

static uint8_t run(const HirselCoreOsConfig *input, const HirselCoreSourceTable *sources,
    HirselCoreEntry entry, bool units, bool seeded) {
    HirselCoreOpenProcess open = hirsel_core_os_process_new(input);
    if (!open.process) return HIRSEL_CORE_NOT_STARTED;
    hirsel_core_os_process_set_sources(open.process, sources);
    HirselCoreProcessConfig cfg = *hirsel_core_os_process_config(open.process);
    cfg.scheduler.state = &trace;
    cfg.scheduler.event = event;
    uint8_t status = units
        ? hirsel_core_os_run_config_with_units(input, &cfg, entry, seeded ? run_seeded : NULL)
        : seeded ? run_seeded(&cfg, entry) : hirsel_core_run(&cfg, entry);
    hirsel_core_os_process_free(open.process);
    return status;
}

static bool number(HirselCoreView arg, uint64_t *value) {
    if (!arg.len || arg.len > 20) return false;
    *value = 0;
    for (size_t i = 0; i < arg.len; i++) {
        unsigned digit = arg.data[i] - '0';
        if (digit > 9 || *value > (UINT64_MAX - digit) / 10) return false;
        *value = *value * 10 + digit;
    }
    return true;
}

uint8_t hirsel_fault_law_fixture_start(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry, bool units, HirselFaultRun next, void *next_state) {
    (void)next;
    (void)next_state;
    (void)names;
    if (input->args_len != 2) return 120;
    uint64_t seeds, max;
    if (!number(input->args[0], &seeds) || !number(input->args[1], &max) || seeds > 32)
        return 120;
    HirselCoreOsConfig cfg = *input;
    cfg.args = NULL;
    cfg.args_len = 0;
    if (!seeds) {
        if (!max || max >= sizeof trace.releases) return 120;
        trace.release_limit = (size_t)max;
        uint8_t status = run(&cfg, sources, entry, units, false);
        dprintf(2, "Arc releases after %llu capacity refusals: %s\n",
                (unsigned long long)trace.refusals, trace.releases);
        return status;
    }
    uint64_t first = 0, distinct = 0;
    for (seed = 1; seed <= seeds; seed++) {
        trace.hash = 14695981039346656037u;
        trace.events = 0;
        uint8_t status = run(&cfg, sources, entry, units, true);
        if (status) {
            dprintf(2, "schedule seed %llu: status %u\n", (unsigned long long)seed, status);
            return status;
        }
        if (trace.events > max) {
            dprintf(2, "schedule seed %llu: %llu events, more than %llu\n", (unsigned long long)seed,
                    (unsigned long long)trace.events, (unsigned long long)max);
            return 104;
        }
        if (seed == 1) first = trace.hash;
        else if (trace.hash != first) distinct++;
    }
    if (seeds > 1 && !distinct) {
        dprintf(2, "schedule: all %llu seeds produced one event stream\n", (unsigned long long)seeds);
        return 104;
    }
    return 0;
}
