// RFC 9106 Argon2id v0x13 (freestanding C++17 for wasm32 compute).
#include <stddef.h>
#include <stdint.h>

namespace {

static inline uint64_t rotr64(uint64_t x, unsigned n) {
    return __builtin_rotateright64(x, n);
}

static inline uint64_t load_le64(const uint8_t *p) {
    uint64_t v;
    __builtin_memcpy(&v, p, 8);
    return v;
}

static inline void store_le32(uint8_t *p, uint32_t v) {
    __builtin_memcpy(p, &v, 4);
}

static inline void store_le64(uint8_t *p, uint64_t v) {
    __builtin_memcpy(p, &v, 8);
}

static constexpr uint64_t BLAKE2B_IV[8] = {
    0x6a09e667f3bcc908ull, 0xbb67ae8584caa73bull,
    0x3c6ef372fe94f82bull, 0xa54ff53a5f1d36f1ull,
    0x510e527fade682d1ull, 0x9b05688c2b3e6c1full,
    0x1f83d9abfb41bd6bull, 0x5be0cd19137e2179ull,
};

static constexpr uint8_t BLAKE2B_SIGMA[12][16] = {
    {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15},
    {14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3},
    {11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4},
    {7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8},
    {9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13},
    {2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9},
    {12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11},
    {13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10},
    {6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5},
    {10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0},
    {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15},
    {14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3},
};

struct Blake2b {
    uint64_t h[8];
    uint64_t t[2];
    uint8_t buf[128];
    size_t buflen;
    size_t outlen;

    void init(size_t out) {
        for (int i = 0; i < 8; ++i) h[i] = BLAKE2B_IV[i];
        h[0] ^= 0x01010000ull ^ (uint64_t)out;
        t[0] = 0;
        t[1] = 0;
        buflen = 0;
        outlen = out;
    }

    void compress(const uint8_t block[128], bool last) {
        uint64_t m[16], v[16];
        for (int i = 0; i < 16; ++i) m[i] = load_le64(block + i * 8);
        for (int i = 0; i < 8; ++i) {
            v[i] = h[i];
            v[i + 8] = BLAKE2B_IV[i];
        }
        v[12] ^= t[0];
        v[13] ^= t[1];
        if (last) v[14] = ~v[14];
        auto g = [&](int a, int b, int c, int d, uint64_t x, uint64_t y) {
            v[a] = v[a] + v[b] + x;
            v[d] = rotr64(v[d] ^ v[a], 32);
            v[c] = v[c] + v[d];
            v[b] = rotr64(v[b] ^ v[c], 24);
            v[a] = v[a] + v[b] + y;
            v[d] = rotr64(v[d] ^ v[a], 16);
            v[c] = v[c] + v[d];
            v[b] = rotr64(v[b] ^ v[c], 63);
        };
        for (int r = 0; r < 12; ++r) {
            const uint8_t *s = BLAKE2B_SIGMA[r];
            g(0, 4, 8, 12, m[s[0]], m[s[1]]);
            g(1, 5, 9, 13, m[s[2]], m[s[3]]);
            g(2, 6, 10, 14, m[s[4]], m[s[5]]);
            g(3, 7, 11, 15, m[s[6]], m[s[7]]);
            g(0, 5, 10, 15, m[s[8]], m[s[9]]);
            g(1, 6, 11, 12, m[s[10]], m[s[11]]);
            g(2, 7, 8, 13, m[s[12]], m[s[13]]);
            g(3, 4, 9, 14, m[s[14]], m[s[15]]);
        }
        for (int i = 0; i < 8; ++i) h[i] ^= v[i] ^ v[i + 8];
    }

    void add_counter(uint64_t inc) {
        t[0] += inc;
        if (t[0] < inc) t[1] += 1;
    }

    void update(const uint8_t *data, size_t len) {
        if (!len) return;
        if (buflen + len > 128) {
            size_t fill = 128 - buflen;
            if (fill) __builtin_memcpy(buf + buflen, data, fill);
            add_counter(128);
            compress(buf, false);
            data += fill;
            len -= fill;
            buflen = 0;
            while (len > 128) {
                add_counter(128);
                compress(data, false);
                data += 128;
                len -= 128;
            }
        }
        __builtin_memcpy(buf + buflen, data, len);
        buflen += len;
    }

    void update_le32(uint32_t v) {
        uint8_t raw[4];
        store_le32(raw, v);
        update(raw, 4);
    }

