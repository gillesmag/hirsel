#define _POSIX_C_SOURCE 200809L
#include "hirsel_product.h"
#include "pipe_peer.h"

#include <assert.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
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

int main(int argc, char **argv) {
    host_pid = getpid();
    REQUIRE_ANCHOR();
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
    assert(fclose(fp)==0);
    const uint8_t put[] = {7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    peer_call(&peer,0,1,(hirsel_bytes){put,sizeof put},5000);
    hirsel_bytes answer=peer_outcome(&peer);
    assert(hirsel_embed_v3_stop(rt,&report)==HIRSEL_OK);
    assert(report.len==8 && word32(report.ptr)==HIRSEL_END_STOPPED);
    struct sigaction action;
    assert(sigaction(SIGPIPE, NULL, &action) == 0 && action.sa_handler == SIG_DFL);
    assert(fwrite(answer.ptr, 1, answer.len, stdout) == answer.len);
    return 0;
}
