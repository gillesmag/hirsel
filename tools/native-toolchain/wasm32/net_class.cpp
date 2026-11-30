// NET-18 address-class table for pure `net.class` in freestanding wasm32 compute.
#include <stdint.h>

namespace {

using u128 = unsigned __int128;

enum AddressClass : uint8_t {
    Public = 0,
    Unspecified = 1,
    ThisNetwork = 2,
    Private = 3,
    SharedCgnat = 4,
    Loopback = 5,
    LinkLocal = 6,
    Protocol = 7,
    Documentation = 8,
    Relay6to4 = 9,
    Benchmarking = 10,
    Multicast = 11,
    Reserved = 12,
    Broadcast = 13,
    UniqueLocal = 14,
    Nat64Local = 15,
    NotGlobal6 = 16,
};

struct Row4 {
    uint32_t prefix;
    uint8_t bits;
    AddressClass cls;
};

static constexpr Row4 V4[] = {
    {0x00000000u, 32, Unspecified},
    {0x00000000u, 8, ThisNetwork},
    {0x0a000000u, 8, Private},
    {0xac100000u, 12, Private},
    {0xc0a80000u, 16, Private},
    {0x64400000u, 10, SharedCgnat},
    {0x7f000000u, 8, Loopback},
    {0xa9fe0000u, 16, LinkLocal},
    {0xc0000000u, 24, Protocol},
    {0xc0000200u, 24, Documentation},
    {0xc6336400u, 24, Documentation},
    {0xcb007100u, 24, Documentation},
    {0xc0586300u, 24, Relay6to4},
    {0xc6120000u, 15, Benchmarking},
    {0xe0000000u, 4, Multicast},
    {0xffffffffu, 32, Broadcast},
    {0xf0000000u, 4, Reserved},
};

static inline u128 mask_bits(unsigned width, unsigned bits) {
    if (bits == 0) return 0;
    return (~(u128)0 << (128u - bits)) >> (128u - width);
}

static inline bool within128(u128 ip, u128 prefix, unsigned bits) {
    return (ip & mask_bits(128u, bits)) == prefix;
}

static AddressClass v4_class(uint32_t ip) {
    for (const auto &row : V4) {
        if (((u128)ip & mask_bits(32u, row.bits)) == (u128)row.prefix) return row.cls;
    }
    return Public;
}

static AddressClass v6_class(u128 ip) {
    if (within128(ip, (u128)0xffffu << 32, 96u) ||
        within128(ip, (u128)0x0064ff9bu << 96, 96u)) {
        return v4_class((uint32_t)ip);
    }
    if (within128(ip, (u128)0x2002u << 112, 16u)) {
        return v4_class((uint32_t)(ip >> 80));
    }
    if (within128(ip, (u128)0x2001u << 112, 32u)) {
        AddressClass server = v4_class((uint32_t)(ip >> 64));
        return server != Public ? server : v4_class(~(uint32_t)ip);
    }
    struct Row6 {
        u128 prefix;
        uint8_t bits;
        AddressClass cls;
    };
    const Row6 v6[] = {
        {0, 128, Unspecified},
        {1, 128, Loopback},
        {(u128)0x0064ff9b0001ull << 80, 48, Nat64Local},
        {(u128)0x20010db8ull << 96, 32, Documentation},
        {(u128)0x3fffull << 112, 20, Documentation},
        {(u128)0x2001ull << 112, 23, Protocol},
        {(u128)0xfcull << 120, 7, UniqueLocal},
        {(u128)0xfe80ull << 112, 10, LinkLocal},
        {(u128)0xffull << 120, 8, Multicast},
    };
    for (const auto &row : v6) {
        if (within128(ip, row.prefix, row.bits)) return row.cls;
    }
    return within128(ip, (u128)2u << 124, 3u) ? Public : NotGlobal6;
}

} // namespace

extern "C" uint64_t hirsel_core_net_class(uint64_t family, uint64_t hi, uint64_t lo) {
    if ((uint8_t)family == 0) return (uint64_t)v4_class((uint32_t)lo);
    return (uint64_t)v6_class(((u128)hi << 64) | (u128)lo);
}
