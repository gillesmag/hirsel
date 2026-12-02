/* C pointer lifetimes and send/wait/hangup/stop races, including sized prefix reads. */
#define _GNU_SOURCE
#include "hirsel_embed.h"
#include <assert.h>
#include <pthread.h>
#include <sched.h>
#include <stdlib.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
extern void embed_abi_fixture_init(void);
extern void embed_abi_fixture_wait_for_stop(void);
extern void embed_abi_fixture_release_peer(void);
extern void embed_abi_fixture_set_mode(int32_t);
extern void embed_abi_fixture_manifest_fp(uint8_t *);
/* Apple gate Pipe controls (`embed-gate`), linked through the fixture's gate runtime. */
typedef struct { uint64_t charge, held, peak; } gate_bytes;
extern hirsel_status hirsel_embed_gate_bytes(uint64_t, uint64_t, uint32_t, gate_bytes *);
typedef struct { pthread_barrier_t *barrier; hirsel_session session; } thread_arg;
static void *sender(void *ptr) {
    thread_arg *arg = ptr;
    pthread_barrier_wait(arg->barrier);
    uint8_t payload[] = {1,2,3};
    for (;;) {
        hirsel_status status = hirsel_embed_v3_send(arg->session, (hirsel_bytes){payload, sizeof payload});
        if (status == HIRSEL_STOPPED || status == HIRSEL_ENDED) return NULL;
        assert(status == HIRSEL_OK || status == HIRSEL_AGAIN);
    }
}
static void *waiter(void *ptr) {
    thread_arg *arg = ptr;
    uint64_t sequence = 0;
    uint32_t ready = 0;
    pthread_barrier_wait(arg->barrier);
    for (;;) {
        hirsel_status status = hirsel_embed_v3_wait(arg->session, HIRSEL_READY_END, sequence, 60000, &sequence, &ready);
        if (status == HIRSEL_ENDED || status == HIRSEL_STOPPED) return NULL;
        assert(status == HIRSEL_OK);
    }
}
static hirsel_status receive(hirsel_session session, hirsel_buffer *out) {
    uint64_t seq = 0;
    uint32_t ready;
    hirsel_status status;
    while ((status = hirsel_embed_v3_recv(session, out)) == HIRSEL_AGAIN) {
        status = hirsel_embed_v3_wait(session, HIRSEL_READY_RECV, seq, 5000, &seq, &ready);
        assert(status == HIRSEL_OK || status == HIRSEL_ENDED);
    }
    return status;
}

static uint32_t read_word(const uint8_t *bytes) {
    return (uint32_t)bytes[0] | (uint32_t)bytes[1] << 8 |
           (uint32_t)bytes[2] << 16 | (uint32_t)bytes[3] << 24;
}

typedef struct { hirsel_runtime runtime; atomic_int returned; } stop_arg;
static void *stopper(void *ptr) {
    stop_arg *arg = ptr;
    uint8_t bytes[8];
    hirsel_buffer end = {bytes, sizeof bytes, 0};
    assert(hirsel_embed_v3_stop(arg->runtime, &end) == HIRSEL_OK);
    atomic_store(&arg->returned, 1);
    return NULL;
}

static hirsel_session redial(hirsel_runtime runtime) {
    hirsel_session next;
    uint64_t max;
    hirsel_status status;
    do {
        status = hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &max, &next);
        if (status == HIRSEL_FULL) sched_yield();
    } while (status == HIRSEL_FULL);
    assert(status == HIRSEL_OK);
    return next;
}

