#define _POSIX_C_SOURCE 200809L
#include "hirsel_product.h"
#include "pipe_peer.h"

#include <assert.h>
#include <dirent.h>
#include <errno.h>
#include <stdatomic.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static pid_t host_pid;
static hirsel_bytes text(const char *str) {
    return (hirsel_bytes){(const uint8_t *)str, strlen(str)};
}

_Noreturn void __real_exit(int status);
_Noreturn void __real__exit(int status);

_Noreturn void __wrap_exit(int status) {
    if (host_pid && getpid() != host_pid) __real_exit(status);
    fprintf(stderr, "archive called exit(%d)\n", status);
    abort();
}

_Noreturn void __wrap__exit(int status) {
    if (host_pid && getpid() != host_pid) __real__exit(status);
    fprintf(stderr, "archive called _exit(%d)\n", status);
    abort();
}

/* Refuse the slot worker after the coordinator and memory thread have started. */
static _Atomic unsigned creations;
static _Atomic unsigned refuse_creation;
int __real_pthread_create(pthread_t *, const pthread_attr_t *, void *(*)(void *), void *);
int __wrap_pthread_create(pthread_t *thread, const pthread_attr_t *attr,
                          void *(*entry)(void *), void *arg) {
    unsigned number = atomic_fetch_add(&creations, 1) + 1;
    if (number == atomic_load(&refuse_creation)) return EAGAIN;
    return __real_pthread_create(thread, attr, entry, arg);
}

static unsigned entries(const char *path) {
    DIR *dir = opendir(path);
    assert(dir);
    unsigned count = 0;
    for (struct dirent *entry; (entry = readdir(dir));)
        if (entry->d_name[0] != '.') ++count;
    assert(closedir(dir) == 0);
    return count;
}

static void check_retired(unsigned threads, unsigned descriptors) {
    /* Linux may still list the exiting task briefly after pthread_join. */
    for (unsigned i = 0; i < 1000 && entries("/proc/self/task") != threads; ++i)
        nanosleep(&(struct timespec){.tv_nsec = 1000000}, NULL);
    assert(entries("/proc/self/task") == threads);
    assert(entries("/proc/self/fd") == descriptors);
}

extern uint64_t adjacent_value(void);

static void check_child_exit(void (*terminate)(int)) {
    pid_t child = fork();
    assert(child >= 0);
    if (child == 0) {
        terminate(23);
        abort();
    }
    int status;
    assert(waitpid(child, &status, 0) == child);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 23);
}

char *__real_getenv(const char *name);
char *__wrap_getenv(const char *name) {
    assert(strcmp(name, "OPENSSL_ia32cap") != 0);
    assert(strcmp(name, "OPENSSL_armcap") != 0);
    return __real_getenv(name);
}

/* This reference keeps the capability word and its ELF initializer live. */
extern const uint32_t CPU_CAPS[4];

int main(int argc, char **argv) {
    host_pid = getpid();
    REQUIRE_ANCHOR();
    /* The loader ran the runtime's CPU probe before main, without getenv. */
    assert(CPU_CAPS[0] != 0);
    assert(adjacent_value() == 71);
    if (argc == 1) {
        hirsel_bytes manifest = hirsel_embed_v3_manifest();
        assert(manifest.len > 0);
        assert(fwrite(manifest.ptr, 1, manifest.len, stdout) == manifest.len);
        return 0;
    }
    assert(argc == 6);
    if (!strcmp(argv[4], "call")) {
        check_child_exit(exit);
        check_child_exit(_exit);
    }
    assert(signal(SIGPIPE, SIG_DFL) != SIG_ERR);
    uint8_t fingerprint[32];
    FILE *fp = fopen(argv[1], "rb");
    assert(fp && fread(fingerprint, 1, sizeof fingerprint, fp) == sizeof fingerprint);
    char end_reason[512] = {0};
    hirsel_buffer report = {(uint8_t *)end_reason,sizeof end_reason-1,0};
    hirsel_embed_config config = {
        .size = sizeof config,
        .abi = HIRSEL_EMBED_ABI,
        .manifest_fp = {fingerprint, sizeof fingerprint},
        .n_place = 16777216,
        .client_bytes = 2 << 20,
        .start_timeout_ms = 10000,
        .grants = text(argv[3]),
        .dir_bases = text(""),
        .store_dir = text(argv[2]),
    };
    hirsel_runtime rt;
    unsigned threads = entries("/proc/self/task");
    unsigned descriptors = entries("/proc/self/fd");
    if (!strcmp(argv[4], "call")) {
        atomic_store(&refuse_creation, atomic_load(&creations) + 3);
        assert(hirsel_embed_v3_start(&config, &rt, &report) == HIRSEL_REFUSED);
        assert(rt.generation == 0 && strstr(end_reason, "workers (1 requested)"));
        check_retired(threads, descriptors);
    }
    hirsel_status status = hirsel_embed_v3_start(&config, &rt, &report);
    if (!strcmp(argv[4], "refused")) {
        assert(status == HIRSEL_REFUSED && rt.generation == 0);
        if (!strstr(end_reason, argv[5])) {
            fprintf(stderr, "wanted refusal %s, got %s\n", argv[5], end_reason);
            return 3;
        }
        return 0;
    }
    if (status != HIRSEL_OK) {
        fprintf(stderr, "start returned %d (%s)\n", status, end_reason);
        return 2;
    }
    pipe_peer peer;
    peer_open(&peer,rt,fp);
    const uint8_t put[] = {7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    peer_call(&peer,0,1,(hirsel_bytes){put,sizeof put},5000);
    hirsel_bytes answer=peer_outcome(&peer);
    assert(hirsel_embed_v3_stop(rt,&report)==HIRSEL_OK);
    check_retired(threads, descriptors);
    uint64_t first = rt.generation;
    assert(hirsel_embed_v3_start(&config, &rt, &report) == HIRSEL_OK);
    assert(rt.generation != first);
    assert(hirsel_embed_v3_stop(rt, &report) == HIRSEL_OK);
    check_retired(threads, descriptors);
    assert(fclose(fp) == 0);
    assert(report.len==8 && word32(report.ptr)==HIRSEL_END_STOPPED);
    struct sigaction action;
    assert(sigaction(SIGPIPE, NULL, &action) == 0 && action.sa_handler == SIG_DFL);
    assert(fwrite(answer.ptr, 1, answer.len, stdout) == answer.len);
    return 0;
}
