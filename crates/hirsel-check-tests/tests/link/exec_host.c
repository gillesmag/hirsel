/* A C host for the embedded Exec laws (EMB-3 "Exec in an embedded launch").
 * With no arguments it prints the manifest. Otherwise argv is
 * fingerprint store grants helper mode, where mode is one of
 *   pipe:    a send to an exited child's stdin under SIGPIPE=SIG_DFL;
 *   state:   the host's subreaper flag, dumpable flag, SIGCHLD action and its
 *            own child survive a launch that spawns and releases children;
 *   death:   SIGKILL of the helper kills its child and ends the launch with
 *            the ExecSupervisor run stop;
 *   refused: start refuses; the reason is printed.
 * Every run holds an exclusive lock on ./exec_host.lock, taken by a
 * constructor before main, while start waits for the helper's READY: an
 * image that ran this host's initializers would block on it. */
#define _GNU_SOURCE
#include "hirsel_product.h"
#include "pipe_peer.h"

#include <assert.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t chld_seen;
static hirsel_bytes text(const char *str) {
    return (hirsel_bytes){(const uint8_t *)str, strlen(str)};
}

_Noreturn void __wrap_exit(int status) {
    fprintf(stderr, "archive called exit(%d)\n", status);
    abort();
}

_Noreturn void __wrap__exit(int status) {
    fprintf(stderr, "archive called _exit(%d)\n", status);
    abort();
}

/* A single-instance lock of the kind host libraries take while they
 * initialize. It is held until the process ends. */
