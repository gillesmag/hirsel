#include "hirsel_core_rt.h"
#include "hirsel_core_rt_host.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>
static void checkpoint(const char *s) {
    hirsel_core_memory_checkpoint((const uint8_t *)s, strlen(s));
}
static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg,
                     HirselCoreMainResult *result) {
    (void)cfg;
    void *region = hirsel_core_region_open(ctx);
    HirselCoreAllocation value = hirsel_core_region_alloc(ctx, region, 8, 8, 8, false);
    assert(value.pointer);
    checkpoint("allocated\n\"λ\"");
    hirsel_core_region_lower_charge(region, 0, 8, 0);
    checkpoint("trimmed");
    hirsel_core_region_close(region);
    checkpoint("closed");
    checkpoint("\xff\"");
    result->kind=0; result->exit=0;
    return 0;
}
static void diagnostic(void *state, const uint8_t *data, size_t len) {
    (void)state; fwrite(data, 1, len, stderr);
}
int main(int argc, char **argv) {
    bool below_startup = argc == 2 && strcmp(argv[1], "below-startup") == 0;
    assert(argc == 1 || below_startup);
    HirselCoreProcessConfig cfg = {.root_limit=below_startup ? 0 : 4096, .diagnostic=diagnostic};
    assert(hirsel_core_run(&cfg, entry)==(below_startup ? 103 : 0));
    size_t len;
    const uint8_t *report = hirsel_core_memory_report(&len);
    assert(fwrite(report,1,len,stdout)==len);
    return 0;
}
