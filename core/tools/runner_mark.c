#include "hirsel_core_rt.h"
#include "hirsel_core_rt_host.h"
static unsigned marks;
// Runner's Serve and Front loops check cancellation every turn; count only the task spawned with MARK_SPAWN_BYTES.
#ifdef MARK_SPAWN_BYTES
static uint64_t marked_task;
static unsigned marked_spawns;
#endif
static void event(void *state, HirselCoreEvent e) {
    (void)state;
#ifdef MARK_SPAWN_BYTES
    if (e.kind == HIRSEL_CORE_EVENT_SPAWN && e.value == (uint64_t)MARK_SPAWN_BYTES
            && __atomic_fetch_add(&marked_spawns, 1, __ATOMIC_SEQ_CST) == 0)
        __atomic_store_n(&marked_task, e.object, __ATOMIC_SEQ_CST);
    if (e.kind != HIRSEL_CORE_EVENT_CHECK_CANCEL || __atomic_load_n(&marked_spawns, __ATOMIC_SEQ_CST) == 0
            || e.task != __atomic_load_n(&marked_task, __ATOMIC_SEQ_CST)) return;
#else
    if (e.kind != HIRSEL_CORE_EVENT_CHECK_CANCEL) return;
#endif
    if (__atomic_fetch_add(&marks, 1, __ATOMIC_SEQ_CST) == 0)
        hirsel_core_memory_checkpoint((const uint8_t *)"subscribed", 10);
}
static uint8_t run_marked(const HirselCoreOsConfig *input, const HirselCoreSourceTable *sources,
    HirselCoreEntry entry, int with_units) {
    HirselCoreOpenProcess open = hirsel_core_os_process_new(input);
    if (!open.process) return HIRSEL_CORE_NOT_STARTED;
    hirsel_core_os_process_set_sources(open.process, sources);
    HirselCoreProcessConfig cfg = *hirsel_core_os_process_config(open.process);
    cfg.scheduler.event = event;
    uint8_t status = with_units
        ? hirsel_core_os_run_config_with_units(input, &cfg, entry, NULL)
        : hirsel_core_run(&cfg, entry);
    hirsel_core_os_process_free(open.process);
    if (status) return status;
#ifdef MARK_SPAWN_BYTES
    if (marked_spawns != 1) return 105;
#endif
    return marks == 1 ? 0 : 105;
}
uint8_t __wrap_hirsel_core_os_run_with_sources(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry) {
    (void)names;
    return run_marked(input, sources, entry, 0);
}
uint8_t __wrap_hirsel_core_os_run_with_units(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry,
    bool omit_digest) {
    (void)names; (void)omit_digest;
    return run_marked(input, sources, entry, 1);
}
