// Freestanding signature verification (Ed25519, ECDSA P-256/P-384 fixed & DER,
// RSA PKCS#1 v1.5 / PSS SHA-256) matching ring::signature for wasm32 compute.
#include <stddef.h>
#include <stdint.h>

extern "C" void hirsel_core_sha256_blocks(uint32_t *, const uint8_t *, uint64_t);
extern "C" void hirsel_core_sha512_blocks(uint64_t *, const uint8_t *, uint64_t);

namespace {

using u128 = unsigned __int128;

// ---------------------------------------------------------------------------
// SHA-256 / SHA-384 / SHA-512 one-shot & streaming wrappers over sha.cpp
// ---------------------------------------------------------------------------
static inline void store_be32(uint8_t *p, uint32_t v) {
    v = __builtin_bswap32(v);
    __builtin_memcpy(p, &v, 4);
}
static inline void store_be64(uint8_t *p, uint64_t v) {
    v = __builtin_bswap64(v);
    __builtin_memcpy(p, &v, 8);
}
static inline uint64_t load_be64(const uint8_t *p) {
    uint64_t v;
    __builtin_memcpy(&v, p, 8);
    return __builtin_bswap64(v);
}
static inline uint64_t load_le64(const uint8_t *p) {
    uint64_t v;
    __builtin_memcpy(&v, p, 8);
    return v;
}
static inline void store_le64(uint8_t *p, uint64_t v) {
    __builtin_memcpy(p, &v, 8);
}

struct Sha256 {
    uint32_t h[8];
    uint8_t buf[64];
    size_t len;
    uint64_t total;

    void init() {
        h[0] = 0x6a09e667u; h[1] = 0xbb67ae85u; h[2] = 0x3c6ef372u; h[3] = 0xa54ff53au;
        h[4] = 0x510e527fu; h[5] = 0x9b05688cu; h[6] = 0x1f83d9abu; h[7] = 0x5be0cd19u;
        len = 0;
        total = 0;
    }
    void update(const uint8_t *p, uint64_t n) {
        if (!n) return;
        total += n;
        if (len) {
            size_t take = 64 - len;
            if (n < take) {
                __builtin_memcpy(buf + len, p, (size_t)n);
                len += (size_t)n;
                return;
            }
            __builtin_memcpy(buf + len, p, take);
            hirsel_core_sha256_blocks(h, buf, 1);
            p += take;
            n -= take;
            len = 0;
        }
        uint64_t blocks = n / 64;
        if (blocks) {
            hirsel_core_sha256_blocks(h, p, blocks);
            p += blocks * 64;
            n -= blocks * 64;
        }
        if (n) {
            __builtin_memcpy(buf, p, (size_t)n);
            len = (size_t)n;
        }
    }
    void finish(uint8_t out[32]) {
        uint64_t bits = total * 8;
        buf[len++] = 0x80;
        if (len > 56) {
            __builtin_memset(buf + len, 0, 64 - len);
            hirsel_core_sha256_blocks(h, buf, 1);
            len = 0;
        }
        __builtin_memset(buf + len, 0, 56 - len);
        store_be64(buf + 56, bits);
        hirsel_core_sha256_blocks(h, buf, 1);
        for (int i = 0; i < 8; ++i) store_be32(out + i * 4, h[i]);
    }
};

struct Sha512 {
    uint64_t h[8];
    uint8_t buf[128];
    size_t len;
    u128 total;