__attribute__((constructor)) static void single_instance(void) {
    int fd = open("exec_host.lock", O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    if (fd < 0 || flock(fd, LOCK_EX) != 0) abort();
}

static void on_chld(int sig) {
    (void)sig;
    chld_seen = 1;
}

/* The children of `pid`, from every thread's children list. */
static int children_of(pid_t pid, pid_t *out, int max) {
    char path[64];
    snprintf(path, sizeof path, "/proc/%d/task", (int)pid);
    DIR *tasks = opendir(path);
    if (!tasks) return 0;
    int n = 0;
    struct dirent *task;
    while ((task = readdir(tasks))) {
        if (task->d_name[0] == '.') continue;
        char file[128];
        snprintf(file, sizeof file, "%s/%s/children", path, task->d_name);
        FILE *f = fopen(file, "r");
        if (!f) continue;
        int child;
        while (n < max && fscanf(f, "%d", &child) == 1) out[n++] = child;
        fclose(f);
    }
    closedir(tasks);
    return n;
}

static void pause_ms(long ms) {
    struct timespec t = {ms / 1000, (ms % 1000) * 1000000L};
    nanosleep(&t, NULL);
}

/* Gone, or a zombie no one will run again. */
static int dead(pid_t pid) {
    char path[64], stat[256];
    snprintf(path, sizeof path, "/proc/%d/stat", (int)pid);
    FILE *f = fopen(path, "r");
    if (!f) return 1;
    size_t n = fread(stat, 1, sizeof stat - 1, f);
    fclose(f);
    stat[n] = '\0';
    char *close = strrchr(stat, ')');
    return !close || close[2] == 'Z' || close[2] == 'X';
}

int main(int argc, char **argv) {
    REQUIRE_ANCHOR();
    if (argc == 1) {
        hirsel_bytes manifest = hirsel_embed_v3_manifest();
        assert(fwrite(manifest.ptr, 1, manifest.len, stdout) == manifest.len);
        return 0;
    }
    assert(argc == 6);
    const char *mode = argv[5];
    assert(signal(SIGPIPE, SIG_DFL) != SIG_ERR);

    int subreaper = -1;
    int dumpable = prctl(PR_GET_DUMPABLE, 0, 0, 0, 0);
    assert(prctl(PR_GET_CHILD_SUBREAPER, &subreaper, 0, 0, 0) == 0);
    struct sigaction chld = {0};
    chld.sa_handler = on_chld;
    chld.sa_flags = SA_RESTART;
    sigemptyset(&chld.sa_mask);
    assert(sigaction(SIGCHLD, &chld, NULL) == 0);
    struct sigaction before;
    assert(sigaction(SIGCHLD, NULL, &before) == 0);
    pid_t own = -1;
    if (!strcmp(mode, "state")) {
        own = fork();
        assert(own >= 0);
        if (own == 0) {
            /* Dies with the host, so a failed run leaves nothing holding its pipes. */
            if (prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) != 0 || getppid() == 1) _Exit(1);
            for (;;) pause();
        }
    }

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
        .exec_helper = text(argv[4]),
    };
    hirsel_runtime rt;
    hirsel_status status = hirsel_embed_v3_start(&config, &rt, &report);
    if (!strcmp(mode, "refused")) {
        if (status != HIRSEL_REFUSED) {
            fprintf(stderr, "start returned %d\n", status);
            return 3;
        }
        fputs(end_reason, stdout);
        return 0;
    }
    if (status != HIRSEL_OK) {
        fprintf(stderr, "start returned %d (%s)\n", status, end_reason);
        return 2;
    }
    pipe_peer peer;
    peer_open(&peer,rt,fp);
    assert(fclose(fp)==0);
    uint8_t arg[8] = {0};
    arg[0] = !strcmp(mode, "pipe") ? 0 : !strcmp(mode, "state") ? 1 : !strcmp(mode, "group") ? 3 : !strcmp(mode, "terminal") ? 4 : 2;
    peer_call(&peer,0,0,(hirsel_bytes){arg,sizeof arg},60000);

    if (!strcmp(mode, "death")) {
        pid_t kids[8], grandkids[8];
        pid_t helper = 0, child = 0;
        for (int tries = 0; tries < 1000 && !child; ++tries) {
            if (children_of(getpid(), kids, 8) == 1) {
                helper = kids[0];
                if (children_of(helper, grandkids, 8) == 1) child = grandkids[0];
            }
            if (!child) pause_ms(10);
        }
        if (!child) {
            fprintf(stderr, "no helper child appeared\n");
            return 4;
        }
        char comm[64] = {0};
        char path[64];
        snprintf(path, sizeof path, "/proc/%d/comm", (int)child);
        FILE *f = fopen(path, "r");
        assert(f && fgets(comm, sizeof comm, f));
        fclose(f);
        if (strncmp(comm, "sleep", 5)) {
            fprintf(stderr, "helper child is %s\n", comm);
            return 5;
        }
        assert(kill(helper, SIGKILL) == 0);
        int tries = 0;
        while (!dead(child) && tries++ < 1000) pause_ms(10);
        if (!dead(child)) {
            fprintf(stderr, "child %d outlived its helper\n", (int)child);
            kill(child, SIGKILL);
            return 6;
        }
        while (peer_read(&peer)==HIRSEL_OK) {}
        assert(hirsel_embed_v3_stop(rt,&report)==HIRSEL_OK);
        assert(report.len>=8 && word32(report.ptr)==HIRSEL_END_RUN_STOP);
        assert(report.len==8+strlen("ExecSupervisor") && memcmp(report.ptr+8,"ExecSupervisor",report.len-8)==0);
        int left = children_of(getpid(), kids, 8);
        if (left) {
            fprintf(stderr, "%d children left, first %d\n", left, (int)kids[0]);
            return 8;
        }
        fputs("ExecSupervisor", stdout);
        return 0;
    }

    hirsel_bytes answer=peer_outcome(&peer);
    assert(hirsel_embed_v3_stop(rt,&report)==HIRSEL_OK);
    assert(report.len==8 && word32(report.ptr)==HIRSEL_END_STOPPED);
    struct sigaction action;
    assert(sigaction(SIGPIPE, NULL, &action) == 0 && action.sa_handler == SIG_DFL);

    if (!strcmp(mode, "state")) {
        int now = -1;
        assert(prctl(PR_GET_CHILD_SUBREAPER, &now, 0, 0, 0) == 0);
        if (now != subreaper || prctl(PR_GET_DUMPABLE, 0, 0, 0, 0) != dumpable) {
            fprintf(stderr, "subreaper %d->%d, dumpable %d->%d\n", subreaper, now, dumpable,
                    prctl(PR_GET_DUMPABLE, 0, 0, 0, 0));
            return 9;
        }
        struct sigaction after;
        assert(sigaction(SIGCHLD, NULL, &after) == 0);
        if (after.sa_handler != before.sa_handler || after.sa_flags != before.sa_flags) {
            fprintf(stderr, "SIGCHLD action changed: flags %#x -> %#x\n", (unsigned)before.sa_flags,
                    (unsigned)after.sa_flags);
            return 10;
        }
        int st;
        if (waitpid(own, &st, WNOHANG) != 0) {
            fprintf(stderr, "the host's own child was reaped or lost\n");
            return 11;
        }
        pid_t kids[8];
        int n = children_of(getpid(), kids, 8);
        if (n != 1 || kids[0] != own) {
            fprintf(stderr, "%d children after stop\n", n);
            return 12;
        }
        assert(kill(own, SIGKILL) == 0);
        if (waitpid(own, &st, 0) != own || !WIFSIGNALED(st) || WTERMSIG(st) != SIGKILL) {
            fprintf(stderr, "the host could not reap its own child\n");
            return 13;
        }
    }
    assert(fwrite(answer.ptr, 1, answer.len, stdout) == answer.len);
    return 0;
}
