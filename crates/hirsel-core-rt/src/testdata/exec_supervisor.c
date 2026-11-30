#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/ptrace.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

extern char **environ;

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "hold")) {
        dprintf(1, "ready\n");
        for (;;) pause();
    }
    if (argc == 2 && !strcmp(argv[1], "orphan")) {
        pid_t pid = fork();
        if (pid < 0) return 20;
        if (pid == 0) {
            for (;;) pause();
        }
        dprintf(1, "%d\n", pid);
        return 0;
    }
    if (argc != 3 || strcmp(argv[0], "probe argv0") || strcmp(argv[1], "literal *")) return 1;
    if (!environ[0] || strcmp(environ[0], "A=fixed") ||
        !environ[1] || strcmp(environ[1], "Z=caller") || environ[2]) return 2;
    char path[4096];
    if (!getcwd(path, sizeof path) || strcmp(path, argv[2])) return 3;
    for (int fd = 0; fd < 3; ++fd) {
        struct stat status;
        if (fstat(fd, &status) || !S_ISFIFO(status.st_mode) ||
            (fcntl(fd, F_GETFL) & O_NONBLOCK)) return 4;
    }
    DIR *directory = opendir("/proc/self/fd");
    if (!directory) return 5;
    struct dirent *entry;
    while ((entry = readdir(directory))) {
        int fd = atoi(entry->d_name);
        if (fd > 2 && fd != dirfd(directory)) return 6;
    }
    closedir(directory);

    struct sigaction action;
    if (sigaction(SIGPIPE, NULL, &action) || action.sa_handler != SIG_DFL ||
        sigaction(SIGINT, NULL, &action) || action.sa_handler != SIG_DFL) return 7;
    sigset_t blocked;
    if (sigprocmask(0, NULL, &blocked) || !sigisemptyset(&blocked)) return 8;
    int death = 0;
    if (prctl(PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) != 1 ||
        prctl(PR_GET_PDEATHSIG, &death, 0, 0, 0) || death != SIGKILL) return 9;

    pid_t parent = getppid();
    if (getpgrp() != getpid() || getpgid(parent) == getpgrp()) return 17;
    snprintf(path, sizeof path, "/proc/%d/mem", parent);
    if (open(path, O_RDONLY) >= 0 || (errno != EACCES && errno != EPERM)) return 10;
    snprintf(path, sizeof path, "/proc/%d/fd/42", parent);
    if (open(path, O_RDONLY) >= 0 || (errno != EACCES && errno != EPERM)) return 11;
    if (ptrace(PTRACE_SEIZE, parent, 0, 0) != -1 || errno != EPERM) return 12;
    int parent_fd = syscall(SYS_pidfd_open, parent, 0);
    if (parent_fd < 0) return 13;
    if (syscall(SYS_pidfd_getfd, parent_fd, 42, 0) != -1 || errno != EPERM) return 14;
    close(parent_fd);
    char input[2] = {0};
    if (read(0, input, sizeof input) != 1 || input[0] != 'x' || read(0, input, 1) != 0) return 15;
    if (write(1, "out", 3) != 3 || write(2, "err", 3) != 3) return 16;
    return 37;
}
