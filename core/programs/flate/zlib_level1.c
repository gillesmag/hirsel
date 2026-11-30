// The C zlib partner of bench.hirsel: the same seeded frames through
// deflateInit2 raw, level 1. See README.md.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <zlib.h>

enum { WIDTH = 960, HEIGHT = 540, BYTES = WIDTH * HEIGHT * 4 };

static uint64_t next(uint64_t *state) {
    *state = *state * 6364136223846793005u + 1442695040888963407u;
    return *state >> 33;
}

static uint8_t *put_pixel(uint8_t *at, uint64_t blue, uint64_t green, uint64_t red) {
    at[0] = (uint8_t)blue;
    at[1] = (uint8_t)green;
    at[2] = (uint8_t)red;
    at[3] = 0;
    return at + 4;
}

static uint64_t blend(uint64_t ink, unsigned shift, uint64_t coverage) {
    uint64_t channel = (ink >> shift) & 255;
    return channel < 30 ? 30 - (30 - channel) * coverage / 3 : 30 + (channel - 30) * coverage / 3;
}

static void screen(uint8_t *frame) {
    static const uint64_t INK[6] = {0xd4d4d4, 0x569cd6, 0x6a9955, 0xce9178, 0xdcdcaa, 0xc586c0};
    static uint8_t cells[96 * 128], text[33 * 120], inks[33 * 120];
    uint64_t state = 0x5eed0001;
    for (unsigned glyph = 1; glyph < 96; glyph++)
        for (unsigned row = 3; row < 13; row++)
            for (unsigned column = 1; column < 7; column++) {
                uint64_t v = next(&state) & 7;
                cells[glyph * 128 + row * 8 + column] = v < 3 ? 0 : v < 6 ? 3 : v == 6 ? 1 : 2;
            }
    state = 0x5eed0002;
    unsigned cell = 0;
    for (unsigned line = 0; line < 33; line++) {
        uint64_t length = 20 + next(&state) % 101;
        unsigned column = 0;
        while (column < 120) {
            uint64_t word = 1 + next(&state) % 8;
            uint8_t colour = (uint8_t)(next(&state) % 6);
            for (uint64_t i = 0; i < word; i++)
                if (column < 120) {
                    uint64_t pick = next(&state);
                    text[cell] = (uint8_t)(column >= length ? 0 : (pick & 7) == 0
                        ? 1 + (pick >> 3) % 95 : 1 + (pick >> 3) % 26);
                    inks[cell++] = colour;
                    column++;
                }
            if (column < 120) {
                text[cell] = 0;
                inks[cell++] = colour;
                column++;
            }
        }
    }
    for (unsigned y = 0; y < HEIGHT; y++)
        for (unsigned x = 0; x < WIDTH; x++) {
            uint64_t coverage = 0, colour = 0;
            if (y >= 6 && y < 534) {
                unsigned at = (y - 6) / 16 * 120 + x / 8;
                coverage = cells[text[at] * 128 + (y - 6) % 16 * 8 + x % 8];
                colour = INK[inks[at]];
            }
            frame = put_pixel(frame, blend(colour, 0, coverage), blend(colour, 8, coverage),
                              blend(colour, 16, coverage));
        }
}

static uint64_t grain(uint64_t base, uint64_t *state) {
    uint64_t v = base + next(state) % 17;
    return v < 8 ? 0 : v > 263 ? 255 : v - 8;
}

static void noisy(uint8_t *frame) {
    uint64_t state = 0x5eed0003;
    for (uint64_t y = 0; y < HEIGHT; y++)
        for (uint64_t x = 0; x < WIDTH; x++) {
            uint64_t blue = grain((x + y) * 255 / 1498, &state);
            uint64_t green = grain(y * 255 / 539, &state);
            uint64_t red = grain(x * 255 / 959, &state);
            frame = put_pixel(frame, blue, green, red);
        }
}

static uint64_t fnv(const uint8_t *data, size_t n) {
    uint64_t hash = 0xcbf29ce484222325u;
    for (size_t i = 0; i < n; i++)
        hash = (hash ^ data[i]) * 0x100000001b3u;
    return hash;
}

