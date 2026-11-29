// Place all four operands of a packet call at the last accessible word of a mapping.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

typedef void operation(const void *, const void *, const void *, void *);
extern operation mul_add32x4, mul_add32x8, mul_add64x2, mul_add64x4;

static void check(operation *call, size_t bytes, size_t width) {
    size_t page = (size_t)sysconf(_SC_PAGESIZE);
    unsigned char *maps[4], *p[4];
    for (size_t i = 0; i < 4; ++i) {
        maps[i] = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (maps[i] == MAP_FAILED || mprotect(maps[i] + page, page, PROT_NONE)) abort();
        p[i] = maps[i] + page - bytes;
        memset(p[i] - 1, 0x55, bytes + 1);
        // All bits set to zero in A and B; C's distinct positive subnormals pass through FMA.
        if (i < 2) memset(p[i], 0, bytes);
        if (i == 2) {
            memset(p[i], 0, bytes);
            for (size_t j = 0; j < bytes; j += width) p[i][j] = 1 + j/width;
        }
    }
    call(p[0], p[1], p[2], p[3]);
    if (p[3][-1] != 0x55 || memcmp(p[2], p[3], bytes)) abort();
    for (size_t i = 0; i < 4; ++i)
        if (munmap(maps[i], 2 * page)) abort();
}

int main(void) {
    check(mul_add32x4, 16, 4);
    check(mul_add32x8, 32, 4);
    check(mul_add64x2, 16, 8);
    check(mul_add64x4, 32, 8);
    puts("4 packet ends and leading sentinels passed");
}
