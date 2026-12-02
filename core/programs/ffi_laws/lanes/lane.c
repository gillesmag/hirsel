#define _GNU_SOURCE
#include "lane.h"

#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <unistd.h>
#ifdef __APPLE__
#include <CoreFoundation/CoreFoundation.h>
#else
#include <sys/syscall.h>
#endif

HIRSEL_ABI_TEXT

#define JOIN(a, b) a##b
#define FN(prefix, name) JOIN(prefix, name)
#define ENTRY(name) FN(PREFIX, name)

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_t owner;
static int entered;
static uint8_t handles[3];

static int on_initial_thread(void) {
#ifdef __APPLE__
    return pthread_main_np();
#else
    return syscall(SYS_gettid) == getpid();
#endif
}

static void record_entry(void) {
    pthread_mutex_lock(&lock);
    pthread_t self = pthread_self();
    if (entered && owner != self) abort();
    owner = self;
    entered = 1;
    if (on_initial_thread() != INITIAL) abort();
    pthread_mutex_unlock(&lock);
}

uint64_t ENTRY(thread)(void) {
    record_entry();
    return 17;
}

void *ENTRY(make)(uint8_t number) {
    record_entry();
    if (number == 0 || number > sizeof handles) abort();
    handles[number - 1] = number;
    return &handles[number - 1];
}

int32_t ENTRY(release)(void *handle) {
    record_entry();
    char line[] = "lane release 0\n";
    line[sizeof line - 3] += *(uint8_t *)handle;
    if (write(STDERR_FILENO, line, sizeof line - 1) != sizeof line - 1) abort();
    return 0;
}

#if INITIAL
uint64_t ENTRY(empty)(void) {
    return 0;
}

int32_t ENTRY(hold)(int32_t ready, int32_t release) {
    record_entry();
    if (write(ready, "1", 1) != 1) abort();
    char value;
    ssize_t count;
    do {
        count = read(release, &value, 1);
    } while (count < 0 && errno == EINTR);
    return count == 1 ? value : -1;
}

uint64_t ENTRY(tick)(uint8_t marker) {
    record_entry();
    static uint64_t order;
    order = 10 * order + marker;
    return order;
}

int32_t ENTRY(use_handle)(void *handle) {
    record_entry();
    (void)handle;
    abort(); /* FL27 cancels in the admission queue. */
}

#ifdef __APPLE__
static void callback(void *info) {
    *(int *)info = pthread_main_np();
}

int32_t ENTRY(pump)(void) {
    record_entry();
    int called_on_main = 0;
    CFRunLoopSourceContext context = {.info = &called_on_main, .perform = callback};
    CFRunLoopRef loop = CFRunLoopGetCurrent();
    CFRunLoopSourceRef source = CFRunLoopSourceCreate(NULL, 0, &context);
    if (!source) abort();
    CFRunLoopAddSource(loop, source, kCFRunLoopDefaultMode);
    CFRunLoopSourceSignal(source);
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.1, true);
    CFRunLoopRemoveSource(loop, source, kCFRunLoopDefaultMode);
    CFRelease(source);
    return called_on_main;
}
#else
int32_t ENTRY(pump)(void) {
    abort();
}
#endif
#endif
