#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <valgrind/memcheck.h>
#include "hirsel_core_rt.h"

typedef HirselCoreContext Context;
typedef HirselCoreBuffer Bytes;
typedef struct { uint8_t value, status; } Bool;
extern Context *hirsel_core_test_context_new(uint64_t);
extern Bool keygen_vector(Context *, const Bytes *, uint64_t);
extern Bool encap_vector(Context *, const Bytes *, uint64_t);
extern Bool seeded_vector(Context *, const Bytes *, uint64_t);
extern Bool expanded_vector(Context *, const Bytes *, uint64_t, Bytes *, uint64_t);
extern Bool expanded_key_ok(Context *, const Bytes *, uint64_t);

extern void __real_hirsel_core_ct_erase(uint8_t *, uint64_t);
static unsigned erased;
void __wrap_hirsel_core_ct_erase(uint8_t *p, uint64_t n) {
    __real_hirsel_core_ct_erase(p, n);
    for (size_t i = 0; i < n; ++i) assert(!p[i]);
    ++erased;
}

static uint16_t read_u16(FILE *f) {
    int lo = fgetc(f), hi = fgetc(f);
    assert(lo != EOF && hi != EOF);
    return (uint16_t)(lo | hi << 8);
}

static void check(Bool result, bool expected, int kind, unsigned id) {
    if (result.status || result.value != expected) {
        fprintf(stderr, "ML-KEM %c tcId %u returned %u, status %u; expected %u\n",
                kind, id, result.value, result.status, expected);
        abort();
    }
}

int main(int argc, char **argv) {
    assert(argc == 2 || argc == 3);
    const bool trace = argc == 3;
    FILE *f = fopen(argv[1], "rb");
    assert(f);
    unsigned counts[256] = {0};
    int kind;
    while ((kind = fgetc(f)) != EOF) {
        unsigned id = read_u16(f);
        unsigned size;
        bool valid = true;
        switch (kind) {
            case 'G': size = 64 + 1184 + 2400; break;
            case 'E': size = 32 + 1184 + 32 + 1088 + 32; break;
            case 'D': size = 2400 + 1088 + 32; break;
            case 'S': size = 64 + 1184 + 32 + 1088 + 32; break;
            case 'K':
                valid = fgetc(f) == 1;
                size = read_u16(f);
                break;
            default: abort();
        }
        // Only published oracle data and observable output live in the caller.
        uint8_t fixture[3648];
        assert(size <= sizeof fixture && fread(fixture, 1, size, f) == size);
        if (trace && !(kind == 'D' && (id == 86 || id == 87))) continue;
        Bytes row = {fixture, size, 0};
        Context *ctx = hirsel_core_test_context_new(1u << 20);
        assert(ctx && hirsel_core_step_enter(ctx, 100000000));
        unsigned before = erased;
        switch (kind) {
            case 'G': check(keygen_vector(ctx, &row, 0), true, kind, id); break;
            case 'E': check(encap_vector(ctx, &row, 0), true, kind, id); break;
            case 'S': check(seeded_vector(ctx, &row, 0), true, kind, id); break;
            case 'K': check(expanded_key_ok(ctx, &row, 0), valid, kind, id); break;
            case 'D': {
                uint8_t derived[32];
                Bytes out = {derived, 0, sizeof derived};
                if (trace) {
                    VALGRIND_MAKE_MEM_UNDEFINED(fixture, 1152);
                    VALGRIND_MAKE_MEM_UNDEFINED(fixture + 2368, 32);
                }
                check(expanded_vector(ctx, &row, 4096, &out, 0), true, kind, id);
                VALGRIND_MAKE_MEM_DEFINED(derived, sizeof derived);
                assert(out.len == 32 && !memcmp(derived, fixture + 3488, 32));
                if (id == 86 || id == 87) {
                    out.len = 0;
                    memset(derived, 0x5a, sizeof derived);
                    check(expanded_vector(ctx, &row, 4095, &out, 0), true, kind, id);
                    assert(out.len == 0);
                    for (size_t j = 0; j < sizeof derived; ++j) assert(derived[j] == 0x5a);
                }
                break;
            }
        }
        if (kind != 'K') assert(erased - before >= (kind == 'E' ? 1u : 2u));
        ++counts[kind];
        hirsel_core_step_leave(ctx);
        hirsel_core_context_free(ctx);
    }
    assert(!ferror(f));
    fclose(f);
    if (trace) assert(counts['D'] == 2);
    else assert(counts['G'] == 125 && counts['E'] == 158 && counts['D'] == 13 &&
                counts['S'] == 161 && counts['K'] == 19);
    return 0;
}
