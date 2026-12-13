#include "hirsel_core_rt.h"
#include "hirsel_core_rt_host.h"
#include "hirsel_core_rt_sites.h"
#include <assert.h>
#include <inttypes.h>
#include <stdio.h>
static uint64_t events[256], last_releases;
static void event(void *state, HirselCoreEvent value) {
    (void)state; events[value.kind]++;
    if (value.kind == HIRSEL_CORE_EVENT_ARC_RELEASE && value.value == 1) last_releases++;
}
uint8_t __wrap_hirsel_core_os_run_with_sources(const HirselCoreOsConfig *source,
                                             const HirselCoreView *names,
                                             const HirselCoreSourceTable *sources,
                                             HirselCoreEntry entry) {
    (void)names;
    assert(source->directories_len == 0);
    HirselCoreOpenProcess opened = hirsel_core_os_process_new(source);
    assert(opened.process);
    hirsel_core_os_process_set_sources(opened.process, sources);
    HirselCoreProcessConfig cfg = *hirsel_core_os_process_config(opened.process);
    cfg.scheduler.event = event;
    uint8_t status = hirsel_core_run(&cfg, entry);
    hirsel_core_os_process_free(opened.process);
    assert(events[HIRSEL_CORE_EVENT_ARC_NEW] == 8512 && events[HIRSEL_CORE_EVENT_ARC_SHARE] == 512 &&
           events[HIRSEL_CORE_EVENT_ARC_RELEASE] == 9024 && events[HIRSEL_CORE_EVENT_ARC_UNWRAP] == 0);
    assert(last_releases == 8512);
    fprintf(stderr, "Arc events new=%" PRIu64 " share=%" PRIu64 " release=%" PRIu64 " last=%" PRIu64 "\n",
            events[HIRSEL_CORE_EVENT_ARC_NEW], events[HIRSEL_CORE_EVENT_ARC_SHARE],
            events[HIRSEL_CORE_EVENT_ARC_RELEASE], last_releases);
    return status;
}
