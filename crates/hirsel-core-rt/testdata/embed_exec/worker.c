#include <signal.h>
#include <fcntl.h>
#include <termios.h>
#include <sys/ioctl.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

/* The leader publishes status only once a same-group worker can receive TERM. */
int main(int argc, char **argv) {
    if (argc == 2) {
        struct sockaddr_un address = {0};
        address.sun_family = AF_UNIX;
        if (strlen(argv[1]) >= sizeof(address.sun_path)) return 8;
        strcpy(address.sun_path, argv[1]);
        int sock = socket(AF_UNIX, SOCK_STREAM, 0);
        if (sock < 0 || connect(sock, (struct sockaddr *)&address, sizeof address)) return 9;
        pid_t child = fork();
        if (child < 0) return 10;
        if (child > 0) return 23;
        if (write(sock, "R", 1) != 1) return 11;
        sleep(5);
        return write(sock, "L", 1) == 1 ? 12 : 13;
    }

    if (getpgrp() != getpid() || getsid(0) != getpid()) return 1;
    if (isatty(0)) {
        int tty = open("/dev/tty", O_RDWR | O_NOCTTY);
        struct winsize size;
        if (tty < 0 || tcgetpgrp(tty) != getpid() || ioctl(tty, TIOCGWINSZ, &size) ||
            size.ws_col != 301 || size.ws_row != 83) return 14;
        return write(tty, "T", 1) == 1 ? 42 : 15;
    }
    sigset_t term;
    sigemptyset(&term);
    sigaddset(&term, SIGTERM);
    if (sigprocmask(SIG_BLOCK, &term, NULL)) return 2;
    pid_t worker = fork();
    if (worker < 0) return 3;
    if (worker > 0) return 23;
    alarm(10);
    int sig;
    if (sigwait(&term, &sig) || sig != SIGTERM) return 4;
    if (write(1, "T", 1) != 1) return 5;
    sleep(5);
    return write(1, "L", 1) == 1 ? 6 : 7;
}
