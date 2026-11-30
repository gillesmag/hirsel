#include <fcntl.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

struct transfer_costs {
    _Atomic uint64_t ready;
    _Atomic uint64_t copy_bytes;
    _Atomic uint64_t backing_allocations;
};

static struct transfer_costs *costs;

__attribute__((constructor)) static void map_costs(void) {
    const char *path = getenv("HIRSEL_S4_COSTS");
    if (!path) return;
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) _exit(81);
    void *mapping = mmap(NULL, sizeof(*costs), PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (mapping == MAP_FAILED) _exit(82);
    costs = mapping;
    atomic_store_explicit(&costs->ready, 1, memory_order_relaxed);
}

extern void *__real_memcpy(void *, const void *, size_t);
extern void *__real_memmove(void *, const void *, size_t);
extern void *__real_malloc(size_t);
extern void *__real_calloc(size_t, size_t);
extern void *__real_realloc(void *, size_t);
extern void *__real_aligned_alloc(size_t, size_t);
extern int __real_posix_memalign(void **, size_t, size_t);

static void observe_copy(size_t bytes) {
    if (costs) atomic_fetch_add_explicit(&costs->copy_bytes, bytes, memory_order_relaxed);
}

static void observe_allocation(int succeeded) {
    if (costs && succeeded)
        atomic_fetch_add_explicit(&costs->backing_allocations, 1, memory_order_relaxed);
}

void *__wrap_memcpy(void *dst, const void *src, size_t bytes) {
    void *result = __real_memcpy(dst, src, bytes);
    observe_copy(bytes);
    return result;
}

void *__wrap_memmove(void *dst, const void *src, size_t bytes) {
    void *result = __real_memmove(dst, src, bytes);
    observe_copy(bytes);
    return result;
}

void *__wrap_malloc(size_t bytes) {
    void *result = __real_malloc(bytes);
    observe_allocation(result != NULL);
    return result;
}

void *__wrap_calloc(size_t count, size_t bytes) {
    void *result = __real_calloc(count, bytes);
    observe_allocation(result != NULL);
    return result;
}

void *__wrap_realloc(void *ptr, size_t bytes) {
    void *result = __real_realloc(ptr, bytes);
    observe_allocation(result != NULL);
    return result;
}

void *__wrap_aligned_alloc(size_t alignment, size_t bytes) {
    void *result = __real_aligned_alloc(alignment, bytes);
    observe_allocation(result != NULL);
    return result;
}

int __wrap_posix_memalign(void **ptr, size_t alignment, size_t bytes) {
    int result = __real_posix_memalign(ptr, alignment, bytes);
    observe_allocation(result == 0);
    return result;
}
