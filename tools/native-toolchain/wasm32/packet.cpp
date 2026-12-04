// Tls13(Aes128GcmSha256) packet provider (freestanding C++17 for wasm32 compute).
//
// The native reference is hirsel-core-net's traffic import and the hirsel-rt-host
// packet adapters: refusal order, outcome tags and counter rules follow them.
// Keys live only in this instance's fixed tables; no entry point returns key bytes.
//
// AES and GHASH are the constant-time portable paths from ring 0.17.14, 32-bit
// word size: crypto/fipsmodule/aes/aes_nohw.c and src/aead/gcm/fallback.rs
// (the latter based on BoringSSL crypto/fipsmodule/modes/gcm_nohw.c).
//
// Copyright (c) 2019, Google Inc.
//
// Permission to use, copy, modify, and/or distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
// SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
// OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
// CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
#include <stddef.h>
#include <stdint.h>

extern "C" void hirsel_core_sha256_blocks(uint32_t *state, const uint8_t *data, uint64_t blocks);

namespace {

// ---- Memory hygiene --------------------------------------------------------

void wipe(void *p, size_t n) {
    volatile uint8_t *v = static_cast<volatile uint8_t *>(p);
    while (n--) *v++ = 0;
}

// Frames of the entry point's callees (SHA-256 message schedule, AES key
// expansion, bitsliced batches) sit just below the entry frame. This frame
// covers them once the callees return.
constexpr size_t SCRUB_BYTES = 4096;

__attribute__((noinline)) void scrub_stack() {
    volatile uint32_t pad[SCRUB_BYTES / 4];
    for (size_t i = 0; i < SCRUB_BYTES / 4; i++) pad[i] = 0;
}

uint32_t load_be32(const uint8_t *p) {
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}

uint64_t load_be64(const uint8_t *p) {
    return (uint64_t)load_be32(p) << 32 | load_be32(p + 4);
}

void store_be32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24);
    p[1] = (uint8_t)(v >> 16);
    p[2] = (uint8_t)(v >> 8);
    p[3] = (uint8_t)v;
}

void store_be64(uint8_t *p, uint64_t v) {
    store_be32(p, (uint32_t)(v >> 32));
    store_be32(p + 4, (uint32_t)v);
}

// ---- SHA-256, HMAC-SHA256 and TLS 1.3 HKDF-Expand-Label --------------------

struct Sha256 {
    uint32_t h[8];
    uint8_t buf[64];
    uint32_t used;
    uint64_t total;

