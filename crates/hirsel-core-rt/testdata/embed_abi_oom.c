/* Slice 2 M3 link-wrapped allocator refusal harness (-Wl,--wrap=malloc,--wrap=exit,--wrap=_exit).
 * Proves a refusing C allocator returns HIRSEL_HOST_MEMORY (11), distinct from HIRSEL_FULL (10),
 * sends nothing, never calls exit/_exit, and leaves the runtime healthy afterwards.
 */
#define _GNU_SOURCE
#include "hirsel_embed.h"

#include <assert.h>
#include <errno.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

extern void *__real_malloc(size_t size);
extern void __real_exit(int status) __attribute__((noreturn));
extern void __real__exit(int status) __attribute__((noreturn));

extern void embed_abi_fixture_init(void);
extern void embed_abi_fixture_set_mode(int32_t mode);
extern void embed_abi_fixture_manifest_fp(uint8_t out_32[32]);

/* Two max frames, both dial inboxes, one chunk, mask header, control and End. */
#define PIPE_CHARGE (2ULL*524288 + (64+8*24+65536) + (64+16) + 16384 + 14 + (125+125+14) + 8192)
#define TARGET_ALLOC_SIZE 4097ULL

static _Atomic int g_no_exit = 0;
static _Atomic int g_fail_target_malloc = 0;

void __wrap_exit(int status) {
    if (atomic_load_explicit(&g_no_exit, memory_order_acquire)) {
        const char msg[] = "FORBIDDEN exit() in embed_abi_oom\n";
        (void)write(2, msg, sizeof(msg) - 1);
        abort();
    }
    __real_exit(status);
}

void __wrap__exit(int status) {
    if (atomic_load_explicit(&g_no_exit, memory_order_acquire)) {
        const char msg[] = "FORBIDDEN _exit() in embed_abi_oom\n";
        (void)write(2, msg, sizeof(msg) - 1);
        abort();
    }
    __real__exit(status);
}

void *__wrap_malloc(size_t size) {
    if (size == TARGET_ALLOC_SIZE &&
        atomic_load_explicit(&g_fail_target_malloc, memory_order_acquire)) {
        int expected = 1;
        if (atomic_compare_exchange_strong_explicit(
                &g_fail_target_malloc, &expected, 0,
                memory_order_acq_rel, memory_order_acquire)) {
            errno = ENOMEM;
            return NULL;
        }
    }
    return __real_malloc(size);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *store = argv[1];
    embed_abi_fixture_init();
    embed_abi_fixture_set_mode(0);
    atomic_store_explicit(&g_no_exit, 1, memory_order_release);

    uint8_t fp[32];
    embed_abi_fixture_manifest_fp(fp);

    hirsel_embed_config cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.size = (uint32_t)sizeof(cfg);
    cfg.abi = HIRSEL_EMBED_ABI;
    cfg.manifest_fp.ptr = fp;
    cfg.manifest_fp.len = 32;
    cfg.n_place = 16ULL << 20;
    cfg.client_bytes = PIPE_CHARGE - 1;
    cfg.start_timeout_ms = 2000;
    cfg.store_dir.ptr = (const uint8_t *)store;
    cfg.store_dir.len = strlen(store);
    uint8_t terminal[256];
    hirsel_buffer info = { terminal, sizeof terminal, 0 };
    hirsel_runtime rt = {0};
    assert(hirsel_embed_v3_start(&cfg, &rt, &info) == HIRSEL_REFUSED);
    assert(info.len == strlen("ClientBytesTooSmall") && !memcmp(terminal,"ClientBytesTooSmall",info.len));
    cfg.client_bytes = PIPE_CHARGE;
    assert(hirsel_embed_v3_start(&cfg, &rt, &info) == HIRSEL_OK);
    hirsel_session session, second;
    uint64_t max, seq = 0;
    uint32_t ready;
    assert(hirsel_embed_v3_dial(rt, (hirsel_bytes){0}, &max, &session) == HIRSEL_OK);
    assert(max == 524288);
    assert(hirsel_embed_v3_dial(rt, (hirsel_bytes){0}, &max, &second) == HIRSEL_FULL);
    uint8_t payload[TARGET_ALLOC_SIZE - 14];
    memset(payload, 0xAB, sizeof payload);
    atomic_store(&g_fail_target_malloc, 1);
    assert(hirsel_embed_v3_send(session, (hirsel_bytes){payload,sizeof payload}) == HIRSEL_HOST_MEMORY);
    assert(atomic_load(&g_fail_target_malloc) == 0);
    assert(hirsel_embed_v3_send(session, (hirsel_bytes){payload,sizeof payload}) == HIRSEL_OK);
    uint8_t copy[sizeof payload];
    hirsel_buffer frame = { copy, 1, 0 };
    hirsel_status got;
    while ((got = hirsel_embed_v3_recv(session, &frame)) == HIRSEL_AGAIN) {
        assert(hirsel_embed_v3_wait(session, HIRSEL_READY_RECV, seq, 5000, &seq, &ready) == HIRSEL_OK);
    }
    assert(got == HIRSEL_TOO_SMALL && frame.len == sizeof payload);
    frame.cap = sizeof copy;
    assert(hirsel_embed_v3_recv(session, &frame) == HIRSEL_OK);
    assert(hirsel_embed_v3_recv(session, &frame) == HIRSEL_AGAIN);
    assert(hirsel_embed_v3_hangup(session) == HIRSEL_OK);
    assert(hirsel_embed_v3_stop(rt, &info) == HIRSEL_OK);
    assert(memcmp(copy,payload,sizeof copy) == 0);
    assert(hirsel_embed_v3_send(session,(hirsel_bytes){0}) == HIRSEL_STOPPED);
    atomic_store(&g_no_exit, 0);
    puts("EMBED_ABI_OOM_OK");
    return 0;
}
