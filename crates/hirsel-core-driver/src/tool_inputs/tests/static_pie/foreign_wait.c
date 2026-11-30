#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>

extern void *hfl_make(void), *hfl_make_w(void), *hfl_same(void *);
extern int32_t hfl_free(void *), hfl_gate(uint32_t), hfl_touch(void), hfl_hold(void), hfl_open(uint32_t);
extern uint64_t hfl_freed(void), hfl_made(void), hfl_held(void);
extern uint64_t hfl_mark(uint8_t *, uint64_t), hfl_mark_w(uint8_t *, uint64_t);
extern uint64_t hfl_loan_length(const uint8_t *, uint64_t), hfl_loan_sum(const uint8_t *, uint64_t);

static void *hold(void *unused) {
    assert(hfl_hold() == 0);
    return unused;
}

int main(void) {
    void *first = hfl_make(), *second = hfl_make_w();
    assert(first && second && hfl_same(first) == first && hfl_made() == 2);
    uint8_t bytes[8] = {0};
    assert(hfl_mark(bytes, 4) == 4 && hfl_mark_w(bytes + 4, 4) == 4);
    assert(hfl_loan_length(bytes, 8) == 8 && hfl_loan_sum(bytes, 8) == 8 * 0xab);
    assert(hfl_touch() == 0 && hfl_free(first) == 0 && hfl_gate(1) == 0);
    assert(hfl_open(1) == 0 && hfl_free(second) == 0 && hfl_freed() == 2);
    pthread_t worker;
    assert(!pthread_create(&worker, NULL, hold, NULL));
    while (hfl_held() != 2) sched_yield();
    assert(hfl_open(1) == 0 && !pthread_join(worker, NULL));
    assert(!pthread_create(&worker, NULL, hold, NULL));
    while (hfl_held() != 3) sched_yield();
    void *status;
    assert(!pthread_cancel(worker) && !pthread_join(worker, &status) && status == PTHREAD_CANCELED);
    puts("ready");
    fflush(stdout);
    (void)getchar();
    return 0;
}
