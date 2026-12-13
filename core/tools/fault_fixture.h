#ifndef HIRSEL_FAULT_FIXTURE_H
#define HIRSEL_FAULT_FIXTURE_H
#include "hirsel_core_rt_host.h"
#include "hirsel_core_rt_sites.h"
#include "hirsel_core_rt_tasks.h"

typedef uint8_t (*HirselFaultRun)(void *, const HirselCoreOsConfig *);
uint8_t hirsel_fault_law_fixture_start(const HirselCoreOsConfig *,
    const HirselCoreView *, const HirselCoreSourceTable *, HirselCoreEntry, bool units, HirselFaultRun, void *);

enum HirselFaultPoint {
    FAULT_TASK_SPAWNED,
    FAULT_HELPER_SPAWNED,
    FAULT_BEFORE_CHANNEL_SEND,
    FAULT_BEFORE_CHANNEL_RECEIVE,
    FAULT_BEFORE_JOIN,
    FAULT_AFTER_CONN_SEND,
    FAULT_BEFORE_HOST_OP,
    FAULT_BEFORE_HOST_AT,
    FAULT_BEFORE_HOST_STAT,
    FAULT_BEFORE_HOST_RENAME,
    FAULT_AFTER_CHANNEL_SEND,
    FAULT_AFTER_CHANNEL_RECEIVE,
    FAULT_TASK_CANCEL,
    FAULT_BEFORE_CONN_SEND,
    FAULT_BEFORE_CONN_RECEIVE,
    FAULT_AFTER_CONN_RECEIVE,
    FAULT_BEFORE_CHECK_CANCEL,
    FAULT_AFTER_CHECK_CANCEL,
};
bool hirsel_fault_law_task_points(void (*)(uint8_t, HirselCoreContext *, HirselCoreTask *, uint8_t));
HirselCoreContext *hirsel_fault_law_current_context(void);
enum HirselFaultSite {
    FAULT_SPAWN_SITE,
    FAULT_CHANNEL_SITE,
    FAULT_FINALIZER_SITE,
};
bool hirsel_fault_law_site_points(void (*)(uint8_t, uint64_t, bool));
#endif
