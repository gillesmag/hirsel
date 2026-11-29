// Collect exit rusage for native compiler children even when /proc sampling
// cannot see the child between exec and exit. The actual tool invocation and
// waitpid return value are unchanged.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

pid_t waitpid(pid_t pid, int *status, int options) {
    const char *log = getenv("HIRSEL_CANARY_RUSAGE_LOG");
    if (!log || pid <= 0) {
        return wait4(pid, status, options, NULL);
    }

    char comm[32] = {0};
    char path[64];
    snprintf(path, sizeof(path), "/proc/%ld/comm", (long)pid);
    int proc = open(path, O_RDONLY | O_CLOEXEC);
    if (proc != -1) {
        ssize_t count = read(proc, comm, sizeof(comm) - 1);
        if (count <= 0) {
            comm[0] = 0;
        } else {
            comm[strcspn(comm, "\n")] = 0;
        }
        close(proc);
    }

    struct rusage usage;
    pid_t result = wait4(pid, status, options, &usage);
    int saved_errno = errno;
    if (result == pid && *comm && (!status || WIFEXITED(*status) || WIFSIGNALED(*status))) {
        int output = open(log, O_WRONLY | O_APPEND | O_CLOEXEC);
        if (output != -1) {
            char record[128];
            int length = snprintf(record, sizeof(record), "%ld %ld %ld %s\n",
                                  (long)getpid(), (long)pid, usage.ru_maxrss, comm);
            if (length > 0 && (size_t)length < sizeof(record)) {
                (void)write(output, record, (size_t)length);
            }
            close(output);
        }
    }
    errno = saved_errno;
    return result;
}
