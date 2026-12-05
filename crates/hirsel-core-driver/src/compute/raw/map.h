// The same SipHash-1-3 streams and placement fold as hirsel-core-layout.
#if HAS_MAP_OPS
// A MapHash crosses a call by address: on Wasm32 a struct argument or result
// costs each call site its own stack copy.
static void map_hash_init(MapHash *state, word lo, word hi) {
    *state = (MapHash){{lo ^ 0x736f6d6570736575ull, hi ^ 0x646f72616e646f6dull,
                        lo ^ 0x6c7967656e657261ull, hi ^ 0x7465646279746573ull}, 0};
}

static void map_round(word v[4]) {
    v[0] += v[1];
    v[1] = __builtin_rotateleft64(v[1], 13) ^ v[0];
    v[0] = __builtin_rotateleft64(v[0], 32);
    v[2] += v[3];
    v[3] = __builtin_rotateleft64(v[3], 16) ^ v[2];
    v[0] += v[3];
    v[3] = __builtin_rotateleft64(v[3], 21) ^ v[0];
    v[2] += v[1];
    v[1] = __builtin_rotateleft64(v[1], 17) ^ v[2];
    v[2] = __builtin_rotateleft64(v[2], 32);
}

static void map_compress(MapHash *state, word data) {
    state->lanes[3] ^= data;
    map_round(state->lanes);
    state->lanes[0] ^= data;
}

static word map_finish(const MapHash *from, word tail) {
    MapHash state = *from;
    map_compress(&state, tail);
    state.lanes[2] ^= 0xff;
    for (unsigned round = 0; round < 3; round++) map_round(state.lanes);
    return state.lanes[0] ^ state.lanes[1] ^ state.lanes[2] ^ state.lanes[3];
}

static word map_le(const uint8_t *bytes, unsigned width) {
    word value = 0;
    if (width) __builtin_memcpy(&value, bytes, width);
    return value;
}

static void map_add_word(MapHash *state, word value) {
    map_compress(state, value);
    state->bytes += 8;
}

static void map_add_bytes(MapHash *state, const uint8_t *bytes, word length) {
    map_add_word(state, length);
    while (length >= 8) {
        map_add_word(state, map_le(bytes, 8));
        bytes += 8;
        length -= 8;
    }
    if (length) map_add_word(state, map_le(bytes, (unsigned)length));
}

static word map_finish_stream(const MapHash *state) {
    return map_finish(state, state->bytes << 56);
}

static word map_hash_word(const MapHash *key, word value) {
    MapHash state = *key;
    map_add_word(&state, value);
    return map_finish_stream(&state);
}

static word map_hash_bytes(const MapHash *key, const uint8_t *bytes, word length) {
    MapHash state = *key;
    map_add_bytes(&state, bytes, length);
    return map_finish_stream(&state);
}

static word map_raw_hash(const MapHash *key, const uint8_t *bytes, word length) {
    MapHash state = *key;
    word remaining = length;
    while (remaining >= 8) {
        map_compress(&state, map_le(bytes, 8));
        bytes += 8;
        remaining -= 8;
    }
    return map_finish(&state, (length << 56) | map_le(bytes, (unsigned)remaining));
}

// A hash stream held in guest memory at `at`.
static void map_start_at(addr at, const MapHash *key) {
    __builtin_memcpy((void *)(uintptr_t)at, key, sizeof(*key));
}

static void map_add_word_at(addr at, word value) {
    MapHash state;
    __builtin_memcpy(&state, (const void *)(uintptr_t)at, sizeof(state));
    map_add_word(&state, value);
    __builtin_memcpy((void *)(uintptr_t)at, &state, sizeof(state));
}

static void map_add_bytes_at(addr at, const uint8_t *bytes, word length) {
    MapHash state;
    __builtin_memcpy(&state, (const void *)(uintptr_t)at, sizeof(state));
    map_add_bytes(&state, bytes, length);
    __builtin_memcpy((void *)(uintptr_t)at, &state, sizeof(state));
}

static word map_finish_at(addr at) {
    MapHash state;
    __builtin_memcpy(&state, (const void *)(uintptr_t)at, sizeof(state));
    return map_finish_stream(&state);
}

// XOR both halves of the product using four 32-bit partial products.
static word map_fold(word a, word b) {
    word low = (word)(uint32_t)a * (uint32_t)b;
    word middle = (a >> 32) * (uint32_t)b + (low >> 32);
    word carry = (word)(uint32_t)a * (b >> 32) + (uint32_t)middle;
    word high = (a >> 32) * (b >> 32) + (middle >> 32) + (carry >> 32);
    return (a * b) ^ high;
}

static word map_fast_bytes(const uint8_t *bytes, word length) {
    word z = invocation.map_fast[0];
    word salt = invocation.map_fast[1];
    word remaining = length;
    while (remaining > 16) {
        z = map_fold(z ^ map_le(bytes, 8), salt ^ map_le(bytes + 8, 8));
        bytes += 16;
        remaining -= 16;
    }
    word lo = map_le(bytes, (unsigned)(remaining < 8 ? remaining : 8));
    word hi = remaining > 8 ? map_le(bytes + 8, (unsigned)(remaining - 8)) : 0;
    return map_fold(map_fold(z ^ lo, (salt ^ hi) + length), MAP_MIX);
}
#endif

static void init_map_key(word lo, word hi) {
#if USES_MAP_KEY
    MapHash key;
    map_hash_init(&key, lo, hi);
    static const uint8_t fast0[] = "hirsel.map.fast.0";
    static const uint8_t fast1[] = "hirsel.map.fast.1";
    static const uint8_t strong0[] = "hirsel.map.strong.0";
    static const uint8_t strong1[] = "hirsel.map.strong.1";
    invocation.map_hash = key;
    invocation.map_fast[0] = map_raw_hash(&key, fast0, sizeof(fast0) - 1);
    invocation.map_fast[1] = map_raw_hash(&key, fast1, sizeof(fast1) - 1);
    map_hash_init(&invocation.map_strong,
        map_raw_hash(&key, strong0, sizeof(strong0) - 1),
        map_raw_hash(&key, strong1, sizeof(strong1) - 1));
#else
    (void)lo;
    (void)hi;
#endif
}