// One pass over the frame, a level 1 raw stream per chunk: a new deflate
// state per chunk, or one state reset per chunk.
static size_t pass(const uint8_t *frame, size_t chunk, int reuse, uint8_t *packed, size_t room) {
    size_t size = 0;
    z_stream s = {0};
    if (reuse && deflateInit2(&s, 1, Z_DEFLATED, -15, 8, Z_DEFAULT_STRATEGY) != Z_OK)
        exit(4);
    for (size_t at = 0; at < BYTES; at += chunk) {
        if (reuse ? deflateReset(&s) != Z_OK
                  : deflateInit2(&s, 1, Z_DEFLATED, -15, 8, Z_DEFAULT_STRATEGY) != Z_OK)
            exit(4);
        s.next_in = (Bytef *)(frame + at);
        s.avail_in = (uInt)(BYTES - at < chunk ? BYTES - at : chunk);
        s.next_out = packed;
        s.avail_out = (uInt)room;
        if (deflate(&s, Z_FINISH) != Z_STREAM_END)
            exit(4);
        size += s.total_out;
        if (!reuse)
            deflateEnd(&s);
    }
    if (reuse)
        deflateEnd(&s);
    return size;
}

static int compare(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static uint64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}

// A sixth argument "check" inflates the raw streams on stdin, one per chunk,
// and requires the named frame.
int main(int argc, char **argv) {
    if (argc < 6)
        return 2;
    uint8_t *frame = malloc(BYTES);
    if (strcmp(argv[1], "screen") == 0)
        screen(frame);
    else if (strcmp(argv[1], "noisy") == 0)
        noisy(frame);
    else
        return 2;
    size_t chunk = strtoull(argv[2], 0, 10);
    if (chunk == 0)
        chunk = BYTES;
    size_t warm = strtoull(argv[3], 0, 10), repetitions = strtoull(argv[4], 0, 10);
    int reuse = strcmp(argv[5], "reuse") == 0;
    if (!reuse && strcmp(argv[5], "fresh") != 0)
        return 2;
    size_t room = deflateBound(0, BYTES) + 65536;
    uint8_t *packed = malloc(room);
    if (argc > 6 && strcmp(argv[6], "check") == 0) {
        size_t all = 4 * (size_t)BYTES;
        uint8_t *wire = malloc(all), *plain = malloc(chunk + 1);
        size_t n = fread(wire, 1, all, stdin), used = 0;
        z_stream s = {0};
        if (inflateInit2(&s, -15) != Z_OK)
            return 4;
        for (size_t at = 0; at < BYTES; at += chunk) {
            size_t want = BYTES - at < chunk ? BYTES - at : chunk;
            if (inflateReset(&s) != Z_OK)
                return 4;
            s.next_in = wire + used;
            s.avail_in = (uInt)(n - used);
            s.next_out = plain;
            s.avail_out = (uInt)(chunk + 1);
            if (inflate(&s, Z_FINISH) != Z_STREAM_END || s.total_out != want ||
                memcmp(plain, frame + at, want) != 0)
                return 1;
            used += s.total_in;
        }
        if (used != n)
            return 1;
        printf("%s chunk=%zu inflates to its input from %zu bytes\n", argv[1], chunk, n);
        return 0;
    }
    size_t size = pass(frame, chunk, reuse, packed, room);
    for (size_t i = 0; i < warm; i++)
        if (pass(frame, chunk, reuse, packed, room) != size)
            return 3;
    uint64_t *samples = malloc(repetitions * sizeof *samples);
    for (size_t i = 0; i < repetitions; i++) {
        uint64_t start = now();
        size_t got = pass(frame, chunk, reuse, packed, room);
        samples[i] = now() - start;
        if (got != size)
            return 3;
    }
    qsort(samples, repetitions, sizeof *samples, compare);
    uint64_t median = samples[repetitions / 2];
    size_t calls = (BYTES + chunk - 1) / chunk;
    printf("%s %s input_bytes=%d input_fnv=%llu chunk=%zu output_bytes=%zu median_ns=%llu "
           "min_ns=%llu kb_per_s=%llu calls=%zu ns_per_call=%llu zlib=%s\n", argv[1], argv[5],
           BYTES, (unsigned long long)fnv(frame, BYTES), chunk, size, (unsigned long long)median,
           (unsigned long long)samples[0], (unsigned long long)(BYTES * 1000000ull / median),
           calls, (unsigned long long)(median / calls), zlibVersion());
    return 0;
}
