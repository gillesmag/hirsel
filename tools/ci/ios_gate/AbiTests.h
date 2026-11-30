#include <stddef.h>
#include "GateSymbols.h"
#include "Memory.h"
#include <stdint.h>

#define HIRSEL_HARNESS(name) __asm__(HIRSEL_HARNESS_PREFIX #name)

// These link to the archive's private, build-specific symbols. EMB-4 stays unchanged.
int32_t hirsel_embed_harness_manifest_fp(const uint8_t *manifest, size_t length, uint8_t *out)
    HIRSEL_HARNESS(hirsel_embed_harness_manifest_fp);
uint32_t hirsel_gate_workers(void);
void hirsel_embed_harness_measure_fibers(uint32_t enable)
    HIRSEL_HARNESS(hirsel_embed_harness_measure_fibers);
uint64_t hirsel_embed_harness_live_fibers(void)
    HIRSEL_HARNESS(hirsel_embed_harness_live_fibers);

// Frame Pipe controls, linked from the gate-only embed archives (`embed-gate`). Each takes the
// session handle's two fields and returns STOPPED for a stale handle.
typedef struct { uint64_t charge, held, peak; } hirsel_gate_bytes;
int32_t hirsel_embed_gate_pause_empty_recv(uint64_t generation, uint64_t session)
    HIRSEL_HARNESS(hirsel_embed_gate_pause_empty_recv);
int32_t hirsel_embed_gate_reads(uint64_t generation, uint64_t session, uint32_t open)
    HIRSEL_HARNESS(hirsel_embed_gate_reads);
int32_t hirsel_embed_gate_bytes(uint64_t generation, uint64_t session, uint32_t reset,
                                hirsel_gate_bytes *out)
    HIRSEL_HARNESS(hirsel_embed_gate_bytes);
int32_t hirsel_embed_gate_inject(uint64_t generation, uint64_t session, const uint8_t *ptr,
                                 size_t length)
    HIRSEL_HARNESS(hirsel_embed_gate_inject);