    void init() {
        static const uint32_t iv[8] = {0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                                       0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
        for (int i = 0; i < 8; i++) h[i] = iv[i];
        used = 0;
        total = 0;
    }

    void update(const uint8_t *p, size_t n) {
        total += n;
        while (n) {
            size_t take = 64 - used < n ? 64 - used : n;
            for (size_t i = 0; i < take; i++) buf[used + i] = p[i];
            used += (uint32_t)take;
            p += take;
            n -= take;
            if (used == 64) {
                hirsel_core_sha256_blocks(h, buf, 1);
                used = 0;
            }
        }
    }

    void finish(uint8_t out[32]) {
        uint64_t bits = total * 8;
        uint8_t pad = 0x80;
        update(&pad, 1);
        pad = 0;
        while (used != 56) update(&pad, 1);
        uint8_t len[8];
        store_be64(len, bits);
        update(len, 8);
        for (int i = 0; i < 8; i++) store_be32(out + 4 * i, h[i]);
        wipe(this, sizeof(*this));
    }
};

// HMAC-SHA256 with a 32-byte key over the concatenation of two spans.
void hmac_sha256(const uint8_t key[32], const uint8_t *a, size_t a_len, const uint8_t *b,
                 size_t b_len, uint8_t out[32]) {
    uint8_t pad[64];
    uint8_t inner[32];
    Sha256 sha;
    for (int i = 0; i < 64; i++) pad[i] = (i < 32 ? key[i] : 0) ^ 0x36;
    sha.init();
    sha.update(pad, 64);
    sha.update(a, a_len);
    sha.update(b, b_len);
    sha.finish(inner);
    for (int i = 0; i < 64; i++) pad[i] = (i < 32 ? key[i] : 0) ^ 0x5c;
    sha.init();
    sha.update(pad, 64);
    sha.update(inner, 32);
    sha.finish(out);
    wipe(pad, sizeof(pad));
    wipe(inner, sizeof(inner));
}

// RFC 8446 7.1 HKDF-Expand-Label(secret, label, "", length) for length <= 32.
void expand_label(const uint8_t secret[32], const char *label, uint8_t label_len, uint8_t *out,
                  uint8_t length) {
    uint8_t info[2 + 1 + 6 + 12 + 1 + 1];
    size_t n = 0;
    info[n++] = 0;
    info[n++] = length;
    info[n++] = (uint8_t)(6 + label_len);
    const char prefix[] = "tls13 ";
    for (int i = 0; i < 6; i++) info[n++] = (uint8_t)prefix[i];
    for (uint8_t i = 0; i < label_len; i++) info[n++] = (uint8_t)label[i];
    info[n++] = 0;  // empty context
    info[n++] = 1;  // HKDF-Expand block counter T(1)
    uint8_t block[32];
    hmac_sha256(secret, info, n, nullptr, 0, block);
    for (uint8_t i = 0; i < length; i++) out[i] = block[i];
    wipe(block, sizeof(block));
}

// ---- AES-128 (ring aes_nohw.c, 32-bit words, batches of two blocks) --------

typedef uint32_t aes_word_t;
constexpr size_t BATCH_SIZE = 2;
constexpr size_t BLOCK_WORDS = 4;
constexpr aes_word_t ROW0_MASK = 0x03030303;
constexpr aes_word_t ROW1_MASK = 0x0c0c0c0c;
constexpr aes_word_t ROW2_MASK = 0x30303030;
constexpr aes_word_t ROW3_MASK = 0xc0c0c0c0;
constexpr size_t ROUNDS = 10;

struct Batch {
    aes_word_t w[8];
};

struct AesSchedule {
    Batch keys[ROUNDS + 1];
};

inline aes_word_t shift_left(aes_word_t a, aes_word_t i) { return a << (i * BATCH_SIZE); }
inline aes_word_t shift_right(aes_word_t a, aes_word_t i) { return a >> (i * BATCH_SIZE); }

inline void batch_set(Batch *batch, const aes_word_t in[BLOCK_WORDS], size_t i) {
    batch->w[i] = in[0];
    batch->w[i + 2] = in[1];
    batch->w[i + 4] = in[2];
    batch->w[i + 6] = in[3];
}

inline void batch_get(const Batch *batch, aes_word_t out[BLOCK_WORDS], size_t i) {
    out[0] = batch->w[i];
    out[1] = batch->w[i + 2];
    out[2] = batch->w[i + 4];
    out[3] = batch->w[i + 6];
}

inline aes_word_t delta_swap(aes_word_t a, aes_word_t mask, aes_word_t shift) {
    aes_word_t b = (a ^ (a >> shift)) & mask;
    return a ^ b ^ (b << shift);
}

inline uint32_t compact_word(uint32_t a) {
    a = delta_swap(a, 0x00cc00cc, 6);
    a = delta_swap(a, 0x0000f0f0, 12);
    return a;
}

inline uint32_t uncompact_word(uint32_t a) {
    a = delta_swap(a, 0x0000f0f0, 12);
    a = delta_swap(a, 0x00cc00cc, 6);
    return a;
}

inline uint32_t word_from_bytes(uint8_t a0, uint8_t a1, uint8_t a2, uint8_t a3) {
    return (uint32_t)a0 | ((uint32_t)a1 << 8) | ((uint32_t)a2 << 16) | ((uint32_t)a3 << 24);
}

inline uint8_t lo(uint32_t a) { return (uint8_t)a; }

inline void compact_block(aes_word_t out[BLOCK_WORDS], const uint8_t in[16]) {
    __builtin_memcpy(out, in, 16);
    uint32_t a0 = compact_word(out[0]);
    uint32_t a1 = compact_word(out[1]);
    uint32_t a2 = compact_word(out[2]);
    uint32_t a3 = compact_word(out[3]);
    out[0] = word_from_bytes(lo(a0), lo(a1), lo(a2), lo(a3));
    out[1] = word_from_bytes(lo(a0 >> 8), lo(a1 >> 8), lo(a2 >> 8), lo(a3 >> 8));
    out[2] = word_from_bytes(lo(a0 >> 16), lo(a1 >> 16), lo(a2 >> 16), lo(a3 >> 16));
    out[3] = word_from_bytes(lo(a0 >> 24), lo(a1 >> 24), lo(a2 >> 24), lo(a3 >> 24));
}

inline void uncompact_block(uint8_t out[16], const aes_word_t in[BLOCK_WORDS]) {
    uint32_t a0 = in[0];
    uint32_t a1 = in[1];
    uint32_t a2 = in[2];
    uint32_t a3 = in[3];
    uint32_t b0 = word_from_bytes(lo(a0), lo(a1), lo(a2), lo(a3));
    uint32_t b1 = word_from_bytes(lo(a0 >> 8), lo(a1 >> 8), lo(a2 >> 8), lo(a3 >> 8));
    uint32_t b2 = word_from_bytes(lo(a0 >> 16), lo(a1 >> 16), lo(a2 >> 16), lo(a3 >> 16));
    uint32_t b3 = word_from_bytes(lo(a0 >> 24), lo(a1 >> 24), lo(a2 >> 24), lo(a3 >> 24));
    b0 = uncompact_word(b0);
    b1 = uncompact_word(b1);
    b2 = uncompact_word(b2);
    b3 = uncompact_word(b3);
    __builtin_memcpy(out, &b0, 4);
    __builtin_memcpy(out + 4, &b1, 4);
    __builtin_memcpy(out + 8, &b2, 4);
    __builtin_memcpy(out + 12, &b3, 4);
}

inline void swap_bits(aes_word_t *a, aes_word_t *b, uint32_t mask, aes_word_t shift) {
    aes_word_t swap = ((*a >> shift) ^ *b) & mask;
    *a ^= swap << shift;
    *b ^= swap;
}

void transpose(Batch *batch) {
    swap_bits(&batch->w[0], &batch->w[1], 0x55555555, 1);
    swap_bits(&batch->w[2], &batch->w[3], 0x55555555, 1);
    swap_bits(&batch->w[4], &batch->w[5], 0x55555555, 1);
    swap_bits(&batch->w[6], &batch->w[7], 0x55555555, 1);
}

void to_batch(Batch *out, const uint8_t *in, size_t num_blocks) {
    for (size_t i = 0; i < 8; i++) out->w[i] = 0;
    for (size_t i = 0; i < num_blocks; i++) {
        aes_word_t block[BLOCK_WORDS];
        compact_block(block, in + 16 * i);
        batch_set(out, block, i);
    }
    transpose(out);
}

void from_batch(uint8_t *out, size_t num_blocks, const Batch *batch) {
    Batch copy = *batch;
    transpose(&copy);
    for (size_t i = 0; i < num_blocks; i++) {
        aes_word_t block[BLOCK_WORDS];
        batch_get(&copy, block, i);
        uncompact_block(out + 16 * i, block);
    }
}

void add_round_key(Batch *batch, const Batch *key) {
    for (size_t i = 0; i < 8; i++) batch->w[i] ^= key->w[i];
}

// Boyar-Peralta S-box circuit, as in aes_nohw_sub_bytes.
void sub_bytes(Batch *batch) {
    aes_word_t x0 = batch->w[7];
    aes_word_t x1 = batch->w[6];
    aes_word_t x2 = batch->w[5];
    aes_word_t x3 = batch->w[4];
    aes_word_t x4 = batch->w[3];
    aes_word_t x5 = batch->w[2];
    aes_word_t x6 = batch->w[1];
    aes_word_t x7 = batch->w[0];

    aes_word_t y14 = x3 ^ x5;
    aes_word_t y13 = x0 ^ x6;
    aes_word_t y9 = x0 ^ x3;
    aes_word_t y8 = x0 ^ x5;
    aes_word_t t0 = x1 ^ x2;
    aes_word_t y1 = t0 ^ x7;
    aes_word_t y4 = y1 ^ x3;
    aes_word_t y12 = y13 ^ y14;
    aes_word_t y2 = y1 ^ x0;
    aes_word_t y5 = y1 ^ x6;
    aes_word_t y3 = y5 ^ y8;
    aes_word_t t1 = x4 ^ y12;
    aes_word_t y15 = t1 ^ x5;
    aes_word_t y20 = t1 ^ x1;
    aes_word_t y6 = y15 ^ x7;
    aes_word_t y10 = y15 ^ t0;
    aes_word_t y11 = y20 ^ y9;
    aes_word_t y7 = x7 ^ y11;
    aes_word_t y17 = y10 ^ y11;
    aes_word_t y19 = y10 ^ y8;
    aes_word_t y16 = t0 ^ y11;
    aes_word_t y21 = y13 ^ y16;
    aes_word_t y18 = x0 ^ y16;

    aes_word_t t2 = y12 & y15;
    aes_word_t t3 = y3 & y6;
    aes_word_t t4 = t3 ^ t2;
    aes_word_t t5 = y4 & x7;
    aes_word_t t6 = t5 ^ t2;
    aes_word_t t7 = y13 & y16;
    aes_word_t t8 = y5 & y1;
    aes_word_t t9 = t8 ^ t7;
    aes_word_t t10 = y2 & y7;
    aes_word_t t11 = t10 ^ t7;
    aes_word_t t12 = y9 & y11;
    aes_word_t t13 = y14 & y17;
    aes_word_t t14 = t13 ^ t12;
    aes_word_t t15 = y8 & y10;
    aes_word_t t16 = t15 ^ t12;
    aes_word_t t17 = t4 ^ t14;
    aes_word_t t18 = t6 ^ t16;
    aes_word_t t19 = t9 ^ t14;
    aes_word_t t20 = t11 ^ t16;
    aes_word_t t21 = t17 ^ y20;
    aes_word_t t22 = t18 ^ y19;
    aes_word_t t23 = t19 ^ y21;
    aes_word_t t24 = t20 ^ y18;
    aes_word_t t25 = t21 ^ t22;
    aes_word_t t26 = t21 & t23;
    aes_word_t t27 = t24 ^ t26;
    aes_word_t t28 = t25 & t27;
    aes_word_t t29 = t28 ^ t22;
    aes_word_t t30 = t23 ^ t24;
    aes_word_t t31 = t22 ^ t26;
    aes_word_t t32 = t31 & t30;
    aes_word_t t33 = t32 ^ t24;
    aes_word_t t34 = t23 ^ t33;
    aes_word_t t35 = t27 ^ t33;
    aes_word_t t36 = t24 & t35;
    aes_word_t t37 = t36 ^ t34;
    aes_word_t t38 = t27 ^ t36;
    aes_word_t t39 = t29 & t38;
    aes_word_t t40 = t25 ^ t39;
    aes_word_t t41 = t40 ^ t37;
    aes_word_t t42 = t29 ^ t33;
    aes_word_t t43 = t29 ^ t40;
    aes_word_t t44 = t33 ^ t37;
    aes_word_t t45 = t42 ^ t41;
    aes_word_t z0 = t44 & y15;
    aes_word_t z1 = t37 & y6;
    aes_word_t z2 = t33 & x7;
    aes_word_t z3 = t43 & y16;
    aes_word_t z4 = t40 & y1;
    aes_word_t z5 = t29 & y7;
    aes_word_t z6 = t42 & y11;
    aes_word_t z7 = t45 & y17;
    aes_word_t z8 = t41 & y10;
    aes_word_t z9 = t44 & y12;
    aes_word_t z10 = t37 & y3;
    aes_word_t z11 = t33 & y4;
    aes_word_t z12 = t43 & y13;
    aes_word_t z13 = t40 & y5;
    aes_word_t z14 = t29 & y2;
    aes_word_t z15 = t42 & y9;
    aes_word_t z16 = t45 & y14;
    aes_word_t z17 = t41 & y8;

    aes_word_t t46 = z15 ^ z16;
    aes_word_t t47 = z10 ^ z11;
    aes_word_t t48 = z5 ^ z13;
    aes_word_t t49 = z9 ^ z10;
    aes_word_t t50 = z2 ^ z12;
    aes_word_t t51 = z2 ^ z5;
    aes_word_t t52 = z7 ^ z8;
    aes_word_t t53 = z0 ^ z3;
    aes_word_t t54 = z6 ^ z7;
    aes_word_t t55 = z16 ^ z17;
    aes_word_t t56 = z12 ^ t48;
    aes_word_t t57 = t50 ^ t53;
    aes_word_t t58 = z4 ^ t46;
    aes_word_t t59 = z3 ^ t54;
    aes_word_t t60 = t46 ^ t57;
    aes_word_t t61 = z14 ^ t57;
    aes_word_t t62 = t52 ^ t58;
    aes_word_t t63 = t49 ^ t58;
    aes_word_t t64 = z4 ^ t59;
    aes_word_t t65 = t61 ^ t62;
    aes_word_t t66 = z1 ^ t63;
    aes_word_t s0 = t59 ^ t63;
    aes_word_t s6 = t56 ^ ~t62;
    aes_word_t s7 = t48 ^ ~t60;
    aes_word_t t67 = t64 ^ t65;
    aes_word_t s3 = t53 ^ t66;
    aes_word_t s4 = t51 ^ t66;
    aes_word_t s5 = t47 ^ t65;
    aes_word_t s1 = t64 ^ ~s3;
    aes_word_t s2 = t55 ^ ~t67;

    batch->w[0] = s7;
    batch->w[1] = s6;
    batch->w[2] = s5;
    batch->w[3] = s4;
    batch->w[4] = s3;
    batch->w[5] = s2;
    batch->w[6] = s1;
    batch->w[7] = s0;
}

inline aes_word_t rotate_cols_right(aes_word_t v, aes_word_t n) {
    return shift_right(v, n * 4) | shift_left(v, 16 - n * 4);
}

void shift_rows(Batch *batch) {
    for (size_t i = 0; i < 8; i++) {
        aes_word_t row0 = batch->w[i] & ROW0_MASK;
        aes_word_t row1 = batch->w[i] & ROW1_MASK;
        aes_word_t row2 = batch->w[i] & ROW2_MASK;
        aes_word_t row3 = batch->w[i] & ROW3_MASK;
        row1 = rotate_cols_right(row1, 1);
        row2 = rotate_cols_right(row2, 2);
        row3 = rotate_cols_right(row3, 3);
        batch->w[i] = row0 | row1 | row2 | row3;
    }
}

inline aes_word_t rotate_rows_down(aes_word_t v) {
    return ((v >> 2) & 0x3f3f3f3f) | ((v << 6) & 0xc0c0c0c0);
}

inline aes_word_t rotate_rows_twice(aes_word_t v) {
    return ((v >> 4) & 0x0f0f0f0f) | ((v << 4) & 0xf0f0f0f0);
}

void mix_columns(Batch *batch) {
    aes_word_t a0 = batch->w[0];
    aes_word_t a1 = batch->w[1];
    aes_word_t a2 = batch->w[2];
    aes_word_t a3 = batch->w[3];
    aes_word_t a4 = batch->w[4];
    aes_word_t a5 = batch->w[5];
    aes_word_t a6 = batch->w[6];
    aes_word_t a7 = batch->w[7];

    aes_word_t r0 = rotate_rows_down(a0);
    aes_word_t a0_r0 = a0 ^ r0;
    aes_word_t r1 = rotate_rows_down(a1);
    aes_word_t a1_r1 = a1 ^ r1;
    aes_word_t r2 = rotate_rows_down(a2);
    aes_word_t a2_r2 = a2 ^ r2;
    aes_word_t r3 = rotate_rows_down(a3);
    aes_word_t a3_r3 = a3 ^ r3;
    aes_word_t r4 = rotate_rows_down(a4);
    aes_word_t a4_r4 = a4 ^ r4;
    aes_word_t r5 = rotate_rows_down(a5);
    aes_word_t a5_r5 = a5 ^ r5;
    aes_word_t r6 = rotate_rows_down(a6);
    aes_word_t a6_r6 = a6 ^ r6;
    aes_word_t r7 = rotate_rows_down(a7);
    aes_word_t a7_r7 = a7 ^ r7;

    batch->w[0] = (a7_r7 ^ r0) ^ rotate_rows_twice(a0_r0);
    batch->w[1] = (a0_r0 ^ a7_r7) ^ (r1 ^ rotate_rows_twice(a1_r1));
    batch->w[2] = (a1_r1 ^ r2) ^ rotate_rows_twice(a2_r2);
    batch->w[3] = (a2_r2 ^ a7_r7) ^ (r3 ^ rotate_rows_twice(a3_r3));
    batch->w[4] = (a3_r3 ^ a7_r7) ^ (r4 ^ rotate_rows_twice(a4_r4));
    batch->w[5] = (a4_r4 ^ r5) ^ rotate_rows_twice(a5_r5);
    batch->w[6] = (a5_r5 ^ r6) ^ rotate_rows_twice(a6_r6);
    batch->w[7] = (a6_r6 ^ r7) ^ rotate_rows_twice(a7_r7);
}

void encrypt_batch(const AesSchedule *key, Batch *batch) {
    add_round_key(batch, &key->keys[0]);
    for (size_t i = 1; i < ROUNDS; i++) {
        sub_bytes(batch);
        shift_rows(batch);
        mix_columns(batch);
        add_round_key(batch, &key->keys[i]);
    }
    sub_bytes(batch);
    shift_rows(batch);
    add_round_key(batch, &key->keys[ROUNDS]);
}

const uint8_t RCON[10] = {0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36};

inline aes_word_t rcon_slice(uint8_t rcon, size_t i) {
    rcon = (rcon >> (i * BATCH_SIZE)) & ((1 << BATCH_SIZE) - 1);
    return (aes_word_t)rcon;
}

void sub_block(aes_word_t out[BLOCK_WORDS], const aes_word_t in[BLOCK_WORDS]) {
    Batch batch;
    for (size_t i = 0; i < 8; i++) batch.w[i] = 0;
    batch_set(&batch, in, 0);
    transpose(&batch);
    sub_bytes(&batch);
    transpose(&batch);
    batch_get(&batch, out, 0);
    wipe(&batch, sizeof(batch));
}

// aes_nohw_setup_key_128 followed by aes_nohw_expand_round_keys.
void aes_setup(AesSchedule *out, const uint8_t in[16]) {
    aes_word_t rd_key[4 * (ROUNDS + 1)];
    aes_word_t block[BLOCK_WORDS];
    compact_block(block, in);
    __builtin_memcpy(rd_key, block, 16);
    for (size_t i = 1; i <= ROUNDS; i++) {
        aes_word_t sub[BLOCK_WORDS];
        sub_block(sub, block);
        uint8_t rcon = RCON[i - 1];
        for (size_t j = 0; j < BLOCK_WORDS; j++) {
            block[j] ^= rcon_slice(rcon, j);
            block[j] ^= shift_right(rotate_rows_down(sub[j]), 12);
            aes_word_t v = block[j];
            block[j] ^= shift_left(v, 4);
            block[j] ^= shift_left(v, 8);
            block[j] ^= shift_left(v, 12);
        }
        __builtin_memcpy(rd_key + 4 * i, block, 16);
        wipe(sub, sizeof(sub));
    }
    for (size_t i = 0; i <= ROUNDS; i++) {
        for (size_t j = 0; j < BATCH_SIZE; j++) batch_set(&out->keys[i], rd_key + 4 * i, j);
        transpose(&out->keys[i]);
    }
    wipe(rd_key, sizeof(rd_key));
    wipe(block, sizeof(block));
}

// Encrypts up to BATCH_SIZE counter blocks nonce || be32(ctr + i).
void keystream(const AesSchedule *key, const uint8_t nonce[12], uint32_t ctr, size_t blocks,
               uint8_t out[BATCH_SIZE * 16]) {
    uint8_t ivs[BATCH_SIZE * 16];
    for (size_t i = 0; i < blocks; i++) {
        for (size_t j = 0; j < 12; j++) ivs[16 * i + j] = nonce[j];
        store_be32(ivs + 16 * i + 12, ctr + (uint32_t)i);
    }
    Batch batch;
    to_batch(&batch, ivs, blocks);
    encrypt_batch(key, &batch);
    from_batch(out, blocks, &batch);
}

// ---- GHASH (ring gcm/fallback.rs, 32-bit multiply) -------------------------

struct U128 {
    uint64_t hi, lo;
};

uint64_t gcm_mul32_nohw(uint32_t a, uint32_t b) {
    uint32_t a0 = a & 0x11111111;
    uint32_t a1 = a & 0x22222222;
    uint32_t a2 = a & 0x44444444;
    uint32_t a3 = a & 0x88888888;
    uint32_t b0 = b & 0x11111111;
    uint32_t b1 = b & 0x22222222;
    uint32_t b2 = b & 0x44444444;
    uint32_t b3 = b & 0x88888888;
    auto mul = [](uint32_t x, uint32_t y) { return (uint64_t)x * (uint64_t)y; };
    uint64_t c0 = mul(a0, b0) ^ mul(a1, b3) ^ mul(a2, b2) ^ mul(a3, b1);
    uint64_t c1 = mul(a0, b1) ^ mul(a1, b0) ^ mul(a2, b3) ^ mul(a3, b2);
    uint64_t c2 = mul(a0, b2) ^ mul(a1, b1) ^ mul(a2, b0) ^ mul(a3, b3);
    uint64_t c3 = mul(a0, b3) ^ mul(a1, b2) ^ mul(a2, b1) ^ mul(a3, b0);
    return (c0 & 0x1111111111111111) | (c1 & 0x2222222222222222) |
           (c2 & 0x4444444444444444) | (c3 & 0x8888888888888888);
}

void gcm_mul64_nohw(uint64_t a, uint64_t b, uint64_t *out_lo, uint64_t *out_hi) {
    uint32_t a0 = (uint32_t)a;
    uint32_t a1 = (uint32_t)(a >> 32);
    uint32_t b0 = (uint32_t)b;
    uint32_t b1 = (uint32_t)(b >> 32);
    uint64_t lo = gcm_mul32_nohw(a0, b0);
    uint64_t hi = gcm_mul32_nohw(a1, b1);
    uint64_t mid = gcm_mul32_nohw(a0 ^ a1, b0 ^ b1) ^ lo ^ hi;
    *out_lo = lo ^ (mid << 32);
    *out_hi = hi ^ (mid >> 32);
}

// H as two big-endian words, doubled into POLYVAL's field.
U128 gcm_init(const uint8_t h[16]) {
    uint64_t hi = load_be64(h);
    uint64_t lo = load_be64(h + 8);
    uint64_t carry = 0 - (hi >> 63);
    hi <<= 1;
    hi |= lo >> 63;
    lo <<= 1;
    lo ^= carry & 1;
    hi ^= carry & 0xc200000000000000;
    return U128{hi, lo};
}

void gcm_polyval_nohw(uint64_t xi[2], U128 h) {
    uint64_t r0, r1, r2, r3, mid0, mid1;
    gcm_mul64_nohw(xi[0], h.lo, &r0, &r1);
    gcm_mul64_nohw(xi[1], h.hi, &r2, &r3);
    gcm_mul64_nohw(xi[0] ^ xi[1], h.hi ^ h.lo, &mid0, &mid1);
    mid0 ^= r0 ^ r2;
    mid1 ^= r1 ^ r3;
    r2 ^= mid1;
    r1 ^= mid0;

    r1 ^= (r0 << 63) ^ (r0 << 62) ^ (r0 << 57);
    r2 ^= r0;
    r3 ^= r1;
    r2 ^= r0 >> 1;
    r2 ^= r1 << 63;
    r3 ^= r1 >> 1;
    r2 ^= r0 >> 2;
    r2 ^= r1 << 62;
    r3 ^= r1 >> 2;
    r2 ^= r0 >> 7;
    r2 ^= r1 << 57;
    r3 ^= r1 >> 7;

    xi[0] = r2;
    xi[1] = r3;
}

// GHASH over a byte stream with zero padding at flush; Xi kept in ring's
// swapped word order.
struct Ghash {
    U128 h;
    uint64_t xi[2];
    uint8_t buf[16];
    uint32_t used;

