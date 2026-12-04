/* Real compiled Hirsel place host harness for Slice 2 laws.
 *
 * Wraps the sourced native entries used with and without a Unit pool
 * so the real compiled Hirsel place program registers its OsConfig + entry thunk +
 * real native-Describe manifest JSON into the embed-slot `hirsel-core-rt` and then
 * executes every Slice 2 real-place scenario directly through `the Frame Pipe`.
 */
#define _GNU_SOURCE
#include "hirsel_core_rt_host.h"
#include "hirsel_core_rt_sites.h"
#include "pipe_peer.h"

#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

static _Atomic bool fail_next_write_at;

extern HirselCoreHostOutcome __real_hirsel_core_host_at(
    HirselCoreContext *, uint8_t, uint64_t, uint64_t, HirselCoreBuffer *, uint64_t);

HirselCoreHostOutcome __wrap_hirsel_core_host_at(
    HirselCoreContext *context, uint8_t op, uint64_t handle, uint64_t offset,
    HirselCoreBuffer *operand, uint64_t site) {
    enum { WRITE_AT = 38, IO_OTHER = 5 }; /* hirsel_core_rt_host.h */
    if (op == WRITE_AT && atomic_exchange(&fail_next_write_at, false)) {
        return (HirselCoreHostOutcome){ .error = { IO_OTHER, ENOSPC } };
    }
    return __real_hirsel_core_host_at(context, op, handle, offset, operand, site);
}

extern int32_t hirsel_embed_harness_register(
    const HirselCoreOsConfig *input,
    const HirselCoreView *names,
    const HirselCoreSourceTable *sources,
    HirselCoreEntry entry,
    const uint8_t *manifest_ptr,
    size_t manifest_len,
    uint8_t foreign_waits);

extern int32_t hirsel_embed_harness_manifest_fp(
    const uint8_t *manifest_ptr, size_t manifest_len, uint8_t out_32[32]);

/* Entry indices in `embed_place.hirsel` registration order:
 * 0: put(PutReq{key:u64, val:Bytes}) -> Result[u64, u64]
 * 1: get(u64) -> Option[Bytes]
 * 2: list_items(()) -> () [slot 0: items]
 * 3: chat(()) room
 * 4: write_dirs(Bytes) -> u64
 * 5: read_data(()) -> Bytes
 */
#define ENTRY_PUT 0
#define ENTRY_GET 1
#define ENTRY_LIST 2
#define ENTRY_CHAT 3
#define ENTRY_WRITE_DIRS 4
#define ENTRY_READ_DATA 5

static char reason[512];
static hirsel_buffer report = {(uint8_t *)reason, sizeof reason-1, 0};

static pipe_peer open_peer(hirsel_runtime rt) {
    pipe_peer p;
    FILE *f = fopen(getenv("HIRSEL_FIXTURE_HELLO"),"rb");
    assert(f);
    peer_open(&p,rt,f);
    fclose(f);
    return p;
}

/* Wire codecs matching Hirsel std.codec:
 * u64 = 8B LE, Bytes = u32 len LE + bytes.
 */
static size_t enc_put_req(uint8_t *buf, uint64_t key, const uint8_t *val, uint32_t vlen) {
    memcpy(buf, &key, 8);
    memcpy(buf + 8, &vlen, 4);
    if (vlen > 0) memcpy(buf + 12, val, vlen);
    return 12 + vlen;
}

static size_t enc_bytes(uint8_t *buf, const uint8_t *val, uint32_t vlen) {
    memcpy(buf, &vlen, 4);
    if (vlen > 0) memcpy(buf + 4, val, vlen);
    return 4 + vlen;
}

static void print_hex(const char *label, hirsel_bytes bytes) {
    printf("%s=", label);
    for (size_t i = 0; i < bytes.len; i++) {
        printf("%02x", bytes.ptr[i]);
    }
    printf("\n");
}

static hirsel_embed_config make_cfg(
    const uint8_t fp[32],
    const char *store_dir,
    const char *grants,
    const char *dir_bases,
    uint64_t n_place,
    uint64_t client_bytes)
{
    hirsel_embed_config c;
    memset(&c, 0, sizeof(c));
    c.size = (uint32_t)sizeof(c);
    c.abi = HIRSEL_EMBED_ABI;
    c.manifest_fp.ptr = fp;
    c.manifest_fp.len = 32;
    c.n_place = n_place;
    c.client_bytes = client_bytes;
    c.start_timeout_ms = 10000;
    c.grants.ptr = (const uint8_t *)grants;
    c.grants.len = strlen(grants);
    c.dir_bases.ptr = (const uint8_t *)dir_bases;
    c.dir_bases.len = strlen(dir_bases);
    c.store_dir.ptr = (const uint8_t *)store_dir;
    c.store_dir.len = strlen(store_dir);
    return c;
}