    void finish(uint8_t *out) {
        add_counter(buflen);
        if (buflen < 128) __builtin_memset(buf + buflen, 0, 128 - buflen);
        compress(buf, true);
        uint8_t raw[64];
        for (int i = 0; i < 8; ++i) store_le64(raw + i * 8, h[i]);
        __builtin_memcpy(out, raw, outlen);
    }
};

static void blake2b_long(uint8_t *out, size_t outlen, const uint8_t *in, size_t inlen) {
    Blake2b st;
    if (outlen <= 64) {
        st.init(outlen);
        st.update_le32((uint32_t)outlen);
        st.update(in, inlen);
        st.finish(out);
        return;
    }
    uint8_t v[64];
    st.init(64);
    st.update_le32((uint32_t)outlen);
    st.update(in, inlen);
    st.finish(v);
    __builtin_memcpy(out, v, 32);
    out += 32;
    size_t rem = outlen - 32;
    while (rem > 64) {
        st.init(64);
        st.update(v, 64);
        st.finish(v);
        __builtin_memcpy(out, v, 32);
        out += 32;
        rem -= 32;
    }
    st.init(rem);
    st.update(v, 64);
    st.finish(out);
}

struct Block {
    uint64_t v[128];
};

static inline uint64_t fblamka(uint64_t x, uint64_t y) {
    uint64_t lo = (uint64_t)(uint32_t)x * (uint64_t)(uint32_t)y;
    return x + y + 2ull * lo;
}

static inline void gb(uint64_t &a, uint64_t &b, uint64_t &c, uint64_t &d) {
    a = fblamka(a, b); d = rotr64(d ^ a, 32);
    c = fblamka(c, d); b = rotr64(b ^ c, 24);
    a = fblamka(a, b); d = rotr64(d ^ a, 16);
    c = fblamka(c, d); b = rotr64(b ^ c, 63);
}

static inline void blamka_round(
    uint64_t &v0, uint64_t &v1, uint64_t &v2, uint64_t &v3,
    uint64_t &v4, uint64_t &v5, uint64_t &v6, uint64_t &v7,
    uint64_t &v8, uint64_t &v9, uint64_t &v10, uint64_t &v11,
    uint64_t &v12, uint64_t &v13, uint64_t &v14, uint64_t &v15
) {
    gb(v0, v4, v8, v12);
    gb(v1, v5, v9, v13);
    gb(v2, v6, v10, v14);
    gb(v3, v7, v11, v15);
    gb(v0, v5, v10, v15);
    gb(v1, v6, v11, v12);
    gb(v2, v7, v8, v13);
    gb(v3, v4, v9, v14);
}

static void fill_block(const Block *prev, const Block *ref, Block *next, bool with_xor) {
    Block r, z;
    for (int i = 0; i < 128; ++i) r.v[i] = ref->v[i] ^ prev->v[i];
    z = r;
    for (int i = 0; i < 8; ++i) {
        int b = 16 * i;
        blamka_round(
            z.v[b + 0], z.v[b + 1], z.v[b + 2], z.v[b + 3],
            z.v[b + 4], z.v[b + 5], z.v[b + 6], z.v[b + 7],
            z.v[b + 8], z.v[b + 9], z.v[b + 10], z.v[b + 11],
            z.v[b + 12], z.v[b + 13], z.v[b + 14], z.v[b + 15]
        );
    }
    for (int i = 0; i < 8; ++i) {
        int c = 2 * i;
        blamka_round(
            z.v[c + 0], z.v[c + 1], z.v[c + 16], z.v[c + 17],
            z.v[c + 32], z.v[c + 33], z.v[c + 48], z.v[c + 49],
            z.v[c + 64], z.v[c + 65], z.v[c + 80], z.v[c + 81],
            z.v[c + 96], z.v[c + 97], z.v[c + 112], z.v[c + 113]
        );
    }
    if (with_xor) {
        for (int i = 0; i < 128; ++i) next->v[i] ^= r.v[i] ^ z.v[i];
    } else {
        for (int i = 0; i < 128; ++i) next->v[i] = r.v[i] ^ z.v[i];
    }
}

static void next_addresses(Block *addr_block, Block *input_block, const Block *zero_block) {
    input_block->v[6] += 1;
    fill_block(zero_block, input_block, addr_block, false);
    fill_block(zero_block, addr_block, addr_block, false);
}

} // namespace

