/*
 *  xxHash - Extremely Fast Hash algorithm
 *  Copyright (C) 2012-2023, Yann Collet
 *
 *  BSD 2-Clause License (http://www.opensource.org/licenses/bsd-license.php)
 *
 *  Redistribution and use in source and binary forms, with or without
 *  modification, are permitted provided that the following conditions are
 *  met:
 *
 *  * Redistributions of source code must retain the above copyright
 *  notice, this list of conditions and the following disclaimer.
 *  * Redistributions in binary form must reproduce the above
 *  copyright notice, this list of conditions and the following disclaimer
 *  in the documentation and/or other materials provided with the
 *  distribution.
 *
 *  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
 *  "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
 *  LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
 *  A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
 *  OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
 *  SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
 *  LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
 *  DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
 *  THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
 *  (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
 *  OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
 *
 *  You can contact the author at :
 *  - xxHash homepage: http://www.xxhash.com
 *  - xxHash source repository : https://github.com/Cyan4973/xxHash
 */

// xxh3_64bits is based on commit d5891596637d21366b9b1dcf2c0007a3edb26a9e (July
// 2023).
// Adapted from the pinned LLVM Support implementation for seed-zero short
// inputs and caller-supplied stripe secrets. Wasm loads are little-endian.
#include <stddef.h>
#include <stdint.h>

template <class Word> static Word load(const uint8_t *data) {
    Word word;
    __builtin_memcpy(&word, data, sizeof(word));
    return word;
}

static constexpr uint64_t prime1 = 0x9e3779b185ebca87;
static constexpr uint64_t prime2 = 0xc2b2ae3d27d4eb4f;
static constexpr uint64_t prime3 = 0x165667b19e3779f9;
static constexpr uint64_t mix1 = 0x165667919e3779f9;
static constexpr uint64_t mix2 = 0x9fb21c651e98df25;
static constexpr uint8_t secret[192] = {
    0xb8, 0xfe, 0x6c, 0x39, 0x23, 0xa4, 0x4b, 0xbe, 0x7c, 0x01, 0x81, 0x2c, 0xf7, 0x21, 0xad, 0x1c,
    0xde, 0xd4, 0x6d, 0xe9, 0x83, 0x90, 0x97, 0xdb, 0x72, 0x40, 0xa4, 0xa4, 0xb7, 0xb3, 0x67, 0x1f,
    0xcb, 0x79, 0xe6, 0x4e, 0xcc, 0xc0, 0xe5, 0x78, 0x82, 0x5a, 0xd0, 0x7d, 0xcc, 0xff, 0x72, 0x21,
    0xb8, 0x08, 0x46, 0x74, 0xf7, 0x43, 0x24, 0x8e, 0xe0, 0x35, 0x90, 0xe6, 0x81, 0x3a, 0x26, 0x4c,
    0x3c, 0x28, 0x52, 0xbb, 0x91, 0xc3, 0x00, 0xcb, 0x88, 0xd0, 0x65, 0x8b, 0x1b, 0x53, 0x2e, 0xa3,
    0x71, 0x64, 0x48, 0x97, 0xa2, 0x0d, 0xf9, 0x4e, 0x38, 0x19, 0xef, 0x46, 0xa9, 0xde, 0xac, 0xd8,
    0xa8, 0xfa, 0x76, 0x3f, 0xe3, 0x9c, 0x34, 0x3f, 0xf9, 0xdc, 0xbb, 0xc7, 0xc7, 0x0b, 0x4f, 0x1d,
    0x8a, 0x51, 0xe0, 0x4b, 0xcd, 0xb4, 0x59, 0x31, 0xc8, 0x9f, 0x7e, 0xc9, 0xd9, 0x78, 0x73, 0x64,
    0xea, 0xc5, 0xac, 0x83, 0x34, 0xd3, 0xeb, 0xc3, 0xc5, 0x81, 0xa0, 0xff, 0xfa, 0x13, 0x63, 0xeb,
    0x17, 0x0d, 0xdd, 0x51, 0xb7, 0xf0, 0xda, 0x49, 0xd3, 0x16, 0x55, 0x26, 0x29, 0xd4, 0x68, 0x9e,
    0x2b, 0x16, 0xbe, 0x58, 0x7d, 0x47, 0xa1, 0xfc, 0x8f, 0xf8, 0xb8, 0xd1, 0x7a, 0xd0, 0x31, 0xce,
    0x45, 0xcb, 0x3a, 0x8f, 0x95, 0x16, 0x04, 0x28, 0xaf, 0xd7, 0xfb, 0xca, 0xbb, 0x4b, 0x40, 0x7e,
};