    void init(U128 key) {
        h = key;
        xi[0] = 0;
        xi[1] = 0;
        used = 0;
    }

    void block(const uint8_t b[16]) {
        xi[0] ^= load_be64(b + 8);
        xi[1] ^= load_be64(b);
        gcm_polyval_nohw(xi, h);
    }

    void update(const uint8_t *p, size_t n) {
        while (n) {
            if (used == 0 && n >= 16) {
                block(p);
                p += 16;
                n -= 16;
                continue;
            }
            buf[used++] = *p++;
            n--;
            if (used == 16) {
                block(buf);
                used = 0;
            }
        }
    }

    void flush() {
        if (used == 0) return;
        while (used < 16) buf[used++] = 0;
        block(buf);
        used = 0;
    }

    void finish(uint8_t out[16]) {
        flush();
        store_be64(out, xi[1]);
        store_be64(out + 8, xi[0]);
    }
};

// ---- Packet key state ------------------------------------------------------

constexpr size_t KEY_LEN = 16;
constexpr size_t IV_LEN = 12;
constexpr size_t TAG_LEN = 16;
constexpr size_t SECRET_LEN = 32;

struct PacketKey {
    AesSchedule aes;
    U128 h;
    uint8_t iv[IV_LEN];

    void setup(const uint8_t key[KEY_LEN], const uint8_t iv_in[IV_LEN]) {
        aes_setup(&aes, key);
        uint8_t zero[16] = {0};
        uint8_t hbytes[16];
        Batch batch;
        to_batch(&batch, zero, 1);
        encrypt_batch(&aes, &batch);
        from_batch(hbytes, 1, &batch);
        h = gcm_init(hbytes);
        for (size_t i = 0; i < IV_LEN; i++) iv[i] = iv_in[i];
        wipe(hbytes, sizeof(hbytes));
        wipe(&batch, sizeof(batch));
    }

