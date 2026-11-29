// Load into the probe process. Compare control bits; status flags are caller-clobbered.
#include <stdint.h>
#include <stdio.h>
#if defined(__x86_64__)
#include <xmmintrin.h>
static unsigned read_state(void) { return _mm_getcsr() & ~63u; }
static void perturb(void) { _mm_setcsr(0xffc0); }
#elif defined(__aarch64__)
static unsigned read_state(void) {
    uint64_t word;
    __asm__ volatile("mrs %0, fpcr" : "=r"(word));
    return (unsigned)word;
}
static void perturb(void) {
    uint64_t word = (3u << 22) | (1u << 24);
    __asm__ volatile("msr fpcr, %0\n\tisb" : : "r"(word));
}
#endif
__attribute__((constructor)) static void enter(void) {
    perturb();
    fprintf(stderr, "host entry %x\n", read_state());
}
__attribute__((destructor)) static void leave(void) {
    fprintf(stderr, "host return %x\n", read_state());
}