static uint64_t xxh64_avalanche(uint64_t hash) {
    hash = (hash ^ (hash >> 33)) * prime2;
    hash = (hash ^ (hash >> 29)) * prime3;
    return hash ^ (hash >> 32);
}

static uint64_t avalanche(uint64_t hash) {
    hash = (hash ^ (hash >> 37)) * mix1;
    return hash ^ (hash >> 32);
}

static uint64_t fold_product(uint64_t left, uint64_t right) {
    __uint128_t product = __uint128_t(left) * right;
    return uint64_t(product) ^ uint64_t(product >> 64);
}

static uint64_t mix_pair(const uint8_t *data, const uint8_t *key) {
    return fold_product(load<uint64_t>(data) ^ load<uint64_t>(key),
                        load<uint64_t>(data + 8) ^ load<uint64_t>(key + 8));
}

static uint64_t short_up_to_16(const uint8_t *data, size_t len) {
    if (len > 8) {
        uint64_t low = load<uint64_t>(data) ^ load<uint64_t>(secret + 24) ^ load<uint64_t>(secret + 32);
        uint64_t high = load<uint64_t>(data + len - 8) ^ load<uint64_t>(secret + 40) ^ load<uint64_t>(secret + 48);
        return avalanche(len + __builtin_bswap64(low) + high + fold_product(low, high));
    }
    if (len >= 4) {
        uint64_t high = load<uint32_t>(data);
        uint64_t low = load<uint32_t>(data + len - 4);
        uint64_t acc = ((high << 32) | low) ^ load<uint64_t>(secret + 8) ^ load<uint64_t>(secret + 16);
        acc ^= __builtin_rotateleft64(acc, 49) ^ __builtin_rotateleft64(acc, 24);
        acc *= mix2;
        acc ^= (acc >> 35) + len;
        acc *= mix2;
        return acc ^ (acc >> 28);
    }
    if (len) {
        uint32_t packed = (uint32_t(data[len / 2]) << 24) | (uint32_t(data[0]) << 16)
                        | (uint32_t(len) << 8) | data[len - 1];
        return xxh64_avalanche(packed ^ load<uint32_t>(secret) ^ load<uint32_t>(secret + 4));
    }
    return xxh64_avalanche(load<uint64_t>(secret + 56) ^ load<uint64_t>(secret + 64));
}

extern "C" uint64_t hirsel_core_xxh3_short(const uint8_t *data, uint64_t len) {
    if (len <= 16) return short_up_to_16(data, len);
    uint64_t acc = len * prime1;
    if (len <= 128) {
        for (size_t i = 0; i < (len - 1) / 32 + 1; ++i) {
            acc += mix_pair(data + 16 * i, secret + 32 * i);
            acc += mix_pair(data + len - 16 * (i + 1), secret + 32 * i + 16);
        }
        return avalanche(acc);
    }
    for (size_t i = 0; i < 128; i += 16)
        acc += mix_pair(data + i, secret + i);
    acc = avalanche(acc);
    // XXH3's midsize secret offsets are 3 and 136 - 17.
    for (size_t i = 128; i + 16 <= len; i += 16)
        acc += mix_pair(data + i, secret + i - 128 + 3);
    return avalanche(acc + mix_pair(data + len - 16, secret + 119));
}

extern "C" void hirsel_core_xxh3_stripes(uint64_t *acc, const uint8_t *data,
                                        const uint8_t *key, uint64_t count) {
    for (; count > 0; --count, data += 64, key += 8) {
        for (size_t i = 0; i < 8; ++i) {
            uint64_t word = load<uint64_t>(data + 8 * i);
            uint64_t keyed = word ^ load<uint64_t>(key + 8 * i);
            acc[i ^ 1] += word;
            acc[i] += uint32_t(keyed) * (keyed >> 32);
        }
    }
}
