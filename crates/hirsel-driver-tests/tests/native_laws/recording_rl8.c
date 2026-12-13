#include "fault_fixture.h"
#include <stdlib.h>

static struct HoldStep {
    unsigned call;
    bool after;
    uint8_t step;
    bool used;
} steps[32];
static size_t count, reached;
static unsigned calls;
extern bool hirsel_core_test_hold(uint8_t step);

static void point(uint8_t event, HirselCoreContext *ctx, HirselCoreTask *task, uint8_t detail) {
    (void)ctx;
    (void)task;
    (void)detail;
    bool after;
    switch (event) {
    case FAULT_BEFORE_CONN_SEND:
    case FAULT_BEFORE_CONN_RECEIVE:
    case FAULT_BEFORE_CHECK_CANCEL:
        after = false;
        break;
    case FAULT_AFTER_CONN_SEND:
    case FAULT_AFTER_CONN_RECEIVE:
    case FAULT_AFTER_CHECK_CANCEL:
        after = true;
        break;
    default:
        return;
    }
    for (size_t i = 0; i < count; ++i) {
        /* A parked receive and its sender may enter at the same ordinal. */
        if (!steps[i].used && steps[i].call == calls && steps[i].after == after) {
            steps[i].used = true;
            if (!hirsel_core_test_hold(steps[i].step)) abort();
            reached++;
        }
    }
    if (after) calls++;
}

uint8_t hirsel_fault_law_fixture_start(const HirselCoreOsConfig *input,
    const HirselCoreView *names, const HirselCoreSourceTable *sources, HirselCoreEntry entry, bool units, HirselFaultRun run, void *state) {
    (void)names;
    (void)sources;
    (void)entry;
    (void)units;
    if (input->args_len != 1) return 120;
    HirselCoreView script = input->args[0];
    if (script.len == 0 || script.data[0] != '1' || (script.len - 1) % 3 ||
        (script.len - 1) / 3 > sizeof steps / sizeof steps[0]) return 120;
    for (size_t i = 1; i < script.len; i += 3) {
        unsigned call = script.data[i] - 'A';
        unsigned after = script.data[i + 1] - '0';
        unsigned step = script.data[i + 2] - '0';
        if (call > 25 || after > 1 || step > 2) return 120;
        steps[count++] = (struct HoldStep){call, after != 0, (uint8_t)step, false};
    }
    if (!hirsel_fault_law_task_points(point)) return 120;
    HirselCoreOsConfig config = *input;
    config.args = NULL;
    config.args_len = 0;
    uint8_t status = run(state, &config);
    return status || reached == count ? status : 120;
}
