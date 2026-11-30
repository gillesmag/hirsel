/* The same bounded value renderer runs in the native runtime, the reference
 * evaluator and the freestanding compute runtime. The compiler supplies a
 * read-only Show program with target-specific offsets and pointer width. */
#include <stdint.h>
#include <stddef.h>

#define HIRSEL_ABORT_BYTES 256
// The Result projection consumes the first level, before the five visible levels.
#define HIRSEL_ABORT_DEPTH 6

struct AbortOutput {
    unsigned char *data;
    unsigned size;
    unsigned cut;
};

struct AbortMemory {
    void *context;
    void (*read)(void *, uint64_t, unsigned char *, unsigned);
};

static uint64_t abort_word(const unsigned char *p, unsigned n) {
    uint64_t word = 0;
    for (unsigned i = 0; i < n; ++i) word |= (uint64_t)p[i] << (8*i);
    return word;
}

static uint64_t abort_load(struct AbortMemory mem, uint64_t addr, unsigned n) {
    unsigned char data[8];
    mem.read(mem.context, addr, data, n);
    return abort_word(data, n);
}

static void abort_write(struct AbortOutput *out, const unsigned char *p, unsigned n) {
    if (out->cut) return;
    if (n > HIRSEL_ABORT_BYTES - out->size) {
        out->cut = 1;
        return;
    }
    for (unsigned i = 0; i < n; ++i) out->data[out->size++] = p[i];
}

#define ABORT_LITERAL(out, s) abort_write(out, (const unsigned char *)(s), sizeof(s) - 1)

static void abort_text(struct AbortOutput *out, const unsigned char **p) {
    unsigned n = (unsigned)abort_word(*p, 4);
    *p += 4;
    // Source identifiers are valid UTF-8. Write one character at a time so a
    // long name and a long string both retain a valid prefix at the byte cap.
    for (unsigned i = 0; i < n && !out->cut;) {
        unsigned char lead = (*p)[i];
        unsigned width = lead < 0x80 ? 1 : lead < 0xe0 ? 2 : lead < 0xf0 ? 3 : 4;
        abort_write(out, *p + i, width);
        i += width;
    }
    *p += n;
}

static void abort_digits(struct AbortOutput *out, uint64_t word, unsigned base) {
    static const unsigned char digits[] = "0123456789abcdef";
    unsigned char data[20];
    unsigned start = sizeof(data);
    do {
        data[--start] = digits[word % base];
        word /= base;
    } while (word);
    abort_write(out, data + start, sizeof(data) - start);
}

static unsigned abort_utf8(unsigned char out[4], unsigned c) {
    if (c < 0x80) { out[0] = (unsigned char)c; return 1; }
    unsigned n = c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
    for (unsigned i = n - 1; i > 0; --i) {
        out[i] = 0x80 | (c & 0x3f);
        c >>= 6;
    }
    out[0] = (unsigned char)((0xffu << (8 - n)) | c);
    return n;
}

static void abort_char(struct AbortOutput *out, unsigned c, unsigned char quote) {
    if (c > 0x10ffff || (c >= 0xd800 && c <= 0xdfff)) c = 0xfffd;
    switch (c) {
        case '\\': ABORT_LITERAL(out, "\\\\"); return;
        case '\n': ABORT_LITERAL(out, "\\n"); return;
        case '\r': ABORT_LITERAL(out, "\\r"); return;
        case '\t': ABORT_LITERAL(out, "\\t"); return;
        case 0: ABORT_LITERAL(out, "\\0"); return;
    }
    if (c == quote) {
        unsigned char escaped[] = {'\\', quote};
        abort_write(out, escaped, 2);
    } else if (c < 0x20 || (c >= 0x7f && c < 0xa0)) {
        ABORT_LITERAL(out, "\\u{");
        abort_digits(out, c, 16);
        ABORT_LITERAL(out, "}");
    } else {
        unsigned char bytes[4];
        unsigned n = abort_utf8(bytes, c);
        abort_write(out, bytes, n);
    }
}

static void abort_string(struct AbortOutput *out, struct AbortMemory mem,
                         uint64_t data, uint64_t n) {
    ABORT_LITERAL(out, "\"");
    for (uint64_t i = 0; i < n && !out->cut;) {
        unsigned c = (unsigned)abort_load(mem, data + i++, 1);
        if (c >= 0x80) {
            unsigned remaining = c < 0xc2 || c >= 0xf5 ? 0 : c < 0xe0 ? 1 : c < 0xf0 ? 2 : 3;
            if (!remaining || remaining > n - i) {
                c = 0xfffd;
            } else {
                c &= 0x7f >> (remaining + 1);
                while (remaining--) {
                    unsigned next = (unsigned)abort_load(mem, data + i, 1);
                    if ((next & 0xc0) != 0x80) { c = 0xfffd; break; }
                    ++i;
                    c = (c << 6) | (next & 0x3f);
                }
            }
        }
        abort_char(out, c, '"');
    }
    ABORT_LITERAL(out, "\"");
}

/* Node opcodes and serialized fields are defined by Show::abort_program. */
static void abort_value(struct AbortOutput *out, struct AbortMemory mem,
                        const unsigned char *program, unsigned node, uint64_t addr,
                        unsigned depth);