static uint8_t *read_file_all(const char *path, size_t *out_len) {
    FILE *f = fopen(path, "rb");
    assert(f != NULL);
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    assert(sz > 0);
    fseek(f, 0, SEEK_SET);
    uint8_t *buf = malloc((size_t)sz);
    assert(buf != NULL);
    assert(fread(buf, 1, (size_t)sz, f) == (size_t)sz);
    fclose(f);
    *out_len = (size_t)sz;
    return buf;
}

static uint8_t run_fixture(
    const HirselCoreOsConfig *input,
    const HirselCoreView *names,
    const HirselCoreSourceTable *sources,
    HirselCoreEntry entry)
{
    const char *manifest_path = getenv("HIRSEL_EMBED_MANIFEST");
    const char *mode = getenv("HIRSEL_EMBED_MODE");
    const char *store_dir = getenv("HIRSEL_EMBED_STORE");
    const char *grants = getenv("HIRSEL_EMBED_GRANTS");
    const char *dir_bases = getenv("HIRSEL_EMBED_DIR_BASES");
    assert(manifest_path && mode && store_dir && grants && dir_bases);

    size_t mlen = 0;
    uint8_t *mbytes = read_file_all(manifest_path, &mlen);
    assert(hirsel_embed_harness_register(input, names, sources, entry, mbytes, mlen, 0) == 0);
    uint8_t fp[32];
    assert(hirsel_embed_harness_manifest_fp(mbytes, mlen, fp) == 0);

    if (strcmp(mode, "m2-and-m2-target") == 0) {
        /* 1. Start, commit two rows, check Welcome.target (m2), immediate stop -> immediate start -> query! */
        hirsel_embed_config cfg = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt = { 0 };
        hirsel_status st = hirsel_embed_v3_start(&cfg, &rt, &report);
        if (st != HIRSEL_OK) {
            fprintf(stderr, "start1 failed st=%d reason=%s\n", st, reason);
            return 1;
        }
        pipe_peer s1 = open_peer(rt);

        uint8_t req[64];
        size_t n = enc_put_req(req, 1, (const uint8_t *)"alpha", 5);
        peer_call(&s1, ENTRY_PUT, 1, (hirsel_bytes){ req, n }, 5000);
        print_hex("put1", peer_outcome(&s1));

        printf("welcome_target=%s\n", s1.target);

        n = enc_put_req(req, 2, (const uint8_t *)"beta", 4);
        peer_call(&s1, ENTRY_PUT, 1, (hirsel_bytes){ req, n }, 5000);
        print_hex("put2", peer_outcome(&s1));

        assert(hirsel_embed_v3_hangup(s1.session) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(rt, &report) == HIRSEL_OK);

        /* Immediate restart on same store_dir: zero writer-lock wait! */
        hirsel_embed_config cfg2 = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt2 = { 0 };
        st = hirsel_embed_v3_start(&cfg2, &rt2, &report);
        if (st != HIRSEL_OK) {
            fprintf(stderr, "immediate restart failed st=%d reason=%s\n", st, reason);
            return 2;
        }
        pipe_peer s2 = open_peer(rt2);

        uint64_t k1 = 1, k2 = 2, k999 = 999;
        peer_call(&s2, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k1, 8 }, 5000);
        print_hex("get1", peer_outcome(&s2));

        peer_call(&s2, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k2, 8 }, 5000);
        print_hex("get2", peer_outcome(&s2));

        peer_call(&s2, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k999, 8 }, 5000);
        print_hex("get999", peer_outcome(&s2));

        assert(hirsel_embed_v3_hangup(s2.session) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(rt2, &report) == HIRSEL_OK);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "m2-crash-and-reopen") == 0) {
        /* Fork child: commits key 10 ("before-kill"), starts key 11, gets SIGKILLed without stop! */
        int pipefd[2];
        assert(pipe(pipefd) == 0);
        pid_t pid = fork();
        assert(pid >= 0);
        if (pid == 0) {
            close(pipefd[0]);
            hirsel_embed_config cfg = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
            hirsel_runtime rt = { 0 };
            assert(hirsel_embed_v3_start(&cfg, &rt, &report) == HIRSEL_OK);
            pipe_peer sc = open_peer(rt);

            uint8_t req[64];
            size_t n = enc_put_req(req, 10, (const uint8_t *)"before-kill", 11);
            peer_call(&sc, ENTRY_PUT, 1, (hirsel_bytes){ req, n }, 5000);
            (void)peer_outcome(&sc);

            /* Notify parent that key 10 is acknowledged, then fire key 11 and pause to be SIGKILLed! */
            char b = 'K';
            assert(write(pipefd[1], &b, 1) == 1);
            n = enc_put_req(req, 11, (const uint8_t *)"maybe-after", 11);
            peer_call(&sc, ENTRY_PUT, 1, (hirsel_bytes){ req, n }, 5000);
            for (;;) pause();
        }
        close(pipefd[1]);
        char ack = 0;
        assert(read(pipefd[0], &ack, 1) == 1 && ack == 'K');
        close(pipefd[0]);
        assert(kill(pid, SIGKILL) == 0);
        int status = 0;
        assert(waitpid(pid, &status, 0) == pid);
        assert(WIFSIGNALED(status) && WTERMSIG(status) == SIGKILL);

        /* Reopen store after SIGKILL: key 10 MUST survive, key 11 must be absent or wholly "maybe-after". */
        hirsel_embed_config cfg2 = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt2 = { 0 };
        hirsel_status st = hirsel_embed_v3_start(&cfg2, &rt2, &report);
        if (st != HIRSEL_OK) {
            fprintf(stderr, "reopen after SIGKILL failed st=%d reason=%s\n", st, reason);
            return 3;
        }
        pipe_peer s2 = open_peer(rt2);
        uint64_t k10 = 10, k11 = 11;
        peer_call(&s2, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k10, 8 }, 5000);
        print_hex("crash_get10", peer_outcome(&s2));
        peer_call(&s2, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k11, 8 }, 5000);
        print_hex("crash_get11", peer_outcome(&s2));
        assert(hirsel_embed_v3_hangup(s2.session) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(rt2, &report) == HIRSEL_OK);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "m2-corrupt-refused") == 0) {
        hirsel_embed_config cfg = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt = { 77 };
        hirsel_status st = hirsel_embed_v3_start(&cfg, &rt, &report);
        printf("corrupt_status=%d gen=%llu reason=%s\n", st, (unsigned long long)rt.generation, reason);
        assert(st == HIRSEL_REFUSED);
        assert(rt.generation == 0);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "m11-real-capacity") == 0) {
        /* 1. Too small n_place -> HIRSEL_REFUSED + sync ended with PlaceCapacity(Room), *out == 0 */
        hirsel_embed_config cfg_small = make_cfg(fp, store_dir, grants, dir_bases, 1024ULL, 2ULL << 20);
        hirsel_runtime rt1 = { 55 };
        hirsel_status st = hirsel_embed_v3_start(&cfg_small, &rt1, &report);
        fprintf(stderr, "small_status=%d gen=%llu reason=%s\n", st, (unsigned long long)rt1.generation, reason);
        fflush(stderr);
        assert(st == HIRSEL_REFUSED);
        assert(rt1.generation == 0);
        assert(strstr(reason, "PlaceCapacity") != NULL);

        /* 2. Subsequent start at fitting n_place succeeds cleanly! */
        hirsel_embed_config cfg_ok = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt2 = { 0 };
        assert(hirsel_embed_v3_start(&cfg_ok, &rt2, &report) == HIRSEL_OK);
        assert(rt2.generation > 0);
        assert(hirsel_embed_v3_stop(rt2, &report) == HIRSEL_OK);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "m4-dirs-write") == 0) {
        hirsel_embed_config cfg = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt = { 0 };
        hirsel_status st = hirsel_embed_v3_start(&cfg, &rt, &report);
        if (st != HIRSEL_OK) {
            fprintf(stderr, "m4-dirs-write start failed st=%d reason=%s\n", st, reason);
            return 4;
        }
        pipe_peer s = open_peer(rt);
        uint8_t req[64];
        size_t n = enc_bytes(req, (const uint8_t *)"persisted-v1", 12);
        peer_call(&s, ENTRY_WRITE_DIRS, 1, (hirsel_bytes){ req, n }, 5000);
        print_hex("write_dirs", peer_outcome(&s));
        assert(hirsel_embed_v3_hangup(s.session) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(rt, &report) == HIRSEL_OK);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "m4-dirs-read") == 0) {
        hirsel_embed_config cfg = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt = { 0 };
        assert(hirsel_embed_v3_start(&cfg, &rt, &report) == HIRSEL_OK);
        pipe_peer s = open_peer(rt);
        peer_call(&s, ENTRY_READ_DATA, 1, (hirsel_bytes){ NULL, 0 }, 5000);
        print_hex("read_data", peer_outcome(&s));
        assert(hirsel_embed_v3_hangup(s.session) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(rt, &report) == HIRSEL_OK);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "m4-refused") == 0) {
        hirsel_embed_config cfg = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt = { 99 };
        hirsel_status st = hirsel_embed_v3_start(&cfg, &rt, &report);
        printf("refused_status=%d gen=%llu reason=%s\n", st, (unsigned long long)rt.generation, reason);
        assert(st == HIRSEL_REFUSED && rt.generation == 0);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "m2-transient-poison") == 0) {
        /* A failed journal write poisons the open store. Restart must recover key 20. */
        hirsel_embed_config cfg1 = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt1 = { 0 };
        assert(hirsel_embed_v3_start(&cfg1, &rt1, &report) == HIRSEL_OK);
        pipe_peer s1 = open_peer(rt1);

        uint8_t req[64];
        size_t n = enc_put_req(req, 20, (const uint8_t *)"durable", 7);
        peer_call(&s1, ENTRY_PUT, 1, (hirsel_bytes){ req, n }, 5000);
        (void)peer_outcome(&s1);

        /* Fail one WriteAt before the host chooses a syscall or an io_uring entry. */
        atomic_store(&fail_next_write_at, true);
        n = enc_put_req(req, 21, (const uint8_t *)"poison-trigger", 14);
        peer_call(&s1, ENTRY_PUT, 1, (hirsel_bytes){ req, n }, 5000);
        hirsel_status received;
        while ((received = peer_read(&s1)) == HIRSEL_OK) {}
        assert(received == HIRSEL_ENDED);
        assert(!atomic_load(&fail_next_write_at));
        assert(hirsel_embed_v3_hangup(s1.session) == HIRSEL_OK);

        /* Peer EOF can arrive before the generation publishes its end. Wait for
         * dial to observe that end under the host subprocess's existing timeout. */
        for (;;) {
            hirsel_session probe = { 0 };
            uint64_t max_frame;
            hirsel_status status = hirsel_embed_v3_dial(rt1, (hirsel_bytes){0}, &max_frame, &probe);
            if (status == HIRSEL_ENDED) break;
            assert(status == HIRSEL_OK || status == HIRSEL_FULL);
            if (status == HIRSEL_OK) {
                assert(hirsel_embed_v3_hangup(probe) == HIRSEL_OK);
            }
            usleep(1000);
        }
        assert(hirsel_embed_v3_stop(rt1, &report) == HIRSEL_OK);
        assert(report.len >= 8 && word32(report.ptr) == HIRSEL_END_PLACE_FAILED);

        /* Reopen cleanly on same store_dir: transient poison MUST NOT persist, key 20 intact! */
        hirsel_embed_config cfg2 = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt2 = { 0 };
        hirsel_status st2 = hirsel_embed_v3_start(&cfg2, &rt2, &report);
        if (st2 != HIRSEL_OK) {
            fprintf(stderr, "restart after transient poison failed st=%d reason=%s\n", st2, reason);
            return 5;
        }
        pipe_peer s2 = open_peer(rt2);
        uint64_t k20 = 20;
        peer_call(&s2, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k20, 8 }, 5000);
        print_hex("poison_get20", peer_outcome(&s2));
        assert(hirsel_embed_v3_hangup(s2.session) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(rt2, &report) == HIRSEL_OK);
        printf("OK\n");
        return 0;
    }

    if (strcmp(mode, "diff-embed") == 0) {
        hirsel_embed_config cfg = make_cfg(fp, store_dir, grants, dir_bases, 16ULL << 20, 2ULL << 20);
        hirsel_runtime rt = { 0 };
        assert(hirsel_embed_v3_start(&cfg, &rt, &report) == HIRSEL_OK);
        pipe_peer s = open_peer(rt);

        uint8_t req[64];
        size_t n = enc_put_req(req, 100, (const uint8_t *)"diff-hello", 10);
        peer_call(&s, ENTRY_PUT, 1, (hirsel_bytes){ req, n }, 5000);
        print_hex("diff_put100", peer_outcome(&s));

        uint64_t k100 = 100, k999 = 999;
        peer_call(&s, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k100, 8 }, 5000);
        print_hex("diff_get100", peer_outcome(&s));

        peer_call(&s, ENTRY_GET, 1, (hirsel_bytes){ (const uint8_t *)&k999, 8 }, 5000);
        print_hex("diff_get999", peer_outcome(&s));

        assert(hirsel_embed_v3_hangup(s.session) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(rt, &report) == HIRSEL_OK);
        printf("OK\n");
        return 0;
    }

    fprintf(stderr, "unknown HIRSEL_EMBED_MODE=%s\n", mode);
    return 99;
}

uint8_t __wrap_hirsel_core_os_run_with_sources(
    const HirselCoreOsConfig *input,
    const HirselCoreView *names,
    const HirselCoreSourceTable *sources,
    HirselCoreEntry entry)
{
    return run_fixture(input, names, sources, entry);
}

uint8_t __wrap_hirsel_core_os_run_with_units(
    const HirselCoreOsConfig *input,
    const HirselCoreView *names,
    const HirselCoreSourceTable *sources,
    HirselCoreEntry entry,
    bool omit_digest)
{
    (void)omit_digest;
    return run_fixture(input, names, sources, entry);
}
