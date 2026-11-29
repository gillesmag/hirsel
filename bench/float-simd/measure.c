// Link with scalar, packet and unoptimized reference builds of kernels.c.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef void matrix(const double *, const double *, double *, size_t, size_t, size_t);
typedef void stage(const double *, const double *, const double *, const double *, double *, size_t);
typedef float score(const float *, const float *, size_t, int);
extern matrix scalar_gemm, packet_gemm, reference_gemm;
extern stage scalar_fft, packet_fft, reference_fft;
extern score scalar_score, packet_score, reference_score;
static matrix *const matrices[] = {scalar_gemm, packet_gemm, reference_gemm};
static stage *const stages[] = {scalar_fft, packet_fft, reference_fft};
static score *const scores[] = {scalar_score, packet_score, reference_score};
static double a[65536], b[65536], c[65536], expected[65536];
static float x[4096], y[4096];
static volatile uint64_t sink;
static uint64_t nanoseconds(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) abort();
    return (uint64_t)t.tv_sec*1000000000 + t.tv_nsec;
}
static void measure(int op, size_t rows, size_t inner, size_t n, size_t offset) {
    size_t count = op == 0 ? rows*n : op == 1 ? 2*n : 1;
    int repeats = op == 0 ? (n < 64 ? 8 : 1) : op == 1 ? 64 : 1024;
    float result = 0, gold = 0;
    // The reference and each arm must write every output before their timed calls.
    for (int trial = -2; trial < 15; ++trial) {
        for (int pass = 0; pass < (trial == -2 ? 1 : 2); ++pass) {
            int arm = trial == -2 ? 2 : ((trial + 2 + pass) % 2);
            double *out = arm == 2 ? expected : c;
            memset(out, arm == 2 ? 0xaa : 0x55, count*sizeof(*out));
            uint64_t start = nanoseconds();
            for (int k = 0; k < (trial < 0 ? 1 : repeats); ++k) {
                if (op == 0) matrices[arm](a+offset, b+offset, out, rows, inner, n);
                else if (op == 1) stages[arm](a+offset, b+offset, a+32768, b+32768, out, n/2);
                else result = scores[arm](x+offset, y+offset, n, op == 3);
            }
            uint64_t dt = nanoseconds()-start;
            if (op >= 2) {
                if (arm == 2) gold = result;
                else if (memcmp(&gold, &result, sizeof result)) abort();
                uint32_t bits;
                memcpy(&bits, &result, sizeof bits);
                sink += bits;
            } else {
                if (arm != 2 && memcmp(c, expected, count*sizeof(*out))) abort();
                uint64_t bits;
                memcpy(&bits, out+count-1, sizeof bits);
                sink += bits;
            }
            if (trial >= 0)
                printf("%d,%zu,%zu,%zu,%zu,%d,%d,%d,%llu\n", op, rows, inner, n, offset,
                       trial, arm, repeats, (unsigned long long)dt);
        }
    }
}
int main(void) {
    uint32_t state = 123;
    for (size_t i = 0; i < 65536; ++i) {
        state = state*1664525u + 1013904223u;
        a[i] = ((int32_t)state)*0x1p-31;
        state = state*1664525u + 1013904223u;
        b[i] = ((int32_t)state)*0x1p-31;
        if (i < 4096) { x[i] = a[i]; y[i] = b[i]; }
    }
    size_t dims[] = {31,32,33,127,128,129};
    for (size_t i = 0; i < sizeof dims/sizeof *dims; ++i)
        measure(0, dims[i], dims[i], dims[i], i%2);
    measure(0, 128, 257, 131, 1);
    size_t fft[] = {64,1024,16384};
    for (size_t i = 0; i < sizeof fft/sizeof *fft; ++i) measure(1,1,0,fft[i],i%2);
    size_t lengths[] = {7,8,9,63,64,65,384,768,1536};
    for (int op = 2; op < 4; ++op)
        for (size_t i = 0; i < sizeof lengths/sizeof *lengths; ++i)
            measure(op,1,0,lengths[i],i%2);
    fprintf(stderr,"checksum %016llx\n",(unsigned long long)sink);
}