static void abort_parts(struct AbortOutput *out, struct AbortMemory mem,
                        const unsigned char *program, const unsigned char *p,
                        uint64_t addr, unsigned depth) {
    unsigned n = (unsigned)abort_word(p, 4);
    p += 4;
    ABORT_LITERAL(out, "(");
    for (unsigned i = 0; i < n && !out->cut; ++i) {
        if (i) ABORT_LITERAL(out, ", ");
        unsigned node = (unsigned)abort_word(p, 4);
        uint64_t offset = abort_word(p + 4, 8);
        p += 12;
        if (abort_word(p, 4)) {
            abort_text(out, &p);
            ABORT_LITERAL(out, ": ");
        } else {
            p += 4;
        }
        abort_value(out, mem, program, node, addr + offset, depth + 1);
    }
    ABORT_LITERAL(out, ")");
}

static void abort_value(struct AbortOutput *out, struct AbortMemory mem,
                        const unsigned char *program, unsigned node, uint64_t addr,
                        unsigned depth) {
    if (out->cut) return;
    if (depth == HIRSEL_ABORT_DEPTH) {
        ABORT_LITERAL(out, "...");
        return;
    }
    const unsigned char *p = program + abort_word(program + 16 + 4*(size_t)node, 4);
    unsigned kind = *p++;
    switch (kind) {
        case 0:
            abort_text(out, &p);
            break;
        case 1: {
            unsigned width = p[0], format = p[1];
            uint64_t value = abort_load(mem, addr, width);
            if (format == 0) abort_digits(out, value, 10);
            if (format == 1) {
                if ((value >> (8*width - 1)) != 0) {
                    ABORT_LITERAL(out, "-");
                    value = width == 8 ? -value : ((uint64_t)1 << (8*width)) - value;
                }
                abort_digits(out, value, 10);
            }
            if (format == 2) {
                if (value) ABORT_LITERAL(out, "true");
                else ABORT_LITERAL(out, "false");
            }
            if (format == 3) {
                ABORT_LITERAL(out, "'");
                abort_char(out, (unsigned)value, '\'');
                ABORT_LITERAL(out, "'");
            }
            if (format == 4) {
                uint64_t exponent = width == 4 ? 0x7f800000 : 0x7ff0000000000000ull;
                uint64_t fraction = width == 4 ? 0x007fffff : 0x000fffffffffffffull;
                if ((value & exponent) == exponent) {
                    if (value & fraction) ABORT_LITERAL(out, "NaN");
                    else if (value >> (8*width - 1)) ABORT_LITERAL(out, "-inf");
                    else ABORT_LITERAL(out, "inf");
                } else {
                    if (width == 4) ABORT_LITERAL(out, "f32(0x");
                    else ABORT_LITERAL(out, "f64(0x");
                    abort_digits(out, value, 16);
                    ABORT_LITERAL(out, ")");
                }
            }
            break;
        }
        case 2: {
            uint64_t n = abort_load(mem, addr + 8, 8);
            abort_string(out, mem, n ? abort_load(mem, addr, program[4]) : 0, n);
            break;
        }
        case 3:
        case 4: {
            unsigned element = (unsigned)abort_word(p, 4);
            uint64_t stride = abort_word(p + 4, 8);
            uint64_t n = kind == 3 ? abort_load(mem, addr + 8, 8) : abort_word(p + 12, 8);
            uint64_t data = kind == 3 && n ? abort_load(mem, addr, program[4]) : addr;
            ABORT_LITERAL(out, "[");
            for (uint64_t i = 0; i < n && !out->cut; ++i) {
                if (i) ABORT_LITERAL(out, ", ");
                abort_value(out, mem, program, element, data + i*stride, depth + 1);
            }
            ABORT_LITERAL(out, "]");
            break;
        }
        case 5:
            abort_value(out, mem, program, (unsigned)abort_word(p, 4),
                        abort_load(mem, addr, program[4]), depth + 1);
            break;
        case 6:
            abort_text(out, &p);
            abort_parts(out, mem, program, p, addr, depth);
            break;
        case 7: {
            unsigned width = *p++, which = 0;
            if (width) {
                uint64_t word = abort_load(mem, addr + abort_word(p, 8), width);
                p += 8;
                if (*p++) {
                    uint64_t index = word - abort_word(p + 12, 8);
                    if (width < 8) index &= ((uint64_t)1 << (8*width)) - 1;
                    unsigned first = (unsigned)abort_word(p + 4, 4);
                    unsigned last = (unsigned)abort_word(p + 8, 4);
                    which = index <= last - first ? first + (unsigned)index : (unsigned)abort_word(p, 4);
                    p += 20;
                } else {
                    which = (unsigned)word;
                }
            }
            p = program + abort_word(p + 4*(size_t)which, 4);
            abort_text(out, &p);
            if (*p == 1) abort_parts(out, mem, program, p + 1, addr, depth);
            if (*p == 2) abort_value(out, mem, program, (unsigned)abort_word(p + 1, 4),
                                     addr + abort_word(p + 5, 8), depth + 1);
            break;
        }
    }
}

#ifdef HIRSEL_ABORT_FREESTANDING
static
#endif
unsigned hirsel_abort_render(unsigned char *bytes, const unsigned char *program,
                            uint64_t value, void *context,
                            void (*read)(void *, uint64_t, unsigned char *, unsigned)) {
    struct AbortOutput out = {.data = bytes};
    struct AbortMemory mem = {context, read};
    abort_value(&out, mem, program, (unsigned)abort_word(program, 4),
                value + abort_word(program + 8, 8), 0);
    if (out.cut) {
        while (out.size > HIRSEL_ABORT_BYTES - 3) {
            do --out.size; while ((bytes[out.size] & 0xc0) == 0x80);
        }
        out.cut = 0;
        ABORT_LITERAL(&out, "...");
    }
    return out.size;
}
