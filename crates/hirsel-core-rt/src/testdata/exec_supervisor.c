#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <sys/ptrace.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "session")) {
        return !(getpid() == getpgrp() && getpid() == getsid(0) &&
            getsid(0) != getsid(getppid()) && open("/dev/tty", O_RDONLY | O_NOCTTY) < 0 && errno == ENXIO);
    }
    if (argc == 2 && !strcmp(argv[1], "terminal")) {
        int fd = open("/dev/tty", O_RDWR | O_NOCTTY);
        struct winsize size;
        return !(fd >= 0 && getpid() == getpgrp() && getpid() == getsid(0) &&
            getsid(0) != getsid(getppid()) && tcgetpgrp(fd) == getpid() &&
            isatty(0) && isatty(1) && isatty(2) && !ioctl(fd, TIOCGWINSZ, &size) &&
            size.ws_col == 300 && size.ws_row == 70);
    }
    if (argc == 2 && !strcmp(argv[1], "echo")) {
        char c;
        alarm(20);
        while (read(0, &c, 1) == 1) if (write(1, &c, 1) != 1) return 1;
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "other-group")) {
        sigset_t term;
        sigemptyset(&term);
        sigaddset(&term, SIGTERM);
        if (sigprocmask(SIG_BLOCK, &term, NULL)) return 1;
        pid_t worker = fork();
        if (worker < 0) return 2;
        if (worker == 0) {
            char c;
            alarm(10);
            if (setpgid(0, 0) || write(1, "r", 1) != 1 || read(0, &c, 1) != 1) return 3;
            sigset_t pending;
            if (sigpending(&pending) || sigismember(&pending, SIGTERM)) return 4;
            return write(1, &c, 1) != 1;
        }
        alarm(10);
        int received;
        if (sigwait(&term, &received) || write(2, "T", 1) != 1) return 5;
        int status;
        return waitpid(worker, &status, 0) != worker || status != 0;
    }
    if (argc == 2 && !strcmp(argv[1], "hold")) {
        dprintf(1, "ready\n");
        for (;;) pause();
    }
    if (argc == 2 && !strcmp(argv[1], "orphan")) {
        int ready[2];
        if (pipe(ready)) return 19;
        pid_t pid = fork();
        if (pid < 0) return 20;
        if (pid == 0) {
            if (setsid() < 0) _exit(21);
            dprintf(1, "%d\n", getpid());
            close(ready[0]);
            if (write(ready[1], "r", 1) != 1) _exit(22);
            alarm(10);
            for (;;) pause();
        }

        close(ready[1]);
        char c;
        if (read(ready[0], &c, 1) != 1) return 23;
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
    if (getpgrp() != getpid() || getsid(0) != getpid() || getsid(parent) == getsid(0)) return 17;
    if (open("/dev/tty", O_RDONLY | O_NOCTTY) >= 0 || errno != ENXIO) return 18;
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
