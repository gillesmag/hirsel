// FIPS 180-4 and RFC 3174 compression for the freestanding runtime.
// Bytes are in network order and the chaining state is in guest word order.
#include <stdint.h>

template <class Word> static Word load_be(const uint8_t *data) {
    Word value;
    __builtin_memcpy(&value, data, sizeof(value));
    if constexpr (sizeof(Word) == 4) return __builtin_bswap32(value);
    else return __builtin_bswap64(value);
}

static uint32_t rotate_right(uint32_t word, unsigned bits) {
    return __builtin_rotateright32(word, bits);
}
static uint64_t rotate_right(uint64_t word, unsigned bits) {
    return __builtin_rotateright64(word, bits);
}

template <class Word> struct Sha2;

template <> struct Sha2<uint32_t> {
    static constexpr uint32_t K[] = {
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
        0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
        0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
        0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    };
    static uint32_t schedule_low(uint32_t x) {
        return rotate_right(x, 7) ^ rotate_right(x, 18) ^ (x >> 3);
    }
    static uint32_t schedule_high(uint32_t x) {
        return rotate_right(x, 17) ^ rotate_right(x, 19) ^ (x >> 10);
    }
    static uint32_t round_low(uint32_t x) {
        return rotate_right(x, 2) ^ rotate_right(x, 13) ^ rotate_right(x, 22);
    }
    static uint32_t round_high(uint32_t x) {
        return rotate_right(x, 6) ^ rotate_right(x, 11) ^ rotate_right(x, 25);
    }
};

template <> struct Sha2<uint64_t> {
    static constexpr uint64_t K[] = {
        0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
        0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
        0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
        0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
        0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
        0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
        0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
        0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
        0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
        0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
        0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
        0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
        0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
        0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
        0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
        0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
        0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
        0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
        0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
        0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
    };
    static uint64_t schedule_low(uint64_t x) {
        return rotate_right(x, 1) ^ rotate_right(x, 8) ^ (x >> 7);
    }
    static uint64_t schedule_high(uint64_t x) {
        return rotate_right(x, 19) ^ rotate_right(x, 61) ^ (x >> 6);
    }
    static uint64_t round_low(uint64_t x) {
        return rotate_right(x, 28) ^ rotate_right(x, 34) ^ rotate_right(x, 39);
    }
    static uint64_t round_high(uint64_t x) {
        return rotate_right(x, 14) ^ rotate_right(x, 18) ^ rotate_right(x, 41);
    }
};

template <class Word> static void sha2_blocks(Word *state, const uint8_t *data, uint64_t blocks) {
    using Spec = Sha2<Word>;
    constexpr unsigned rounds = sizeof(Spec::K) / sizeof(Word);
    for (; blocks > 0; --blocks, data += 16 * sizeof(Word)) {
        Word w[rounds];
        for (unsigned i = 0; i < 16; ++i) w[i] = load_be<Word>(data + i * sizeof(Word));
        for (unsigned i = 16; i < rounds; ++i)
            w[i] = w[i - 16] + Spec::schedule_low(w[i - 15]) + w[i - 7] + Spec::schedule_high(w[i - 2]);
        Word a = state[0], b = state[1], c = state[2], d = state[3];
        Word e = state[4], f = state[5], g = state[6], h = state[7];
        for (unsigned i = 0; i < rounds; ++i) {
            Word t1 = h + Spec::round_high(e) + ((e & f) ^ (~e & g)) + Spec::K[i] + w[i];
            Word t2 = Spec::round_low(a) + ((a & b) ^ (a & c) ^ (b & c));
            h = g;
            g = f;
            f = e;
            e = d + t1;
            d = c;
            c = b;
            b = a;
            a = t1 + t2;
        }
        state[0] += a; state[1] += b; state[2] += c; state[3] += d;
        state[4] += e; state[5] += f; state[6] += g; state[7] += h;
    }
}

extern "C" void hirsel_core_sha256_blocks(uint32_t *state, const uint8_t *data, uint64_t blocks) {
    sha2_blocks(state, data, blocks);
}

extern "C" void hirsel_core_sha512_blocks(uint64_t *state, const uint8_t *data, uint64_t blocks) {
    sha2_blocks(state, data, blocks);
}

extern "C" void hirsel_core_sha1_compress(uint32_t *state, const uint8_t *data, uint64_t blocks) {
    constexpr uint32_t k[] = {0x5a827999, 0x6ed9eba1, 0x8f1bbcdc, 0xca62c1d6};
    for (; blocks > 0; --blocks, data += 64) {
        uint32_t w[80];
        for (unsigned i = 0; i < 16; ++i) w[i] = load_be<uint32_t>(data + 4 * i);
        for (unsigned i = 16; i < 80; ++i)
            w[i] = __builtin_rotateleft32(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
        uint32_t a = state[0], b = state[1], c = state[2], d = state[3], e = state[4];
        for (unsigned i = 0; i < 80; ++i) {
            unsigned group = i / 20;
            uint32_t f = b ^ c ^ d;
            if (group == 0) f = (b & c) | (~b & d);
            if (group == 2) f = (b & c) | (b & d) | (c & d);
            uint32_t next = __builtin_rotateleft32(a, 5) + f + e + k[group] + w[i];
            e = d;
            d = c;
            c = __builtin_rotateleft32(b, 30);
            b = a;
            a = next;
        }
        state[0] += a; state[1] += b; state[2] += c; state[3] += d; state[4] += e;
    }
}

extern "C" void hirsel_core_sha1_blocks(uint32_t *state, const uint8_t *data, uint64_t len) {
    uint64_t blocks = len / 64;
    hirsel_core_sha1_compress(state, data, blocks);
    unsigned tail = len % 64;
    uint8_t padded[128] = {};
    if (tail) __builtin_memcpy(padded, data + blocks * 64, tail);
    padded[tail] = 0x80;
    unsigned end = tail < 56 ? 64 : 128;
    uint64_t bits = __builtin_bswap64(len << 3);
    __builtin_memcpy(padded + end - sizeof(bits), &bits, sizeof(bits));
    hirsel_core_sha1_compress(state, padded, end / 64);
}