    void init512() {
        h[0] = 0x6a09e667f3bcc908ull; h[1] = 0xbb67ae8584caa73bull;
        h[2] = 0x3c6ef372fe94f82bull; h[3] = 0xa54ff53a5f1d36f1ull;
        h[4] = 0x510e527fade682d1ull; h[5] = 0x9b05688c2b3e6c1full;
        h[6] = 0x1f83d9abfb41bd6bull; h[7] = 0x5be0cd19137e2179ull;
        len = 0;
        total = 0;
    }
    void init384() {
        h[0] = 0xcbbb9d5dc1059ed8ull; h[1] = 0x629a292a367cd507ull;
        h[2] = 0x9159015a3070dd17ull; h[3] = 0x152fecd8f70e5939ull;
        h[4] = 0x67332667ffc00b31ull; h[5] = 0x8eb44a8768581511ull;
        h[6] = 0xdb0c2e0d64f98fa7ull; h[7] = 0x47b5481dbefa4fa4ull;
        len = 0;
        total = 0;
    }
    void update(const uint8_t *p, uint64_t n) {
        if (!n) return;
        total += n;
        if (len) {
            size_t take = 128 - len;
            if (n < take) {
                __builtin_memcpy(buf + len, p, (size_t)n);
                len += (size_t)n;
                return;
            }
            __builtin_memcpy(buf + len, p, take);
            hirsel_core_sha512_blocks(h, buf, 1);
            p += take;
            n -= take;
            len = 0;
        }
        uint64_t blocks = n / 128;
        if (blocks) {
            hirsel_core_sha512_blocks(h, p, blocks);
            p += blocks * 128;
            n -= blocks * 128;
        }
        if (n) {
            __builtin_memcpy(buf, p, (size_t)n);
            len = (size_t)n;
        }
    }
    void finish(uint8_t *out, size_t out_words) {
        u128 bits = total * 8;
        buf[len++] = 0x80;
        if (len > 112) {
            __builtin_memset(buf + len, 0, 128 - len);
            hirsel_core_sha512_blocks(h, buf, 1);
            len = 0;
        }
        __builtin_memset(buf + len, 0, 112 - len);
        store_be64(buf + 112, (uint64_t)(bits >> 64));
        store_be64(buf + 120, (uint64_t)bits);
        hirsel_core_sha512_blocks(h, buf, 1);
        for (size_t i = 0; i < out_words; ++i) store_be64(out + i * 8, h[i]);
    }
};

// ---------------------------------------------------------------------------
// Fixed-width little-endian limb arithmetic (N = 4 for 256-bit, N = 6 for 384-bit)
// ---------------------------------------------------------------------------
template <size_t N> struct ULimb {
    uint64_t w[N];
};

template <size_t N> static bool limb_is_zero(const ULimb<N> &a) {
    uint64_t acc = 0;
    for (size_t i = 0; i < N; ++i) acc |= a.w[i];
    return acc == 0;
}

template <size_t N> static int limb_cmp(const ULimb<N> &a, const ULimb<N> &b) {
    for (size_t i = N; i-- > 0;) {
        if (a.w[i] != b.w[i]) return a.w[i] < b.w[i] ? -1 : 1;
    }
    return 0;
}

template <size_t N> static uint64_t limb_add(ULimb<N> &r, const ULimb<N> &a, const ULimb<N> &b) {
    u128 c = 0;
    for (size_t i = 0; i < N; ++i) {
        c += (u128)a.w[i] + b.w[i];
        r.w[i] = (uint64_t)c;
        c >>= 64;
    }
    return (uint64_t)c;
}

template <size_t N> static uint64_t limb_sub(ULimb<N> &r, const ULimb<N> &a, const ULimb<N> &b) {
    u128 borrow = 0;
    for (size_t i = 0; i < N; ++i) {
        u128 sub = (u128)b.w[i] + borrow;
        borrow = a.w[i] < sub ? 1 : 0;
        r.w[i] = (uint64_t)((u128)a.w[i] - sub);
    }
    return (uint64_t)borrow;
}

template <size_t N> static void mod_add(ULimb<N> &r, const ULimb<N> &a, const ULimb<N> &b, const ULimb<N> &m) {
    uint64_t c = limb_add(r, a, b);
    if (c || limb_cmp(r, m) >= 0) limb_sub(r, r, m);
}

template <size_t N> static void mod_sub(ULimb<N> &r, const ULimb<N> &a, const ULimb<N> &b, const ULimb<N> &m) {
    if (limb_sub(r, a, b)) limb_add(r, r, m);
}

// General modular reduction of a 2N-limb product mod m (Montgomery form).
static uint64_t mont_n0inv(uint64_t m0) {
    uint64_t x = 1;
    for (int i = 0; i < 6; ++i) x *= 2ull - m0 * x;
    return ~x + 1ull;
}

template <size_t N> struct Mont {
    ULimb<N> mod;
    uint64_t n0inv;
    ULimb<N> r2; // R^2 mod m
    ULimb<N> one; // R mod m

    void init(const ULimb<N> &m) {
        mod = m;
        n0inv = mont_n0inv(m.w[0]);
        // Compute 1 * R mod m = 2^(64*N) mod m and R^2 mod m by doubling.
        ULimb<N> cur{};
        cur.w[0] = 1;
        for (size_t i = 0; i < 64 * N; ++i) mod_add(cur, cur, cur, mod);
        one = cur;
        for (size_t i = 0; i < 64 * N; ++i) mod_add(cur, cur, cur, mod);
        r2 = cur;
    }

    void mul(ULimb<N> &out, const ULimb<N> &a, const ULimb<N> &b) const {
        uint64_t t[N + 2] = {};
        for (size_t i = 0; i < N; ++i) {
            u128 carry = 0;
            for (size_t j = 0; j < N; ++j) {
                carry += (u128)a.w[i] * b.w[j] + t[j];
                t[j] = (uint64_t)carry;
                carry >>= 64;
            }
            carry += t[N];
            t[N] = (uint64_t)carry;
            t[N + 1] = (uint64_t)(carry >> 64);

            uint64_t u = t[0] * n0inv;
            carry = ((u128)u * mod.w[0] + t[0]) >> 64;
            for (size_t j = 1; j < N; ++j) {
                carry += (u128)u * mod.w[j] + t[j];
                t[j - 1] = (uint64_t)carry;
                carry >>= 64;
            }
            carry += t[N];
            t[N - 1] = (uint64_t)carry;
            t[N] = t[N + 1] + (uint64_t)(carry >> 64);
        }
        for (size_t i = 0; i < N; ++i) out.w[i] = t[i];
        if (t[N] || limb_cmp(out, mod) >= 0) limb_sub(out, out, mod);
    }

    void sqr(ULimb<N> &out, const ULimb<N> &a) const { mul(out, a, a); }

    void to_mont(ULimb<N> &out, const ULimb<N> &a) const { mul(out, a, r2); }

    void from_mont(ULimb<N> &out, const ULimb<N> &a) const {
        ULimb<N> u{};
        u.w[0] = 1;
        mul(out, a, u);
    }

    void pow(ULimb<N> &out, const ULimb<N> &base_m, const ULimb<N> &exp) const {
        ULimb<N> acc = one;
        ULimb<N> cur = base_m;
        for (size_t i = 0; i < N; ++i) {
            uint64_t word = exp.w[i];
            for (int bit = 0; bit < 64; ++bit) {
                if (word & 1ull) mul(acc, acc, cur);
                sqr(cur, cur);
                word >>= 1;
            }
        }
        out = acc;
    }

    // Modular inverse via Fermat's little theorem (mod is prime): a^(mod - 2).
    void inv(ULimb<N> &out, const ULimb<N> &a_m) const {
        ULimb<N> two{};
        two.w[0] = 2;
        ULimb<N> exp;
        limb_sub(exp, mod, two);
        pow(out, a_m, exp);
    }
};

template <size_t N> static void load_be_limb(ULimb<N> &out, const uint8_t *bytes) {
    for (size_t i = 0; i < N; ++i) {
        out.w[N - 1 - i] = load_be64(bytes + i * 8);
    }
}

template <size_t N> static void load_le_limb(ULimb<N> &out, const uint8_t *bytes) {
    for (size_t i = 0; i < N; ++i) {
        out.w[i] = load_le64(bytes + i * 8);
    }
}

template <size_t N> static void store_le_limb(uint8_t *bytes, const ULimb<N> &in) {
    for (size_t i = 0; i < N; ++i) {
        store_le64(bytes + i * 8, in.w[i]);
    }
}

// ---------------------------------------------------------------------------
// Ed25519 verification (RFC 8032 / ring::signature::ED25519)
// ---------------------------------------------------------------------------
namespace ed25519 {

using Fe = ULimb<4>;

static constexpr Fe P = {{
    0xffffffffffffffedull, 0xffffffffffffffffull,
    0xffffffffffffffffull, 0x7fffffffffffffffull,
}};

static constexpr Fe L = {{
    0x5812631a5cf5d3edull, 0x14def9dea2f79cd6ull,
    0x0000000000000000ull, 0x1000000000000000ull,
}};

// d = -121665/121666 mod p
static constexpr Fe D = {{
    0x75eb4dca135978a3ull, 0x00700a4d4141d8abull,
    0x8cc740797779e898ull, 0x52036cee2b6ffe73ull,
}};

// sqrt(-1) = 2^((p-1)/4) mod p
static constexpr Fe SQRT_M1 = {{
    0xc4ee1b274a0ea0b0ull, 0x2f431806ad2fe478ull,
    0x2b4d00993dfbd7a7ull, 0x2b8324804fc1df0bull,
}};

// Base point B = (Bx, By)
static constexpr Fe BX = {{
    0xc9562d608f25d51aull, 0x692cc7609525a7b2ull,
    0xc0a4e231fdd6dc5cull, 0x216936d3cd6e53feull,
}};
static constexpr Fe BY = {{
    0x6666666666666658ull, 0x6666666666666666ull,
    0x6666666666666666ull, 0x6666666666666666ull,
}};

struct Point {
    Fe x, y, z, t; // Extended twisted Edwards coordinates (in Montgomery form)
};

static Point ed_identity(const Mont<4> &mp) {
    Point p{};
    p.y = mp.one;
    p.z = mp.one;
    return p;
}

static Point ed_add(const Mont<4> &mp, const Fe &d2_m, const Point &a, const Point &b) {
    Fe ym1, yp1, ym2, yp2, A, B, C, D_, E, F, G, H;
    mod_sub(ym1, a.y, a.x, mp.mod);
    mod_add(yp1, a.y, a.x, mp.mod);
    mod_sub(ym2, b.y, b.x, mp.mod);
    mod_add(yp2, b.y, b.x, mp.mod);
    mp.mul(A, ym1, ym2);
    mp.mul(B, yp1, yp2);
    mp.mul(C, a.t, b.t);
    mp.mul(C, C, d2_m);
    mp.mul(D_, a.z, b.z);
    mod_add(D_, D_, D_, mp.mod);
    mod_sub(E, B, A, mp.mod);
    mod_sub(F, D_, C, mp.mod);
    mod_add(G, D_, C, mp.mod);
    mod_add(H, B, A, mp.mod);
    Point r;
    mp.mul(r.x, E, F);
    mp.mul(r.y, G, H);
    mp.mul(r.t, E, H);
    mp.mul(r.z, F, G);
    return r;
}

static Point ed_double(const Mont<4> &mp, const Point &a) {
    Fe A, B, C, D_, E, G, F, H, xy;
    mp.sqr(A, a.x);
    mp.sqr(B, a.y);
    mp.sqr(C, a.z);
    mod_add(C, C, C, mp.mod);
    Fe zero{};
    mod_sub(D_, zero, A, mp.mod);
    mod_add(xy, a.x, a.y, mp.mod);
    mp.sqr(E, xy);
    mod_sub(E, E, A, mp.mod);
    mod_sub(E, E, B, mp.mod);
    mod_add(G, D_, B, mp.mod);
    mod_sub(F, G, C, mp.mod);
    mod_sub(H, D_, B, mp.mod);
    Point r;
    mp.mul(r.x, E, F);
    mp.mul(r.y, G, H);
    mp.mul(r.t, E, H);
    mp.mul(r.z, F, G);
    return r;
}

static bool decode_point(const Mont<4> &mp, const Fe &d_m, const uint8_t bytes[32], Point &out) {
    Fe y;
    load_le_limb(y, bytes);
    uint8_t sign = bytes[31] >> 7;
    y.w[3] &= 0x7fffffffffffffffull;
    // Note: ring/BoringSSL allows y >= p? No, RFC 8032 requires y < p; BoringSSL reduces y mod p for A.
    // Wait: ring rejects non-canonical y in A only if sqrt fails, or reduces mod p. Let's check exact canonical y < p:
    if (limb_cmp(y, mp.mod) >= 0) return false;

    Fe ym, y2, u, v, v3, v7, uv7, exp, x, vx2, neg_u;
    mp.to_mont(ym, y);
    mp.sqr(y2, ym);
    mod_sub(u, y2, mp.one, mp.mod);
    mp.mul(v, y2, d_m);
    mod_add(v, v, mp.one, mp.mod);
    // x = u * v^3 * (u * v^7)^((p - 5) / 8)
    mp.sqr(v3, v);
    mp.mul(v3, v3, v); // v^3
    mp.sqr(v7, v3);
    mp.mul(v7, v7, v); // v^7
    mp.mul(uv7, u, v7);
    // (p - 5) / 8 = 2^252 - 3
    exp = {{
        0xfffffffffffffffdull, 0xffffffffffffffffull,
        0xffffffffffffffffull, 0x0fffffffffffffffull,
    }};
    mp.pow(x, uv7, exp);
    mp.mul(x, x, u);
    mp.mul(x, x, v3);

    mp.sqr(vx2, x);
    mp.mul(vx2, vx2, v);
    if (limb_cmp(vx2, u) != 0) {
        Fe zero{};
        mod_sub(neg_u, zero, u, mp.mod);
        if (limb_cmp(vx2, neg_u) != 0) return false;
        Fe sm1_m;
        mp.to_mont(sm1_m, SQRT_M1);
        mp.mul(x, x, sm1_m);
    }
    Fe x_plain;
    mp.from_mont(x_plain, x);
    if (limb_is_zero(x_plain)) {
        if (sign != 0) return false;
    } else if ((x_plain.w[0] & 1ull) != sign) {
        Fe zero{};
        mod_sub(x, zero, x, mp.mod);
    }
    out.x = x;
    out.y = ym;
    out.z = mp.one;
    mp.mul(out.t, out.x, out.y);
    return true;
}

static void encode_point(const Mont<4> &mp, const Point &p, uint8_t out[32]) {
    Fe zi, xm, ym, x, y;
    mp.inv(zi, p.z);
    mp.mul(xm, p.x, zi);
    mp.mul(ym, p.y, zi);
    mp.from_mont(x, xm);
    mp.from_mont(y, ym);
    store_le_limb(out, y);
    out[31] |= (uint8_t)((x.w[0] & 1ull) << 7);
}

// Reduce 512-bit little-endian hash mod L.
static Fe reduce_512_mod_l(const uint8_t hash[64]) {
    // Horner in 2^64 using Mont<4> over L.
    Mont<4> ml;
    ml.init(L);
    // base = 2^64 mod L in Montgomery form
    Fe b{};
    b.w[1] = 1; // 2^64 < L
    Fe bm;
    ml.to_mont(bm, b);
    Fe acc{};
    for (int i = 7; i >= 0; --i) {
        ml.mul(acc, acc, bm);
        Fe w{};
        w.w[0] = load_le64(hash + i * 8);
        Fe wm;
        ml.to_mont(wm, w);
        mod_add(acc, acc, wm, ml.mod);
    }
    Fe res;
    ml.from_mont(res, acc);
    return res;
}

static Point scalar_mul(const Mont<4> &mp, const Fe &d2_m, const Point &base, const Fe &s) {
    Point acc = ed_identity(mp);
    Point cur = base;
    for (int i = 0; i < 4; ++i) {
        uint64_t w = s.w[i];
        for (int b = 0; b < 64; ++b) {
            if (w & 1ull) acc = ed_add(mp, d2_m, acc, cur);
            cur = ed_double(mp, cur);
            w >>= 1;
        }
    }
    return acc;
}

// The y coordinates below p - 1 of the eight small-order points, little-endian.
static constexpr uint8_t SMALL_ORDER_Y[4][32] = {
    {0},
    {1},
    {0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98, 0xf0,
     0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53, 0xfc, 0x05},
    {0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67, 0x0f,
     0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac, 0x03, 0x7a},
};

// A weak point (docs/spec/core-crypto.md): y >= p - 1 (p - 1 has order 2, y >= p is
// noncanonical) or the y of a small-order point. Bit 255 holds the parity of x.
static bool weak_point(const uint8_t *point) {
    uint8_t top = point[31] & 0x7f;
    bool high = point[0] >= 0xec && top == 0x7f;
    for (int i = 1; i < 31; ++i) high = high && point[i] == 0xff;
    if (high) return true;
    for (const auto &y : SMALL_ORDER_Y) {
        bool same = top == y[31];
        for (int i = 0; i < 31; ++i) same = same && point[i] == y[i];
        if (same) return true;
    }
    return false;
}

static uint64_t verify(
    const uint8_t *key, uint64_t key_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    if (key_len != 32 || sig_len != 64) return 0;
    if (weak_point(key) || weak_point(sig)) return 0;
    Fe s;
    load_le_limb(s, sig + 32);
    if (limb_cmp(s, L) >= 0) return 0;

    Mont<4> mp;
    mp.init(P);
    Fe d_m, d2_m;
    mp.to_mont(d_m, D);
    mod_add(d2_m, d_m, d_m, mp.mod);

    Point A;
    if (!decode_point(mp, d_m, key, A)) return 0;
    // Negate A -> (-x, y, z, -t) so [s]B + [k](-A) = R.
    Fe zero{};
    mod_sub(A.x, zero, A.x, mp.mod);
    mod_sub(A.t, zero, A.t, mp.mod);

    Sha512 h;
    h.init512();
    h.update(sig, 32);
    h.update(key, 32);
    h.update(msg, msg_len);
    uint8_t digest[64];
    h.finish(digest, 8);
    Fe k = reduce_512_mod_l(digest);

    Point B;
    mp.to_mont(B.x, BX);
    mp.to_mont(B.y, BY);
    B.z = mp.one;
    mp.mul(B.t, B.x, B.y);

    Point sB = scalar_mul(mp, d2_m, B, s);
    Point kNegA = scalar_mul(mp, d2_m, A, k);
    Point R = ed_add(mp, d2_m, sB, kNegA);
    uint8_t r_check[32];
    encode_point(mp, R, r_check);
    uint8_t diff = 0;
    for (int i = 0; i < 32; ++i) diff |= r_check[i] ^ sig[i];
    return diff == 0 ? 1 : 0;
}

} // namespace ed25519

// ---------------------------------------------------------------------------
// ECDSA over NIST P-256 and P-384 (short Weierstrass a = -3)
// ---------------------------------------------------------------------------
template <size_t N> struct Weierstrass {
    Mont<N> mp; // mod p
    Mont<N> mn; // mod n
    ULimb<N> b_m;
    ULimb<N> gx_m, gy_m;

    struct JPoint {
        ULimb<N> x, y, z;
        bool inf;
    };

    JPoint dbl(const JPoint &p) const {
        if (p.inf || limb_is_zero(p.y)) return {{}, {}, {}, true};
        ULimb<N> delta, gamma, beta, alpha, t1, t2, x3, y3, z3;
        mp.sqr(delta, p.z);
        mp.sqr(gamma, p.y);
        mp.mul(beta, p.x, gamma);
        mod_sub(t1, p.x, delta, mp.mod);
        mod_add(t2, p.x, delta, mp.mod);
        mp.mul(alpha, t1, t2);
        mod_add(t1, alpha, alpha, mp.mod);
        mod_add(alpha, t1, alpha, mp.mod); // 3*(x - z^2)*(x + z^2)

        mp.sqr(x3, alpha);
        mod_add(t1, beta, beta, mp.mod);
        mod_add(t1, t1, t1, mp.mod); // 4*beta
        mod_add(t2, t1, t1, mp.mod); // 8*beta
        mod_sub(x3, x3, t2, mp.mod);

        mod_add(z3, p.y, p.z, mp.mod);
        mp.sqr(z3, z3);
        mod_sub(z3, z3, gamma, mp.mod);
        mod_sub(z3, z3, delta, mp.mod);

        mod_sub(t1, t1, x3, mp.mod); // 4*beta - x3
        mp.mul(y3, alpha, t1);
        mp.sqr(t2, gamma);
        mod_add(t2, t2, t2, mp.mod);
        mod_add(t2, t2, t2, mp.mod);
        mod_add(t2, t2, t2, mp.mod); // 8*gamma^2
        mod_sub(y3, y3, t2, mp.mod);
        return {x3, y3, z3, false};
    }

    JPoint add(const JPoint &p, const JPoint &q) const {
        if (p.inf) return q;
        if (q.inf) return p;
        ULimb<N> z1z1, z2z2, u1, u2, s1, s2, h, r, hh, hhh, v, x3, y3, z3, t1;
        mp.sqr(z1z1, p.z);
        mp.sqr(z2z2, q.z);
        mp.mul(u1, p.x, z2z2);
        mp.mul(u2, q.x, z1z1);
        mp.mul(s1, p.y, q.z);
        mp.mul(s1, s1, z2z2);
        mp.mul(s2, q.y, p.z);
        mp.mul(s2, s2, z1z1);
        if (limb_cmp(u1, u2) == 0) {
            if (limb_cmp(s1, s2) == 0) return dbl(p);
            return {{}, {}, {}, true};
        }
        mod_sub(h, u2, u1, mp.mod);
        mod_sub(r, s2, s1, mp.mod);
        mp.sqr(hh, h);
        mp.mul(hhh, h, hh);
        mp.mul(v, u1, hh);

        mp.sqr(x3, r);
        mod_sub(x3, x3, hhh, mp.mod);
        mod_sub(x3, x3, v, mp.mod);
        mod_sub(x3, x3, v, mp.mod);

        mod_sub(t1, v, x3, mp.mod);
        mp.mul(y3, r, t1);
        mp.mul(t1, s1, hhh);
        mod_sub(y3, y3, t1, mp.mod);

        mp.mul(z3, p.z, q.z);
        mp.mul(z3, z3, h);
        return {x3, y3, z3, false};
    }

    JPoint scalar_mul(const JPoint &base, const ULimb<N> &k) const {
        JPoint acc{{}, {}, {}, true};
        JPoint cur = base;
        for (size_t i = 0; i < N; ++i) {
            uint64_t w = k.w[i];
            for (int bit = 0; bit < 64; ++bit) {
                if (w & 1ull) acc = add(acc, cur);
                cur = dbl(cur);
                w >>= 1;
            }
        }
        return acc;
    }

    bool verify_rs(
        const uint8_t *key, uint64_t key_len,
        const ULimb<N> &z_raw,
        const ULimb<N> &r, const ULimb<N> &s
    ) const {
        if (key_len != 1 + 2 * N * 8 || key[0] != 0x04) return false;
        if (limb_is_zero(r) || limb_cmp(r, mn.mod) >= 0) return false;
        if (limb_is_zero(s) || limb_cmp(s, mn.mod) >= 0) return false;

        ULimb<N> qx, qy;
        load_be_limb(qx, key + 1);
        load_be_limb(qy, key + 1 + N * 8);
        if (limb_cmp(qx, mp.mod) >= 0 || limb_cmp(qy, mp.mod) >= 0) return false;

        ULimb<N> qx_m, qy_m, lhs, rhs, three_x;
        mp.to_mont(qx_m, qx);
        mp.to_mont(qy_m, qy);
        mp.sqr(lhs, qy_m);
        mp.sqr(rhs, qx_m);
        mp.mul(rhs, rhs, qx_m);
        mod_add(three_x, qx_m, qx_m, mp.mod);
        mod_add(three_x, three_x, qx_m, mp.mod);
        mod_sub(rhs, rhs, three_x, mp.mod);
        mod_add(rhs, rhs, b_m, mp.mod);
        if (limb_cmp(lhs, rhs) != 0) return false;

        ULimb<N> z = z_raw;
        if (limb_cmp(z, mn.mod) >= 0) limb_sub(z, z, mn.mod);

        ULimb<N> s_m, w_m, z_m, r_m, u1_m, u2_m, u1, u2;
        mn.to_mont(s_m, s);
        mn.inv(w_m, s_m);
        mn.to_mont(z_m, z);
        mn.to_mont(r_m, r);
        mn.mul(u1_m, z_m, w_m);
        mn.mul(u2_m, r_m, w_m);
        mn.from_mont(u1, u1_m);
        mn.from_mont(u2, u2_m);

        JPoint G{gx_m, gy_m, mp.one, false};
        JPoint Q{qx_m, qy_m, mp.one, false};
        JPoint P = add(scalar_mul(G, u1), scalar_mul(Q, u2));
        if (P.inf || limb_is_zero(P.z)) return false;

        ULimb<N> zi, zi2, px_m, px;
        mp.inv(zi, P.z);
        mp.sqr(zi2, zi);
        mp.mul(px_m, P.x, zi2);
        mp.from_mont(px, px_m);
        if (limb_cmp(px, mn.mod) >= 0) limb_sub(px, px, mn.mod);
        return limb_cmp(px, r) == 0;
    }
};

// Strict ASN.1 DER parser for ECDSA-Sig-Value ::= SEQUENCE { r INTEGER, s INTEGER }
static bool parse_der_len(const uint8_t *p, size_t end, size_t &pos, size_t &out_len) {
    if (pos >= end) return false;
    uint8_t first = p[pos++];
    if ((first & 0x80u) == 0) {
        out_len = first;
        return out_len <= end - pos;
    }
    size_t nbytes = first & 0x7fu;
    if (nbytes == 0 || nbytes > 2 || nbytes > end - pos) return false;
    size_t val = 0;
    for (size_t i = 0; i < nbytes; ++i) val = (val << 8) | p[pos++];
    if (nbytes == 1 && val < 128) return false;
    if (nbytes == 2 && val < 256) return false;
    if (val > end - pos) return false;
    out_len = val;
    return true;
}

template <size_t N>
static bool parse_der_int(const uint8_t *p, size_t end, size_t &pos, ULimb<N> &out) {
    if (pos >= end || p[pos++] != 0x02) return false;
    size_t len = 0;
    if (!parse_der_len(p, end, pos, len) || len == 0) return false;
    const uint8_t *v = p + pos;
    pos += len;
    // Negative or non-minimal DER integer
    if (v[0] & 0x80u) return false;
    if (len > 1 && v[0] == 0x00 && (v[1] & 0x80u) == 0) return false;
    if (v[0] == 0x00) {
        v += 1;
        len -= 1;
    }
    if (len > N * 8) return false;
    uint8_t buf[N * 8] = {};
    __builtin_memcpy(buf + (N * 8 - len), v, len);
    load_be_limb(out, buf);
    return true;
}

template <size_t N>
static bool parse_der_sig(const uint8_t *sig, uint64_t sig_len, ULimb<N> &r, ULimb<N> &s) {
    if (sig_len < 6 || sig_len > 256) return false;
    size_t end = (size_t)sig_len;
    size_t pos = 0;
    if (sig[pos++] != 0x30) return false;
    size_t seq_len = 0;
    if (!parse_der_len(sig, end, pos, seq_len)) return false;
    if (pos + seq_len != end) return false;
    if (!parse_der_int(sig, end, pos, r)) return false;
    if (!parse_der_int(sig, end, pos, s)) return false;
    return pos == end;
}

static Weierstrass<4> make_p256() {
    Weierstrass<4> c;
    c.mp.init({{0xffffffffffffffffull, 0x00000000ffffffffull, 0x0000000000000000ull, 0xffffffff00000001ull}});
    c.mn.init({{0xf3b9cac2fc632551ull, 0xbce6faada7179e84ull, 0xffffffffffffffffull, 0xffffffff00000000ull}});
    c.mp.to_mont(c.b_m, {{0x3bce3c3e27d2604bull, 0x651d06b0cc53b0f6ull, 0xb3ebbd55769886bcull, 0x5ac635d8aa3a93e7ull}});
    c.mp.to_mont(c.gx_m, {{0xf4a13945d898c296ull, 0x77037d812deb33a0ull, 0xf8bce6e563a440f2ull, 0x6b17d1f2e12c4247ull}});
    c.mp.to_mont(c.gy_m, {{0xcbb6406837bf51f5ull, 0x2bce33576b315eceull, 0x8ee7eb4a7c0f9e16ull, 0x4fe342e2fe1a7f9bull}});
    return c;
}

static Weierstrass<6> make_p384() {
    Weierstrass<6> c;
    c.mp.init({{
        0x00000000ffffffffull, 0xffffffff00000000ull, 0xfffffffffffffffeull,
        0xffffffffffffffffull, 0xffffffffffffffffull, 0xffffffffffffffffull,
    }});
    c.mn.init({{
        0xecec196accc52973ull, 0x581a0db248b0a77aull, 0xc7634d81f4372ddfull,
        0xffffffffffffffffull, 0xffffffffffffffffull, 0xffffffffffffffffull,
    }});
    c.mp.to_mont(c.b_m, {{
        0x2a85c8edd3ec2aefull, 0xc656398d8a2ed19dull, 0x0314088f5013875aull,
        0x181d9c6efe814112ull, 0x988e056be3f82d19ull, 0xb3312fa7e23ee7e4ull,
    }});
    c.mp.to_mont(c.gx_m, {{
        0x3a545e3872760ab7ull, 0x5502f25dbf55296cull, 0x59f741e082542a38ull,
        0x6e1d3b628ba79b98ull, 0x8eb1c71ef320ad74ull, 0xaa87ca22be8b0537ull,
    }});
    c.mp.to_mont(c.gy_m, {{
        0x7a431d7c90ea0e5full, 0x0a60b1ce1d7e819dull, 0xe9da3113b5f0b8c0ull,
        0xf8f41dbd289a147cull, 0x5d9e98bf9292dc29ull, 0x3617de4a96262c6full,
    }});
    return c;
}

// ---------------------------------------------------------------------------
// RSA PKCS#1 v1.5 SHA-256 and RSA-PSS SHA-256 (2048..=8192 bits, matching ring)
// ---------------------------------------------------------------------------
namespace rsa {

static constexpr size_t MAX_LIMBS = 128; // 8192 bits

static int bn_cmp(const uint64_t *a, const uint64_t *b, size_t n) {
    for (size_t i = n; i-- > 0;) {
        if (a[i] != b[i]) return a[i] < b[i] ? -1 : 1;
    }
    return 0;
}

static void bn_sub(uint64_t *r, const uint64_t *a, const uint64_t *b, size_t n) {
    u128 borrow = 0;
    for (size_t i = 0; i < n; ++i) {
        u128 sub = (u128)b[i] + borrow;
        borrow = a[i] < sub ? 1 : 0;
        r[i] = (uint64_t)((u128)a[i] - sub);
    }
}

static void bn_mod_add(uint64_t *r, const uint64_t *a, const uint64_t *b, const uint64_t *m, size_t n) {
    u128 c = 0;
    for (size_t i = 0; i < n; ++i) {
        c += (u128)a[i] + b[i];
        r[i] = (uint64_t)c;
        c >>= 64;
    }
    if (c || bn_cmp(r, m, n) >= 0) bn_sub(r, r, m, n);
}

static void bn_mont_mul(
    uint64_t *out, const uint64_t *a, const uint64_t *b,
    const uint64_t *m, uint64_t n0inv, size_t n
) {
    uint64_t t[MAX_LIMBS + 2] = {};
    for (size_t i = 0; i < n; ++i) {
        u128 carry = 0;
        for (size_t j = 0; j < n; ++j) {
            carry += (u128)a[i] * b[j] + t[j];
            t[j] = (uint64_t)carry;
            carry >>= 64;
        }
        carry += t[n];
        t[n] = (uint64_t)carry;
        t[n + 1] = (uint64_t)(carry >> 64);

        uint64_t u = t[0] * n0inv;
        carry = ((u128)u * m[0] + t[0]) >> 64;
        for (size_t j = 1; j < n; ++j) {
            carry += (u128)u * m[j] + t[j];
            t[j - 1] = (uint64_t)carry;
            carry >>= 64;
        }
        carry += t[n];
        t[n - 1] = (uint64_t)carry;
        t[n] = t[n + 1] + (uint64_t)(carry >> 64);
    }
    for (size_t i = 0; i < n; ++i) out[i] = t[i];
    if (t[n] || bn_cmp(out, m, n) >= 0) bn_sub(out, out, m, n);
}

static void strip_zeros(const uint8_t *&p, uint64_t &len) {
    while (len > 0 && *p == 0) {
        ++p;
        --len;
    }
}

static void load_be_bn(uint64_t *out, size_t n_limbs, const uint8_t *bytes, size_t len) {
    __builtin_memset(out, 0, n_limbs * sizeof(uint64_t));
    for (size_t i = 0; i < len; ++i) {
        size_t rev = len - 1 - i;
        out[rev / 8] |= (uint64_t)bytes[i] << ((rev % 8) * 8);
    }
}

static void store_be_bn(uint8_t *out, size_t len, const uint64_t *in) {
    for (size_t i = 0; i < len; ++i) {
        size_t rev = len - 1 - i;
        out[i] = (uint8_t)(in[rev / 8] >> ((rev % 8) * 8));
    }
}

static bool rsa_raw_verify(
    const uint8_t *n_bytes, uint64_t n_len,
    const uint8_t *e_bytes, uint64_t e_len,
    const uint8_t *sig, uint64_t sig_len,
    uint8_t em[1024], size_t &n_bits_out, size_t &n_bytes_out
) {
    strip_zeros(n_bytes, n_len);
    strip_zeros(e_bytes, e_len);
    if (n_len == 0 || e_len == 0 || n_len > 1024) return false;
    // ring requires n odd, e odd >= 3, 2048 <= n_bits <= 8192, e <= 2^33 - 1
    if ((n_bytes[n_len - 1] & 1u) == 0) return false;
    if ((e_bytes[e_len - 1] & 1u) == 0) return false;
    if (e_len == 1 && e_bytes[0] < 3) return false;
    if (e_len > 5 || (e_len == 5 && e_bytes[0] > 1)) return false;

    size_t leading = (size_t)__builtin_clz((unsigned)n_bytes[0]) - (sizeof(unsigned) * 8 - 8);
    size_t n_bits = (size_t)n_len * 8 - leading;
    if (n_bits < 2048 || n_bits > 8192) return false;
    if (sig_len != n_len) return false;

    size_t n_limbs = ((size_t)n_len + 7) / 8;
    uint64_t mod[MAX_LIMBS], s[MAX_LIMBS];
    load_be_bn(mod, n_limbs, n_bytes, (size_t)n_len);
    load_be_bn(s, n_limbs, sig, (size_t)sig_len);
    if (bn_cmp(s, mod, n_limbs) >= 0) return false;

    uint64_t e_val = 0;
    for (size_t i = 0; i < (size_t)e_len; ++i) e_val = (e_val << 8) | e_bytes[i];

    uint64_t n0inv = mont_n0inv(mod[0]);
    uint64_t one[MAX_LIMBS] = {}, r2[MAX_LIMBS] = {};
    one[0] = 1;
    for (size_t i = 0; i < n_limbs * 64; ++i) bn_mod_add(one, one, one, mod, n_limbs);
    __builtin_memcpy(r2, one, n_limbs * sizeof(uint64_t));
    for (size_t i = 0; i < n_limbs * 64; ++i) bn_mod_add(r2, r2, r2, mod, n_limbs);

    uint64_t base[MAX_LIMBS], acc[MAX_LIMBS], tmp[MAX_LIMBS];
    bn_mont_mul(base, s, r2, mod, n0inv, n_limbs);
    __builtin_memcpy(acc, one, n_limbs * sizeof(uint64_t));

    uint64_t ew = e_val;
    while (ew) {
        if (ew & 1ull) {
            bn_mont_mul(tmp, acc, base, mod, n0inv, n_limbs);
            __builtin_memcpy(acc, tmp, n_limbs * sizeof(uint64_t));
        }
        ew >>= 1;
        if (ew) {
            bn_mont_mul(tmp, base, base, mod, n0inv, n_limbs);
            __builtin_memcpy(base, tmp, n_limbs * sizeof(uint64_t));
        }
    }
    uint64_t unit[MAX_LIMBS] = {};
    unit[0] = 1;
    bn_mont_mul(tmp, acc, unit, mod, n0inv, n_limbs);
    store_be_bn(em, (size_t)n_len, tmp);
    n_bits_out = n_bits;
    n_bytes_out = (size_t)n_len;
    return true;
}

static uint64_t verify_pkcs1_sha256(
    const uint8_t *n, uint64_t n_len,
    const uint8_t *e, uint64_t e_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    uint8_t em[1024];
    size_t n_bits = 0, k = 0;
    if (!rsa_raw_verify(n, n_len, e, e_len, sig, sig_len, em, n_bits, k)) return 0;

    static constexpr uint8_t PREFIX[19] = {
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01,
        0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20,
    };
    uint8_t hash[32];
    Sha256 h;
    h.init();
    h.update(msg, msg_len);
    h.finish(hash);

    size_t t_len = sizeof(PREFIX) + 32;
    if (k < t_len + 11) return 0;
    if (em[0] != 0x00 || em[1] != 0x01) return 0;
    size_t ps_end = k - t_len - 1;
    for (size_t i = 2; i < ps_end; ++i) {
        if (em[i] != 0xff) return 0;
    }
    if (em[ps_end] != 0x00) return 0;
    uint8_t diff = 0;
    for (size_t i = 0; i < sizeof(PREFIX); ++i) diff |= em[ps_end + 1 + i] ^ PREFIX[i];
    for (size_t i = 0; i < 32; ++i) diff |= em[ps_end + 1 + sizeof(PREFIX) + i] ^ hash[i];
    return diff == 0 ? 1 : 0;
}

static uint64_t verify_pss_sha256(
    const uint8_t *n, uint64_t n_len,
    const uint8_t *e, uint64_t e_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    uint8_t em_full[1024];
    size_t n_bits = 0, k = 0;
    if (!rsa_raw_verify(n, n_len, e, e_len, sig, sig_len, em_full, n_bits, k)) return 0;

    size_t em_bits = n_bits - 1;
    size_t em_len = (em_bits + 7) / 8;
    const uint8_t *em = em_full;
    if (em_len < k) {
        if (em_full[0] != 0) return 0;
        em = em_full + 1;
    }
    constexpr size_t h_len = 32;
    constexpr size_t s_len = 32;
    if (em_len < h_len + s_len + 2) return 0;
    if (em[em_len - 1] != 0xbc) return 0;

    size_t db_len = em_len - h_len - 1;
    const uint8_t *masked_db = em;
    const uint8_t *h_val = em + db_len;

    unsigned top_zero_bits = (unsigned)(8 * em_len - em_bits);
    if (top_zero_bits > 0 && (masked_db[0] & (uint8_t)(0xffu << (8 - top_zero_bits))) != 0) {
        return 0;
    }

    uint8_t db[1024];
    uint32_t counter = 0;
    for (size_t off = 0; off < db_len; off += h_len, ++counter) {
        uint8_t cbytes[4];
        store_be32(cbytes, counter);
        uint8_t mask[32];
        Sha256 mgf;
        mgf.init();
        mgf.update(h_val, h_len);
        mgf.update(cbytes, 4);
        mgf.finish(mask);
        size_t chunk = (db_len - off < h_len) ? (db_len - off) : h_len;
        for (size_t i = 0; i < chunk; ++i) db[off + i] = masked_db[off + i] ^ mask[i];
    }
    if (top_zero_bits > 0) {
        db[0] &= (uint8_t)(0xffu >> top_zero_bits);
    }

    size_t ps_len = db_len - s_len - 1;
    for (size_t i = 0; i < ps_len; ++i) {
        if (db[i] != 0) return 0;
    }
    if (db[ps_len] != 0x01) return 0;
    const uint8_t *salt = db + ps_len + 1;

    uint8_t m_hash[32];
    Sha256 mh;
    mh.init();
    mh.update(msg, msg_len);
    mh.finish(m_hash);

    uint8_t zeros[8] = {};
    uint8_t h_prime[32];
    Sha256 hp;
    hp.init();
    hp.update(zeros, 8);
    hp.update(m_hash, 32);
    hp.update(salt, s_len);
    hp.finish(h_prime);

    uint8_t diff = 0;
    for (size_t i = 0; i < 32; ++i) diff |= h_prime[i] ^ h_val[i];
    return diff == 0 ? 1 : 0;
}

} // namespace rsa

} // namespace