extern "C" void hirsel_core_argon2id_raw(
    const uint8_t *password, uint32_t password_len,
    const uint8_t *salt, uint32_t salt_len,
    const uint8_t *key, uint32_t key_len,
    const uint8_t *data, uint32_t data_len,
    uint32_t memory_kib, uint32_t passes, uint32_t lanes,
    uint8_t *out, uint32_t out_len,
    void *working_memory
) {
    uint32_t segment_len = memory_kib / (4u * lanes);
    uint32_t lane_len = segment_len * 4u;
    uint32_t blocks_count = lane_len * lanes;
    Block *mem = (Block *)working_memory;

    // H_0
    uint8_t h0[72];
    Blake2b st;
    st.init(64);
    st.update_le32(lanes);
    st.update_le32(out_len);
    st.update_le32(memory_kib);
    st.update_le32(passes);
    st.update_le32(0x13u);
    st.update_le32(2u); // Argon2id
    st.update_le32(password_len);
    st.update(password, password_len);
    st.update_le32(salt_len);
    st.update(salt, salt_len);
    st.update_le32(key_len);
    st.update(key, key_len);
    st.update_le32(data_len);
    st.update(data, data_len);
    st.finish(h0);

    // Initial two blocks per lane
    for (uint32_t l = 0; l < lanes; ++l) {
        store_le32(h0 + 64, 0);
        store_le32(h0 + 68, l);
        blake2b_long((uint8_t *)&mem[l * lane_len + 0], 1024, h0, 72);
        store_le32(h0 + 64, 1);
        blake2b_long((uint8_t *)&mem[l * lane_len + 1], 1024, h0, 72);
    }

    Block zero_block, input_block, addr_block;
    __builtin_memset(&zero_block, 0, sizeof(zero_block));

    for (uint32_t pass = 0; pass < passes; ++pass) {
        for (uint32_t slice = 0; slice < 4u; ++slice) {
            bool data_indep = (pass == 0 && slice < 2u);
            for (uint32_t lane = 0; lane < lanes; ++lane) {
                if (data_indep) {
                    __builtin_memset(&input_block, 0, sizeof(input_block));
                    input_block.v[0] = pass;
                    input_block.v[1] = lane;
                    input_block.v[2] = slice;
                    input_block.v[3] = blocks_count;
                    input_block.v[4] = passes;
                    input_block.v[5] = 2u; // Argon2id
                    if (pass == 0 && slice == 0) {
                        next_addresses(&addr_block, &input_block, &zero_block);
                    }
                }
                uint32_t start_idx = (pass == 0 && slice == 0) ? 2u : 0u;
                for (uint32_t idx = start_idx; idx < segment_len; ++idx) {
                    uint32_t curr_off = slice * segment_len + idx;
                    uint32_t prev_off = (curr_off == 0) ? (lane_len - 1u) : (curr_off - 1u);
                    uint64_t pseudo;
                    if (data_indep) {
                        if ((idx & 127u) == 0) {
                            next_addresses(&addr_block, &input_block, &zero_block);
                        }
                        pseudo = addr_block.v[idx & 127u];
                    } else {
                        pseudo = mem[lane * lane_len + prev_off].v[0];
                    }
                    uint32_t j1 = (uint32_t)pseudo;
                    uint32_t j2 = (uint32_t)(pseudo >> 32);
                    uint32_t ref_lane = (pass == 0 && slice == 0) ? lane : (j2 % lanes);
                    uint32_t area;
                    if (pass == 0) {
                        if (slice == 0) {
                            area = idx - 1u;
                        } else if (ref_lane == lane) {
                            area = slice * segment_len + idx - 1u;
                        } else {
                            area = slice * segment_len - (idx == 0 ? 1u : 0u);
                        }
                    } else {
                        if (ref_lane == lane) {
                            area = lane_len - segment_len + idx - 1u;
                        } else {
                            area = lane_len - segment_len - (idx == 0 ? 1u : 0u);
                        }
                    }
                    uint64_t x = ((uint64_t)j1 * (uint64_t)j1) >> 32;
                    uint64_t y = ((uint64_t)area * x) >> 32;
                    uint32_t rel = area - 1u - (uint32_t)y;
                    uint32_t start_pos = (pass == 0 || slice == 3u) ? 0u : (slice + 1u) * segment_len;
                    uint32_t ref_idx = (start_pos + rel) % lane_len;
                    fill_block(
                        &mem[lane * lane_len + prev_off],
                        &mem[ref_lane * lane_len + ref_idx],
                        &mem[lane * lane_len + curr_off],
                        pass > 0
                    );
                }
            }
        }
    }

    Block final_block = mem[lane_len - 1u];
    for (uint32_t l = 1; l < lanes; ++l) {
        const Block &last = mem[l * lane_len + (lane_len - 1u)];
        for (int i = 0; i < 128; ++i) final_block.v[i] ^= last.v[i];
    }
    blake2b_long(out, out_len, (const uint8_t *)&final_block, 1024);

    // Zeroize sensitive working buffers.
    volatile uint8_t *z = (volatile uint8_t *)working_memory;
    for (size_t i = 0; i < (size_t)blocks_count * 1024u; ++i) z[i] = 0;
}