static void protocol_cases(hirsel_embed_config *config, hirsel_buffer *info) {
    hirsel_runtime runtime, duplicate;
    hirsel_session session;
    uint64_t maximum, seq;
    uint32_t flags;
    struct { hirsel_embed_config config; uint64_t tail; } extended = {*config, 1};
    extended.config.size = sizeof extended;
    assert(hirsel_embed_v3_start(&extended.config, &runtime, info) == HIRSEL_ABI_MISMATCH);
    extended.tail = 0;
    assert(hirsel_embed_v3_start(&extended.config, &runtime, info) == HIRSEL_OK);
    assert(hirsel_embed_v3_stop(runtime, info) == HIRSEL_OK);
    for (int mode = 7; mode <= 8; ++mode) {
        embed_abi_fixture_set_mode(mode);
        hirsel_embed_config timed = *config;
        timed.start_timeout_ms = 50;
        assert(hirsel_embed_v3_start(&timed, &runtime, info) == HIRSEL_REFUSED);
        assert(!runtime.generation && info->len == 13 && !memcmp(info->ptr,"PlaceTimedOut",13));
    }
    embed_abi_fixture_set_mode(9);
    assert(hirsel_embed_v3_start(config, &runtime, info) == HIRSEL_OK);
    assert(hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &maximum, &session) == HIRSEL_OK);
    assert(receive(session,info) == HIRSEL_ENDED && info->len == 8);
    assert(read_word(info->ptr) == HIRSEL_END_REFUSED && read_word(info->ptr+4) == 503);
    assert(hirsel_embed_v3_hangup(session) == HIRSEL_OK);
    session = redial(runtime);
    assert(receive(session, info) == HIRSEL_ENDED && read_word(info->ptr+4) == 503);
    assert(hirsel_embed_v3_stop(runtime,info) == HIRSEL_OK);
    embed_abi_fixture_set_mode(10);
    hirsel_embed_config foreign = *config;
    foreign.grants = (hirsel_bytes){(const uint8_t *)"Foreign\n", 8};
    assert(hirsel_embed_v3_start(&foreign, &runtime, info) == HIRSEL_OK);
    embed_abi_fixture_wait_for_stop(); /* The foreign helper is inside its C call. */
    assert(hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &maximum, &session) == HIRSEL_OK);
    stop_arg arg = {.runtime=runtime};
    pthread_t thread;
    assert(pthread_create(&thread,NULL,stopper,&arg)==0);
    seq = 0;
    hirsel_status stopped;
    do {
        stopped = hirsel_embed_v3_wait(session, HIRSEL_READY_END,seq,5000,&seq,&flags);
        assert(stopped == HIRSEL_OK || stopped == HIRSEL_ENDED || stopped == HIRSEL_STOPPED);
    } while (stopped == HIRSEL_OK);
    assert(!atomic_load(&arg.returned));
    assert(hirsel_embed_v3_stop(runtime,info) == HIRSEL_STOPPED);
    embed_abi_fixture_release_peer();
    pthread_join(thread,NULL);
    assert(atomic_load(&arg.returned));
    embed_abi_fixture_set_mode(2);
    assert(hirsel_embed_v3_start(config, &runtime, info) == HIRSEL_REFUSED);
    assert(!runtime.generation && info->len > 0);
    embed_abi_fixture_set_mode(0);
    uint64_t budget = config->client_bytes;
    config->client_bytes = 0;
    assert(hirsel_embed_v3_start(config, &runtime, info) == HIRSEL_REFUSED);
    config->client_bytes = budget;
    for (int mode = 11; mode <= 18; ++mode) {
        embed_abi_fixture_set_mode(mode);
        hirsel_embed_config sized = *config;
        if (mode == 15) sized.client_bytes *= 2; /* Two pipes for the command-order barrier. */
        assert(hirsel_embed_v3_start(&sized, &runtime, info) == HIRSEL_OK);
        assert(hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &maximum, &session) == HIRSEL_OK);
        if (mode == 11 || mode == 15) {
            seq = 0;
            do {
                assert(hirsel_embed_v3_wait(session,HIRSEL_READY_RECV,seq,5000,&seq,&flags) == HIRSEL_OK);
            } while (!(flags & HIRSEL_READY_RECV));
            // Leave the staged head unread while send and its waiter see the closed writer.
            if (mode == 11) {
                assert(hirsel_embed_v3_send(session,(hirsel_bytes){0}) == HIRSEL_OK);
            } else {
                uint8_t *frame = calloc(maximum, 1);
                assert(frame);
                assert(hirsel_embed_v3_send(session,(hirsel_bytes){frame,maximum}) == HIRSEL_OK);
                free(frame);
                hirsel_session marker;
                assert(hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &maximum,&marker) == HIRSEL_OK);
            }
            hirsel_status status;
            do {
                status = hirsel_embed_v3_wait(session,HIRSEL_READY_SEND,seq,5000,&seq,&flags);
                assert(status == HIRSEL_ENDED || (status == HIRSEL_OK && !(flags & HIRSEL_READY_SEND)));
            } while (status != HIRSEL_ENDED);
            assert(hirsel_embed_v3_send(session,(hirsel_bytes){0}) == HIRSEL_ENDED);
            assert(receive(session,info) == HIRSEL_OK && info->len == 1 && info->ptr[0] == 42);
            assert(receive(session,info) == HIRSEL_ENDED && read_word(info->ptr+4) == 4403);
        } else if (mode == 16) {
            size_t n = 65536;
            uint8_t *large = malloc(n);
            assert(large);
            memset(large, 0x42, n);
            assert(hirsel_embed_v3_send(session,(hirsel_bytes){large,n}) == HIRSEL_OK);
            memset(large, 0, n);
            hirsel_buffer echo = {large,n,0};
            assert(receive(session,&echo) == HIRSEL_OK && echo.len == n);
            for (size_t i=0; i<n; ++i) assert(large[i] == 0x42);
            free(large);
        } else if (mode == 14) {
            uint8_t data[1025] = {0};
            assert(maximum == sizeof data - 1);
            assert(hirsel_embed_v3_send(session,(hirsel_bytes){data, sizeof data}) == HIRSEL_TOO_LARGE);
            assert(hirsel_embed_v3_send(session,(hirsel_bytes){data, maximum}) == HIRSEL_OK);
            hirsel_buffer echo = {data, sizeof data, 0};
            assert(receive(session,&echo) == HIRSEL_OK && echo.len == maximum);
        } else {
            assert(hirsel_embed_v3_send(session,(hirsel_bytes){0}) == HIRSEL_OK);
            assert(receive(session,info) == HIRSEL_ENDED && read_word(info->ptr) == HIRSEL_END_PROTOCOL);
            assert(read_word(info->ptr+4) == (mode == 12 ? 1003u : mode == 13 ? 1007u : 1002u));
        }
        assert(hirsel_embed_v3_hangup(session) == HIRSEL_OK);
        session = redial(runtime);
        assert(hirsel_embed_v3_stop(runtime,info) == HIRSEL_OK);
    }
    for (int mode = 1; mode <= 6; ++mode) {
        if (mode == 2) continue;
        embed_abi_fixture_set_mode(mode);
        assert(hirsel_embed_v3_start(config, &runtime, info) == HIRSEL_OK);
        assert(hirsel_embed_v3_start(config, &duplicate, info) == HIRSEL_ALREADY_RUNNING);
        assert(hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &maximum, &session) == HIRSEL_OK);
        if (mode == 3) {
            // The peer cannot accept the handshake until released.
            uint8_t *payload = calloc(maximum + 1, 1);
            assert(payload);
            assert(hirsel_embed_v3_send(session, (hirsel_bytes){payload,maximum+1}) == HIRSEL_TOO_LARGE);
            assert(hirsel_embed_v3_send(session, (hirsel_bytes){payload,maximum}) == HIRSEL_OK);
            free(payload);
            assert(hirsel_embed_v3_send(session,(hirsel_bytes){0}) == HIRSEL_AGAIN);
            assert(hirsel_embed_v3_wait(session,HIRSEL_READY_SEND,0,0,&seq,&flags) == HIRSEL_OK);
            assert(!(flags & HIRSEL_READY_SEND));
            assert(hirsel_embed_v3_wait(session,HIRSEL_READY_SEND,seq,1,&seq,&flags) == HIRSEL_TIMEOUT);
            embed_abi_fixture_release_peer();
            do {
                assert(hirsel_embed_v3_wait(session,HIRSEL_READY_SEND,seq,5000,&seq,&flags) == HIRSEL_OK);
            } while (!(flags & HIRSEL_READY_SEND));
            assert(hirsel_embed_v3_hangup(session) == HIRSEL_OK);
            // No concurrent producer. The single pipe charge becomes available after retirement.
            session = redial(runtime);
        } else {
            if (mode == 1) embed_abi_fixture_release_peer();
            else assert(hirsel_embed_v3_send(session, (hirsel_bytes){0}) == HIRSEL_OK);
            if (mode == 4) {
                assert(receive(session, info) == HIRSEL_OK);
                assert(info->len == 2 && !memcmp(info->ptr, "ab", 2));
            }
            assert(receive(session, info) == HIRSEL_ENDED && info->len >= 8);
            uint32_t cause = mode == 1 ? HIRSEL_END_RUN_STOP :
                             mode == 4 ? HIRSEL_END_PEER : HIRSEL_END_PROTOCOL;
            uint32_t code = mode == 4 ? 4403 : mode == 5 ? 1009 : mode == 6 ? 1002 : 0;
            assert(read_word(info->ptr) == cause && read_word(info->ptr + 4) == code);
            if (mode == 4) assert(info->len == 9 && info->ptr[8] == 'x');
            if (mode == 1) assert(info->len == 17 && !memcmp(info->ptr+8, "AsanFault",9));
            hirsel_buffer small = {0};
            assert(hirsel_embed_v3_recv(session, &small) == HIRSEL_TOO_SMALL && small.len == info->len);
            assert(hirsel_embed_v3_recv(session, info) == HIRSEL_ENDED);
        }
        hirsel_buffer short_end = {0};
        assert(hirsel_embed_v3_stop(runtime, &short_end) == HIRSEL_TOO_SMALL && short_end.len >= 8);
        assert(hirsel_embed_v3_stop(runtime, info) == HIRSEL_OK);
        assert(read_word(info->ptr) == (mode == 1 ? HIRSEL_END_RUN_STOP : HIRSEL_END_STOPPED));
    }
}
/* A host that reads slowly must not make the I/O thread hold more than the pipe's charge:
 * two maximum frames echo back while the first stays staged and unread. */
