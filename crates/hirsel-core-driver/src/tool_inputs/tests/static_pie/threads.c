#define _GNU_SOURCE
#include <assert.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>

#define TLS_PAIR(model, name) \
    __attribute__((tls_model(model))) __thread unsigned name##_init = 73; \
    __attribute__((tls_model(model))) __thread unsigned name##_zero
TLS_PAIR("initial-exec", ie);
TLS_PAIR("local-exec", le);
TLS_PAIR("local-dynamic", ld);
TLS_PAIR("global-dynamic", gd);

static __thread stack_t installed, previous;
static __thread volatile sig_atomic_t delivered;

static void handler(int sig) {
    char here;
    uintptr_t start = (uintptr_t)installed.ss_sp;
    uintptr_t address = (uintptr_t)&here;
    delivered = sig == SIGUSR1 && address >= start && address - start < installed.ss_size;
}

void enter_thread(unsigned id) {
#define CLAIM(name) assert(name##_init == 73 && name##_zero == 0); name##_init = id; name##_zero = id + 1
    CLAIM(ie);
    CLAIM(le);
    CLAIM(ld);
    CLAIM(gd);
    installed.ss_size = SIGSTKSZ;
    installed.ss_sp = malloc(installed.ss_size);
    assert(installed.ss_sp && sigaltstack(&installed, &previous) == 0);
    assert(delivered == 0 && raise(SIGUSR1) == 0 && delivered == 1);
}

void leave_thread(unsigned id) {
#define CHECK(name) assert(name##_init == id && name##_zero == id + 1)
    CHECK(ie);
    CHECK(le);
    CHECK(ld);
    CHECK(gd);
    assert(sigaltstack(&previous, NULL) == 0);
    free(installed.ss_sp);
}

extern void run_threads(void);
extern void verify_all_dropped(void);
int main(void) {
    struct sigaction action = { .sa_handler = handler, .sa_flags = SA_ONSTACK };
    sigemptyset(&action.sa_mask);
    assert(sigaction(SIGUSR1, &action, NULL) == 0);
    assert(atexit(verify_all_dropped) == 0);
    run_threads();
    return 0;
}
