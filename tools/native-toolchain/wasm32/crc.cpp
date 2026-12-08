// Reflected CRC updates and concatenation over finalized checksums.
#include <stdint.h>

template <class Word, Word Polynomial> struct Crc {
    static constexpr Word one = Word(1) << (8 * sizeof(Word) - 1);

    static constexpr Word zero_bit(Word crc) {
        return (crc >> 1) ^ (Polynomial & (Word(0) - (crc & 1)));
    }

    struct ByteTable {
        Word values[256] = {};
        constexpr ByteTable() {
            for (unsigned byte = 0; byte < 256; ++byte) {
                Word crc = byte;
                for (unsigned bit = 0; bit < 8; ++bit) crc = zero_bit(crc);
                values[byte] = crc;
            }
        }
    };

    static Word update(Word crc, const uint8_t *data, uint64_t len) {
        static constexpr ByteTable table;
        crc = ~crc;
        for (; len > 0; --len, ++data)
            crc = table.values[uint8_t(crc ^ *data)] ^ (crc >> 8);
        return ~crc;
    }

    // In reflected order the top bit is the constant coefficient.
    static constexpr Word multiply(Word value, Word factor) {
        Word product = 0;
        for (; factor; factor <<= 1, value = zero_bit(value))
            if (factor & one) product ^= value;
        return product;
    }

    struct BytePowers {
        Word values[64] = {};
        constexpr BytePowers() {
            Word power = one >> 8;
            for (auto &value : values) {
                value = power;
                power = multiply(power, power);
            }
        }
    };

    static Word combine(Word a, Word b, uint64_t len_b) {
        static constexpr BytePowers powers;
        while (len_b) {
            a = multiply(a, powers.values[__builtin_ctzll(len_b)]);
            len_b &= len_b - 1;
        }
        return a ^ b;
    }
};

using Castagnoli = Crc<uint32_t, 0x82f63b78>;
using Nvme = Crc<uint64_t, 0x9a6c9329ac4bc9b5>;

extern "C" uint32_t hirsel_core_crc32c(uint32_t crc, const uint8_t *data, uint64_t len) {
    return Castagnoli::update(crc, data, len);
}
extern "C" uint64_t hirsel_core_crc64nvme(uint64_t crc, const uint8_t *data, uint64_t len) {
    return Nvme::update(crc, data, len);
}
extern "C" uint32_t hirsel_core_crc32c_combine(uint32_t a, uint32_t b, uint64_t len_b) {
    return Castagnoli::combine(a, b, len_b);
}
extern "C" uint64_t hirsel_core_crc64nvme_combine(uint64_t a, uint64_t b, uint64_t len_b) {
    return Nvme::combine(a, b, len_b);
}
