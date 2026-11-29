// Compile twice with -O3 -ffp-contract=off, once with -DPACKETS.
// These pointer kernels measure arithmetic and indexing apart from guest metering.
#include <stddef.h>
#define memcpy __builtin_memcpy

#ifdef PACKETS
typedef double D4 __attribute__((ext_vector_type(4)));
typedef float F8 __attribute__((ext_vector_type(8)));
#define NAME(x) packet_##x
#else
#ifdef REFERENCE
#define NAME(x) reference_##x
#else
#define NAME(x) scalar_##x
#endif
#endif

void NAME(gemm)(const double *restrict a, const double *restrict b, double *restrict c,
                size_t rows, size_t inner, size_t cols) {
    for (size_t i = 0; i < rows; ++i) {
        size_t j = 0;
        for (; cols - j >= 4; j += 4) {
#ifdef PACKETS
            D4 acc = 0;
            for (size_t k = 0; k < inner; ++k) {
                D4 x;
                memcpy(&x, b + k * cols + j, sizeof x);
                acc += a[i * inner + k] * x;
            }
            memcpy(c + i * cols + j, &acc, sizeof acc);
#else
            double acc[4] = {0};
            for (size_t k = 0; k < inner; ++k)
                for (size_t lane = 0; lane < 4; ++lane)
                    acc[lane] += a[i * inner + k] * b[k * cols + j + lane];
            memcpy(c + i * cols + j, acc, sizeof acc);
#endif
        }
        for (; j < cols; ++j) {
            double acc = 0;
            for (size_t k = 0; k < inner; ++k) acc += a[i * inner + k] * b[k * cols + j];
            c[i * cols + j] = acc;
        }
    }
}

// One radix-2 stage. Each position reads distinct inputs and writes both legs.
void NAME(fft)(const double *restrict re, const double *restrict im, const double *restrict wr,
               const double *restrict wi, double *restrict out, size_t h) {
    size_t j = 0;
#ifdef PACKETS
    for (; h - j >= 4; j += 4) {
        D4 ar, ai, br, bi, r, t;
        memcpy(&ar, re+j, sizeof ar); memcpy(&ai, im+j, sizeof ai);
        memcpy(&br, re+h+j, sizeof br); memcpy(&bi, im+h+j, sizeof bi);
        memcpy(&r, wr+j, sizeof r); memcpy(&t, wi+j, sizeof t);
        D4 x = br*r - bi*t, y = br*t + bi*r;
        D4 lr = ar+x, hr = ar-x, li = ai+y, hi = ai-y;
        memcpy(out+j, &lr, sizeof lr); memcpy(out+h+j, &hr, sizeof hr);
        memcpy(out+2*h+j, &li, sizeof li); memcpy(out+3*h+j, &hi, sizeof hi);
    }
#endif
    for (; j < h; ++j) {
        double x = re[h+j]*wr[j] - im[h+j]*wi[j];
        double y = re[h+j]*wi[j] + im[h+j]*wr[j];
        out[j] = re[j]+x; out[h+j] = re[j]-x;
        out[2*h+j] = im[j]+y; out[3*h+j] = im[j]-y;
    }
}

float NAME(score)(const float *a, const float *b, size_t n, int l2) {
    size_t i = 0;
    float residues[8] = {0};
#ifdef PACKETS
    F8 acc = 0;
    for (; n - i >= 8; i += 8) {
        F8 x, y;
        memcpy(&x, a+i, sizeof x); memcpy(&y, b+i, sizeof y);
        if (l2) { x -= y; y = x; }
        acc += x*y;
    }
    memcpy(residues, &acc, sizeof acc);
#else
    for (; n - i >= 8; i += 8)
        for (size_t k = 0; k < 8; ++k) {
            float x = a[i+k], y = b[i+k];
            if (l2) { x -= y; y = x; }
            residues[k] += x*y;
        }
#endif
    for (size_t stride = 1; stride < 8; stride *= 2)
        for (size_t k = 0; k < 8; k += 2*stride)
            residues[k] += residues[k+stride];
    float sum = residues[0];
    for (; i < n; ++i) {
        float x = a[i], y = b[i];
        if (l2) { x -= y; y = x; }
        sum += x*y;
    }
    return l2 ? -sum : sum;
}
