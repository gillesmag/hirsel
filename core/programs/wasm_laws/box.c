// The contained laws' C half (docs/spec/foreign.md, "Contained laws"). The
// functions whose operators a law counts are in box_traps.s.
#include "native.h"

__attribute__((import_module("wasi_snapshot_preview1"), import_name("clock_time_get")))
int32_t wasi_clock_time_get(int32_t id, uint64_t precision, uint64_t *time);
__attribute__((import_module("wasi_snapshot_preview1"), import_name("proc_exit")))
_Noreturn void wasi_proc_exit(int32_t code);

static uint64_t entries;
static uint32_t area_mode;
static _Alignas(8) uint8_t area[4096];
static uint64_t now;
static struct { uint64_t value; uint32_t used; } cells[8];

// Every export except loan_area counts its entry; box_traps.s calls this too.
void bump(void) { entries++; }

void guest_exit(int32_t code) { wasi_proc_exit(code); }

void *hwl_make(void) {
    bump();
    for (int i = 0; i < 8; i++) {
        if (!cells[i].used) {
            cells[i].used = 1;
            return &cells[i];
        }
    }
    return 0;
}

int32_t hwl_free(void *p) {
    bump();
    for (int i = 0; i < 8; i++) {
        if (p == &cells[i]) {
            cells[i].used = 0;
            return 0;
        }
    }
    return -1;
}

uint64_t hwl_live(void) {
    bump();
    uint64_t live = 0;
    for (int i = 0; i < 8; i++) live += cells[i].used;
    return live;
}

int32_t hwl_grow(uint32_t pages) {
    bump();
    return (int32_t)__builtin_wasm_memory_grow(0, pages);
}

uint64_t hwl_fill(uint8_t *b_ptr, uint32_t b_len) {
    bump();
    for (uint32_t i = 0; i < b_len; i++) ((volatile uint8_t *)b_ptr)[i] = 0xAB;
    return b_len;
}

uint64_t hwl_sum(const uint8_t *b_ptr, uint32_t b_len) {
    bump();
    uint64_t sum = 0;
    for (uint32_t i = 0; i < b_len; i++) sum += b_ptr[i];
    return sum;
}

uint64_t hwl_typed_words(const uint8_t *prefix_ptr, uint32_t prefix_len,
                         const uint32_t *src_ptr, uint32_t src_len,
                         uint32_t *dst_ptr, uint32_t dst_len,
                         const uint64_t *empty_ptr, uint32_t empty_len) {
    bump();
    uintptr_t base = (uintptr_t)prefix_ptr;
    if (prefix_len != 3 || src_len != 3 || dst_len != 3 || empty_len != 0 ||
        base == 0 || base % 8 != 0 || (uintptr_t)src_ptr != base + 8 ||
        (uintptr_t)dst_ptr != base + 24 || (uintptr_t)empty_ptr != base + 40) {
        return UINT64_MAX;
    }
    for (uint32_t i = 0; i < dst_len; i++) dst_ptr[i] += src_ptr[i];
    uint64_t sum = src_ptr[0] + src_ptr[1] + src_ptr[2] + prefix_ptr[2];
    uint32_t zero = 0;
    __builtin_memcpy((uint8_t *)src_ptr, &zero, sizeof zero);
    return sum;
}

void hwl_write_float_loans(float *narrow_ptr, uint32_t narrow_len,
                           double *wide_ptr, uint32_t wide_len) {
    bump();
    if (narrow_len != 2 || wide_len != 2) __builtin_trap();
    uint32_t narrow = 0xffa00001u;
    uint64_t wide = 0x7ff8dead00000001ull;
    __builtin_memcpy(narrow_ptr, &narrow, sizeof narrow);
    __builtin_memcpy(wide_ptr, &wide, sizeof wide);
    narrow_ptr[1] = -0.0f;
    wide_ptr[1] = 9.0;
}

uint64_t hwl_read_float_loans(const float *narrow_ptr, uint32_t narrow_len,
                              const double *wide_ptr, uint32_t wide_len, uint32_t pick) {
    bump();
    if (narrow_len != 2 || wide_len != 2) __builtin_trap();
    if (pick < 2) {
        uint32_t bits;
        __builtin_memcpy(&bits, narrow_ptr + pick, sizeof bits);
        return bits;
    }
    uint64_t bits;
    __builtin_memcpy(&bits, wide_ptr + (pick - 2), sizeof bits);
    return bits;
}

uint64_t hwl_fill_trap(uint8_t *b_ptr, uint32_t b_len) {
    bump();
    for (uint32_t i = 0; i < b_len; i++) ((volatile uint8_t *)b_ptr)[i] = 0xAB;
    __builtin_trap();
}

void *hwl_fill_cell(uint8_t *b_ptr, uint32_t b_len, uint32_t pick) {
    bump();
    for (uint32_t i = 0; i < b_len; i++) ((volatile uint8_t *)b_ptr)[i] = 0xAB;
    return pick < 8 ? &cells[pick] : 0;
}

uint64_t hwl_fill_spin(uint8_t *b_ptr, uint32_t b_len, uint64_t n) {
    bump();
    for (uint32_t i = 0; i < b_len; i++) ((volatile uint8_t *)b_ptr)[i] = 0xAB;
    volatile uint64_t spun = 0;
    while (spun < n) spun = spun + 1;
    return spun;
}

int32_t hwl_clock(void) {
    bump();
    return wasi_clock_time_get(0, 1, &now);
}

uint64_t hwl_count(void) {
    bump();
    return entries;
}

int32_t hwl_set_area(uint32_t mode) {
    bump();
    area_mode = mode;
    return 0;
}

uint32_t hwl_loan_area(uint32_t n) {
    if (area_mode == 1) return (uint32_t)__builtin_wasm_memory_size(0) * 65536u - 8u;
    if (n > sizeof area) __builtin_trap();
    return (uint32_t)(uintptr_t)area;
}