    // RFC 8446 5.3: the sequence, big-endian and left-padded to 12 bytes, XOR iv.
    void nonce(uint64_t seq, uint8_t out[IV_LEN]) const {
        for (size_t i = 0; i < IV_LEN; i++) out[i] = iv[i];
        for (size_t i = 0; i < 8; i++) out[4 + i] ^= (uint8_t)(seq >> (56 - 8 * i));
    }

    // CTR from counter 2 over n bytes; out may equal in.
    void ctr(const uint8_t nonce[IV_LEN], const uint8_t *in, uint8_t *out, size_t n) const {
        uint8_t ks[BATCH_SIZE * 16];
        uint32_t counter = 2;
        while (n) {
            size_t chunk = n < sizeof(ks) ? n : sizeof(ks);
            keystream(&aes, nonce, counter, (chunk + 15) / 16, ks);
            for (size_t i = 0; i < chunk; i++) out[i] = in[i] ^ ks[i];
            counter += BATCH_SIZE;
            in += chunk;
            out += chunk;
            n -= chunk;
        }
    }

    void tag(const uint8_t nonce[IV_LEN], const uint8_t *header, size_t header_len,
             const uint8_t *extra, size_t extra_len, const uint8_t *cipher, size_t cipher_len,
             uint8_t out[TAG_LEN]) const {
        Ghash g;
        g.init(h);
        g.update(header, header_len);
        g.update(extra, extra_len);
        g.flush();
        g.update(cipher, cipher_len);
        g.flush();
        uint8_t lengths[16];
        store_be64(lengths, (uint64_t)(header_len + extra_len) * 8);
        store_be64(lengths + 8, (uint64_t)cipher_len * 8);
        g.block(lengths);
        g.finish(out);
        uint8_t ks[BATCH_SIZE * 16];
        keystream(&aes, nonce, 1, 1, ks);
        for (size_t i = 0; i < TAG_LEN; i++) out[i] ^= ks[i];
        wipe(&g, sizeof(g));
    }
};

// ---- Resource tables -------------------------------------------------------
//
// A handle is (issue << 32) | (slot + 1). Issue numbers come from one counter
// shared by all three tables, so a handle names exactly one live resource.
// Release and reset zero slots. The issue counter lasts for the instance.

constexpr size_t SCHEDULES = 16;
constexpr size_t SEALERS = 16;
constexpr size_t OPENERS = 16;

// Native charges, reported as `requested` when a table is full.
constexpr uint64_t SCHEDULE_CHARGE = 512;
constexpr uint64_t CIPHER_CHARGE = 1024;
constexpr uint64_t SEALER_CHARGE = CIPHER_CHARGE + 16;  // Includes the schedule's domain ledger.

enum Direction : uint8_t { SEND = 1, RECEIVE = 2 };

struct ScheduleSlot {
    uint32_t issue;
    uint8_t direction;
    uint8_t sealer_issued;
    uint8_t key[KEY_LEN];
    uint8_t iv[IV_LEN];
};

struct SealerSlot {
    uint32_t issue;
    uint8_t has_last;
    uint64_t floor;
    uint64_t last;
    PacketKey key;
};

struct OpenerSlot {
    uint32_t issue;
    PacketKey key;
};

ScheduleSlot schedules[SCHEDULES];
SealerSlot sealers[SEALERS];
OpenerSlot openers[OPENERS];
uint32_t last_issue;

uint64_t issue(uint32_t *slot_issue, size_t slot) {
    *slot_issue = ++last_issue;
    return (uint64_t)last_issue << 32 | (slot + 1);
}

template <typename Slot, size_t N>
Slot *find(Slot (&table)[N], uint64_t handle) {
    uint32_t issue_no = (uint32_t)(handle >> 32);
    uint64_t index = (uint32_t)handle;
    if (issue_no == 0 || index == 0 || index > N) return nullptr;
    Slot *slot = &table[index - 1];
    return slot->issue == issue_no ? slot : nullptr;
}

template <typename Slot, size_t N>
size_t available_slot(Slot (&table)[N]) {
    if (last_issue == UINT32_MAX) return N;
    for (size_t i = 0; i < N; i++)
        if (table[i].issue == 0) return i;
    return N;
}

// ---- Outcomes --------------------------------------------------------------

// Schedule refusals as hirsel-rt-host media::schedule::refusal, plus Denied.
constexpr uint64_t DENIED = 1;
constexpr uint64_t INVALID = 2;
constexpr uint64_t ISSUED = 3;
constexpr uint64_t CAPACITY = 5;
// A before-issue import refusal returns custody: the secret span is untouched.
constexpr uint64_t CUSTODY_RETURNED = 0x100;

// Packet outcomes as hirsel-core-net packet_aead::outcome.
constexpr uint64_t OK = 0;
constexpr uint64_t REUSED = 1;
constexpr uint64_t RANGE = 2;
constexpr uint64_t TAMPERED = 4;

// A dead handle or a span that cannot lie in 32-bit memory; lowering maps it
// to a bounds fault.
constexpr uint64_t FAULT = 255;

constexpr uint64_t SPACE_APPLICATION = 2;
constexpr uint64_t SPACE_COUNT = 5;
constexpr uint64_t PROFILE_TLS13 = 2;
constexpr uint64_t SUITE_AES128_GCM = 0;
constexpr uint64_t USE_TRAFFIC_SEND = 0;
constexpr uint64_t USE_TRAFFIC_RECEIVE = 1;
constexpr uint64_t PROFILES = 4;
constexpr uint64_t SUITES = 3;

uint64_t answer(uint64_t *result, uint64_t tag, uint64_t value, uint64_t written) {
    result[0] = value;
    result[1] = written;
    return tag;
}

bool span(uint64_t len) { return len <= 0xffffffffu; }

}  // namespace