static void slow_reader_bound(hirsel_embed_config *config, hirsel_buffer *info) {
    hirsel_runtime runtime;
    hirsel_session session;
    uint64_t maximum, seq = 0;
    uint32_t flags;
    gate_bytes bytes;
    embed_abi_fixture_set_mode(0);
    assert(hirsel_embed_v3_start(config, &runtime, info) == HIRSEL_OK);
    assert(hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &maximum, &session) == HIRSEL_OK);
    uint8_t *frame = malloc(maximum);
    assert(frame);
    for (int i = 0; i < 2; ++i) {
        memset(frame, 'a' + i, maximum);
        hirsel_status status;
        while ((status = hirsel_embed_v3_send(session, (hirsel_bytes){frame, maximum})) == HIRSEL_AGAIN) {
            assert(hirsel_embed_v3_wait(session, HIRSEL_READY_SEND, seq, 5000, &seq, &flags) == HIRSEL_OK);
        }
        assert(status == HIRSEL_OK);
    }
    for (int i = 0; i < 2; ++i) {
        hirsel_buffer echo = {frame, maximum, 0};
        assert(receive(session, &echo) == HIRSEL_OK && echo.len == maximum);
        assert(frame[0] == 'a' + i && frame[maximum - 1] == 'a' + i);
    }
    free(frame);
    assert(hirsel_embed_gate_bytes(session.generation, session.session, 0, &bytes) == HIRSEL_OK);
    /* The staged echo alone is a maximum frame; the charge is the documented ceiling. */
    assert(bytes.peak >= maximum && bytes.peak <= bytes.charge);
    assert(hirsel_embed_v3_hangup(session) == HIRSEL_OK);
    assert(hirsel_embed_v3_stop(runtime, info) == HIRSEL_OK);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    embed_abi_fixture_init();
    size_t page = (size_t)sysconf(_SC_PAGESIZE);
    uint8_t *pages = mmap(NULL, 2*page, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
    assert(pages != MAP_FAILED && mprotect(pages+page,page,PROT_NONE) == 0);
    uint32_t *size = (uint32_t *)(pages + page - sizeof(uint32_t));
    *size = sizeof(uint32_t);
    hirsel_runtime runtime = { 99 };
    uint8_t bytes[512], fp[32];
    hirsel_buffer report = {bytes, sizeof bytes,0};
    assert(hirsel_embed_v3_start((const hirsel_embed_config *)size,&runtime,&report) == HIRSEL_ABI_MISMATCH);
    assert(runtime.generation == 0 && munmap(pages,2*page) == 0);
    embed_abi_fixture_manifest_fp(fp);
    hirsel_embed_config config = {.size=sizeof config, .abi=HIRSEL_EMBED_ABI,
        .manifest_fp={fp, sizeof fp}, .n_place=16ULL<<20, .client_bytes=2ULL<<20,
        .start_timeout_ms=5000, .store_dir={(const uint8_t *)argv[1],strlen(argv[1])}};
    for (unsigned round=0; round<4; ++round) {
        assert(hirsel_embed_v3_start(&config,&runtime,&report) == HIRSEL_OK);
        hirsel_session s;
        uint64_t max, seq=0;
        uint32_t ready=0;
        assert(hirsel_embed_v3_dial(runtime, (hirsel_bytes){0}, &max,&s) == HIRSEL_OK && max == 524288);
        assert(hirsel_embed_v3_wait(s,HIRSEL_READY_SEND,0,0,&seq,&ready) == HIRSEL_OK);
        assert((ready & HIRSEL_READY_SEND) && seq);
        while (!(ready & HIRSEL_READY_OPEN)) {
            assert(hirsel_embed_v3_wait(s,HIRSEL_READY_OPEN,seq,5000,&seq,&ready) == HIRSEL_OK);
        }
        assert(hirsel_embed_v3_wait(s,HIRSEL_READY_RECV,seq,1,&seq,&ready) == HIRSEL_TIMEOUT);
        pthread_barrier_t barrier;
        pthread_barrier_init(&barrier,NULL,3);
        thread_arg arg = {&barrier,s};
        pthread_t a,b;
        assert(pthread_create(&a,NULL,sender,&arg)==0 && pthread_create(&b,NULL,waiter,&arg)==0);
        pthread_barrier_wait(&barrier);
        if (round%2) assert(hirsel_embed_v3_hangup(s) == HIRSEL_OK);
        assert(hirsel_embed_v3_stop(runtime,&report)==HIRSEL_OK);
        pthread_join(a,NULL); pthread_join(b,NULL); pthread_barrier_destroy(&barrier);
        assert(hirsel_embed_v3_recv(s,&report)==HIRSEL_STOPPED);
    }
    protocol_cases(&config, &report);
    slow_reader_bound(&config, &report);
    puts("EMBED_ABI_ASAN_OK");
}