extern "C" uint64_t hirsel_core_ed25519_verify(
    const uint8_t *key, uint64_t key_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    return ed25519::verify(key, key_len, msg, msg_len, sig, sig_len);
}

extern "C" uint64_t hirsel_core_p256_verify(
    const uint8_t *key, uint64_t key_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    if (sig_len != 64) return 0;
    uint8_t digest[32];
    Sha256 h;
    h.init();
    h.update(msg, msg_len);
    h.finish(digest);
    ULimb<4> z, r, s;
    load_be_limb(z, digest);
    load_be_limb(r, sig);
    load_be_limb(s, sig + 32);
    return make_p256().verify_rs(key, key_len, z, r, s) ? 1 : 0;
}

extern "C" uint64_t hirsel_core_p256_verify_der(
    const uint8_t *key, uint64_t key_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    ULimb<4> r, s;
    if (!parse_der_sig(sig, sig_len, r, s)) return 0;
    uint8_t digest[32];
    Sha256 h;
    h.init();
    h.update(msg, msg_len);
    h.finish(digest);
    ULimb<4> z;
    load_be_limb(z, digest);
    return make_p256().verify_rs(key, key_len, z, r, s) ? 1 : 0;
}

extern "C" uint64_t hirsel_core_p384_verify(
    const uint8_t *key, uint64_t key_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    if (sig_len != 96) return 0;
    uint8_t digest[48];
    Sha512 h;
    h.init384();
    h.update(msg, msg_len);
    h.finish(digest, 6);
    ULimb<6> z, r, s;
    load_be_limb(z, digest);
    load_be_limb(r, sig);
    load_be_limb(s, sig + 48);
    return make_p384().verify_rs(key, key_len, z, r, s) ? 1 : 0;
}

extern "C" uint64_t hirsel_core_p384_verify_der(
    const uint8_t *key, uint64_t key_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    ULimb<6> r, s;
    if (!parse_der_sig(sig, sig_len, r, s)) return 0;
    uint8_t digest[48];
    Sha512 h;
    h.init384();
    h.update(msg, msg_len);
    h.finish(digest, 6);
    ULimb<6> z;
    load_be_limb(z, digest);
    return make_p384().verify_rs(key, key_len, z, r, s) ? 1 : 0;
}

extern "C" uint64_t hirsel_core_rsa_verify_pkcs1_sha256(
    const uint8_t *n, uint64_t n_len,
    const uint8_t *e, uint64_t e_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    return rsa::verify_pkcs1_sha256(n, n_len, e, e_len, msg, msg_len, sig, sig_len);
}

extern "C" uint64_t hirsel_core_rsa_verify_pss_sha256(
    const uint8_t *n, uint64_t n_len,
    const uint8_t *e, uint64_t e_len,
    const uint8_t *msg, uint64_t msg_len,
    const uint8_t *sig, uint64_t sig_len
) {
    return rsa::verify_pss_sha256(n, n_len, e, e_len, msg, msg_len, sig, sig_len);
}