extern "C" {

// The caller passes its active payer's room and settles a successful issue
// synchronously. A refusal returns before changing the payer or a table slot.
// Import consumes (zeroes) the secret only after payer and slot admission.
uint64_t hirsel_core_packet_import_traffic(uint64_t profile, uint64_t suite, uint64_t use,
                                           uint8_t *secret, uint64_t secret_len, uint64_t room,
                                           uint64_t *schedule_out, uint64_t *result) {
    if (!span(secret_len)) return answer(result, FAULT, 0, 0);
    if (use != USE_TRAFFIC_SEND && use != USE_TRAFFIC_RECEIVE)
        return answer(result, DENIED | CUSTODY_RETURNED, 0, 0);
    // Known native profiles other than Tls13(Aes128Gcm) are not provided here.
    if (profile >= PROFILES || suite >= SUITES || profile != PROFILE_TLS13 ||
        suite != SUITE_AES128_GCM)
        return answer(result, INVALID | CUSTODY_RETURNED, 0, 0);
    if (room < SCHEDULE_CHARGE)
        return answer(result, CAPACITY | CUSTODY_RETURNED, SCHEDULE_CHARGE, room);
    size_t slot = available_slot(schedules);
    if (slot == SCHEDULES)
        return answer(result, CAPACITY | CUSTODY_RETURNED, SCHEDULE_CHARGE, 0);
    if (secret_len != SECRET_LEN) {
        wipe(secret, (size_t)secret_len);
        return answer(result, INVALID, 0, 0);
    }
    ScheduleSlot *s = &schedules[slot];
    expand_label(secret, "key", 3, s->key, KEY_LEN);
    expand_label(secret, "iv", 2, s->iv, IV_LEN);
    wipe(secret, SECRET_LEN);
    s->direction = use == USE_TRAFFIC_SEND ? SEND : RECEIVE;
    s->sealer_issued = 0;
    *schedule_out = issue(&s->issue, slot);
    scrub_stack();
    return answer(result, OK, 0, 0);
}

uint64_t hirsel_core_packet_sealer(uint64_t schedule, uint64_t space, uint64_t domain,
                                   uint64_t floor, uint64_t room, uint64_t *sealer_out,
                                   uint64_t *result) {
    ScheduleSlot *s = find(schedules, schedule);
    if (!s) return answer(result, FAULT, 0, 0);
    if (space >= SPACE_COUNT || space != SPACE_APPLICATION) return answer(result, INVALID, 0, 0);
    if (s->direction != SEND || domain != 0) return answer(result, INVALID, 0, 0);
    if (s->sealer_issued) return answer(result, ISSUED, 0, 0);
    if (room < SEALER_CHARGE) return answer(result, CAPACITY, SEALER_CHARGE, room);
    size_t slot = available_slot(sealers);
    if (slot == SEALERS) return answer(result, CAPACITY, SEALER_CHARGE, 0);
    SealerSlot *t = &sealers[slot];
    t->key.setup(s->key, s->iv);
    t->floor = floor;
    t->has_last = 0;
    t->last = 0;
    s->sealer_issued = 1;
    *sealer_out = issue(&t->issue, slot);
    scrub_stack();
    return answer(result, OK, 0, 0);
}

uint64_t hirsel_core_packet_opener(uint64_t schedule, uint64_t space, uint64_t room,
                                   uint64_t *opener_out, uint64_t *result) {
    ScheduleSlot *s = find(schedules, schedule);
    if (!s) return answer(result, FAULT, 0, 0);
    if (space >= SPACE_COUNT || space != SPACE_APPLICATION) return answer(result, INVALID, 0, 0);
    if (s->direction != RECEIVE) return answer(result, INVALID, 0, 0);
    if (room < CIPHER_CHARGE) return answer(result, CAPACITY, CIPHER_CHARGE, room);
    size_t slot = available_slot(openers);
    if (slot == OPENERS) return answer(result, CAPACITY, CIPHER_CHARGE, 0);
    OpenerSlot *t = &openers[slot];
    t->key.setup(s->key, s->iv);
    *opener_out = issue(&t->issue, slot);
    scrub_stack();
    return answer(result, OK, 0, 0);
}

// Retirement applies only to a TLS 1.3 handshake schedule; a traffic import has
// no handshake space.
uint64_t hirsel_core_packet_retire(uint64_t schedule, uint64_t space) {
    (void)space;
    return find(schedules, schedule) ? INVALID : FAULT;
}

uint64_t hirsel_core_packet_seal_into(uint64_t sealer, uint64_t seq, const uint8_t *plain,
                                      uint64_t plain_len, const uint8_t *header,
                                      uint64_t header_len, const uint8_t *extra,
                                      uint64_t extra_len, uint8_t *out, uint64_t available,
                                      uint64_t *result) {
    SealerSlot *t = find(sealers, sealer);
    if (!t || !span(plain_len) || !span(header_len) || !span(extra_len) || !span(available))
        return answer(result, FAULT, 0, 0);
    if (seq < t->floor || (t->has_last && seq <= t->last)) return answer(result, REUSED, 0, 0);
    uint64_t append = plain_len + TAG_LEN;
    if (append > available) return answer(result, CAPACITY, append, available);
    t->last = seq;
    t->has_last = 1;
    uint8_t nonce[IV_LEN];
    t->key.nonce(seq, nonce);
    t->key.ctr(nonce, plain, out, (size_t)plain_len);
    t->key.tag(nonce, header, (size_t)header_len, extra, (size_t)extra_len, out,
               (size_t)plain_len, out + plain_len);
    // The nonce is iv XOR seq; it sits in this frame, above the scrubbed region.
    wipe(nonce, sizeof(nonce));
    scrub_stack();
    return answer(result, OK, append, 0);
}

// Verifies before decrypting. A rejected packet leaves the plaintext span of
// `out` zeroed, as the native open does.
uint64_t hirsel_core_packet_open_into(uint64_t opener, uint64_t domain, uint64_t seq,
                                      const uint8_t *header, uint64_t header_len,
                                      const uint8_t *sealed, uint64_t sealed_len,
                                      const uint8_t *extra, uint64_t extra_len, uint8_t *out,
                                      uint64_t available, uint64_t *result) {
    OpenerSlot *t = find(openers, opener);
    if (!t || !span(header_len) || !span(sealed_len) || !span(extra_len) || !span(available))
        return answer(result, FAULT, 0, 0);
    if (domain != 0) return answer(result, RANGE, 0, 0);
    uint64_t bytes = sealed_len < TAG_LEN ? 0 : sealed_len - TAG_LEN;
    if (bytes > available) return answer(result, CAPACITY, bytes, available);
    if (sealed_len < TAG_LEN) return answer(result, TAMPERED, 0, 0);
    uint8_t nonce[IV_LEN];
    uint8_t expect[TAG_LEN];
    t->key.nonce(seq, nonce);
    t->key.tag(nonce, header, (size_t)header_len, extra, (size_t)extra_len, sealed,
               (size_t)bytes, expect);
    uint8_t diff = 0;
    for (size_t i = 0; i < TAG_LEN; i++) diff |= expect[i] ^ sealed[bytes + i];
    wipe(expect, sizeof(expect));
    if (diff) {
        wipe(nonce, sizeof(nonce));
        wipe(out, (size_t)bytes);
        scrub_stack();
        return answer(result, TAMPERED, 0, 0);
    }
    t->key.ctr(nonce, sealed, out, (size_t)bytes);
    // The nonce is iv XOR seq; it sits in this frame, above the scrubbed region.
    wipe(nonce, sizeof(nonce));
    scrub_stack();
    return answer(result, OK, bytes, 0);
}

uint64_t hirsel_core_packet_schedule_release(uint64_t handle) {
    ScheduleSlot *s = find(schedules, handle);
    if (!s) return FAULT;
    wipe(s, sizeof(*s));
    return OK;
}

uint64_t hirsel_core_packet_sealer_release(uint64_t handle) {
    SealerSlot *t = find(sealers, handle);
    if (!t) return FAULT;
    wipe(t, sizeof(*t));
    return OK;
}

uint64_t hirsel_core_packet_opener_release(uint64_t handle) {
    OpenerSlot *t = find(openers, handle);
    if (!t) return FAULT;
    wipe(t, sizeof(*t));
    return OK;
}

// The compute instance is idle. No packet operation or drop is in flight.
void hirsel_core_packet_reset(void) {
    wipe(schedules, sizeof(schedules));
    wipe(sealers, sizeof(sealers));
    wipe(openers, sizeof(openers));
}

}  // extern "C"
