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
    unsigned limit;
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
#ifdef HIRSEL_ABORT_READ
    // A runtime that makes no indirect call names its reader.
    (void)mem;
    HIRSEL_ABORT_READ(addr, data, n);
#else
    mem.read(mem.context, addr, data, n);
#endif
    return abort_word(data, n);
}

static void abort_write(struct AbortOutput *out, const unsigned char *p, unsigned n) {
    if (out->cut) return;
    if (n > out->limit - out->size) {
        out->cut = 1;
        return;
    }
    for (unsigned i = 0; i < n; ++i) out->data[out->size++] = p[i];
}

/* `"" s` admits only a string literal, whose sizeof is its length plus one. */
#define ABORT_LITERAL(out, s) abort_write(out, (const unsigned char *)("" s), sizeof("" s) - 1)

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

/* The bytes a `Text` locator at `addr` names: its blob's W-wide length
 * at the locator's offset, then the bytes. */
static uint64_t abort_located(struct AbortMemory mem, const unsigned char *program,
                              uint64_t addr, uint64_t *n) {
    uint64_t blob = abort_load(mem, addr, program[4]);
    uint64_t start = blob + abort_load(mem, addr + 8, 8);
    unsigned width = (unsigned)abort_load(mem, blob + 8, 8);
    *n = abort_load(mem, start, width);
    return start + width;
}

/* A cut output ends in `...` within its limit, on a character boundary. */
static void abort_close(struct AbortOutput *out) {
    if (!out->cut) return;
    while (out->size > out->limit - 3) {
        do --out->size; while ((out->data[out->size] & 0xc0) == 0x80);
    }
    out->cut = 0;
    ABORT_LITERAL(out, "...");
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
        case 8: {
            uint64_t n;
            uint64_t data = abort_located(mem, program, addr, &n);
            abort_string(out, mem, data, n);
            break;
        }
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
    struct AbortOutput out = {.data = bytes, .limit = HIRSEL_ABORT_BYTES};
    struct AbortMemory mem = {context, read};
    abort_value(&out, mem, program, (unsigned)abort_word(program, 4),
                value + abort_word(program + 8, 8), 0);
    abort_close(&out);
    return out.size;
}


#ifndef HIRSEL_ABORT_FREESTANDING
/* PROG-3 detail of a failed `assert(l OP r)`: both operands share one program.
 * Equality walks them in parallel to the first difference; ordering, `!=` and a
 * walk that finds none print both values. The two printed values share the
 * detail's byte bound evenly and each shows five levels. */
#define HIRSEL_ASSERT_WINDOW 32
#define HIRSEL_ASSERT_PATH 32

struct AssertStep {
    unsigned kind; /* 0 `.label`, 1 `.N`, 2 `[N]`, 3 `.Case` */
    const unsigned char *label;
    uint64_t index;
};

struct AssertFound {
    unsigned kind; /* 1 values, 2 byte run, 3 missing element */
    unsigned node;
    uint64_t left, right;
    /* byte run: data, lengths, first differing index; missing: the side holding it */
    uint64_t left_data, right_data, left_len, right_len, at;
    unsigned string;
    struct AssertStep path[HIRSEL_ASSERT_PATH];
    unsigned depth;
    /* the innermost sequence on the path whose lengths differ */
    unsigned lengths;
    unsigned lengths_depth;
    uint64_t lengths_left, lengths_right;
};

static const unsigned char *assert_node(const unsigned char *program, unsigned node) {
    return program + abort_word(program + 16 + 4*(size_t)node, 4);
}

static unsigned assert_case(struct AbortMemory mem, const unsigned char *p, uint64_t addr) {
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
        } else {
            which = (unsigned)word;
        }
    }
    return which;
}

static const unsigned char *assert_case_entry(const unsigned char *program,
                                              const unsigned char *p, unsigned which) {
    unsigned width = *p++;
    if (width) p += p[8] ? 29 : 9;
    return program + abort_word(p + 4*(size_t)which, 4);
}

static void assert_skip_text(const unsigned char **p) {
    *p += 4 + abort_word(*p, 4);
}

static unsigned assert_bytes(struct AbortMemory mem, struct AssertFound *found,
                             uint64_t a, uint64_t b, uint64_t an, uint64_t bn, unsigned string) {
    uint64_t n = an < bn ? an : bn, i = 0;
    while (i < n && abort_load(mem, a + i, 1) == abort_load(mem, b + i, 1)) ++i;
    if (i == n && an == bn) return 0;
    found->kind = 2;
    found->left_data = a;
    found->right_data = b;
    found->left_len = an;
    found->right_len = bn;
    found->at = i;
    found->string = string;
    if (an != bn) {
        found->lengths = 1;
        found->lengths_depth = found->depth;
        found->lengths_left = an;
        found->lengths_right = bn;
    }
    return 1;
}

static unsigned assert_walk(struct AbortMemory mem, const unsigned char *program, unsigned node,
                            uint64_t a, uint64_t b, struct AssertFound *found);

static unsigned assert_step(struct AbortMemory mem, const unsigned char *program, unsigned node,
                            uint64_t a, uint64_t b, struct AssertFound *found,
                            struct AssertStep step) {
    if (found->depth == HIRSEL_ASSERT_PATH) {
        /* Past the path bound the walk names this level and prints its values. */
        found->kind = 1;
        found->node = node;
        found->left = a;
        found->right = b;
        return 1;
    }
    found->path[found->depth++] = step;
    unsigned lengths = found->lengths;
    if (assert_walk(mem, program, node, a, b, found)) return 1;
    found->lengths = lengths;
    --found->depth;
    return 0;
}

static unsigned assert_parts(struct AbortMemory mem, const unsigned char *program,
                             const unsigned char *p, uint64_t a, uint64_t b,
                             struct AssertFound *found) {
    unsigned n = (unsigned)abort_word(p, 4);
    p += 4;
    for (unsigned i = 0; i < n; ++i) {
        unsigned node = (unsigned)abort_word(p, 4);
        uint64_t offset = abort_word(p + 4, 8);
        p += 12;
        struct AssertStep step = {.kind = 1, .index = i};
        if (abort_word(p, 4)) {
            step.kind = 0;
            step.label = p;
        }
        assert_skip_text(&p);
        if (n == 1 && step.kind == 1) {
            /* A single unlabelled payload is named by its case alone. */
            if (assert_walk(mem, program, node, a + offset, b + offset, found)) return 1;
        } else if (assert_step(mem, program, node, a + offset, b + offset, found, step)) {
            return 1;
        }
    }
    return 0;
}

static unsigned assert_walk(struct AbortMemory mem, const unsigned char *program, unsigned node,
                            uint64_t a, uint64_t b, struct AssertFound *found) {
    const unsigned char *p = assert_node(program, node);
    unsigned kind = *p++;
    switch (kind) {
        case 0:
            /* Fixed text (an opaque, secret or function) shows nothing to compare. */
            return 0;
        case 1: {
            unsigned width = p[0];
            if (abort_load(mem, a, width) == abort_load(mem, b, width)) return 0;
            break;
        }
        case 2: {
            uint64_t an = abort_load(mem, a + 8, 8), bn = abort_load(mem, b + 8, 8);
            return assert_bytes(mem, found, an ? abort_load(mem, a, program[4]) : 0,
                                bn ? abort_load(mem, b, program[4]) : 0, an, bn, 1);
        }
        case 3:
        case 4: {
            unsigned element = (unsigned)abort_word(p, 4);
            uint64_t stride = abort_word(p + 4, 8);
            uint64_t an = kind == 3 ? abort_load(mem, a + 8, 8) : abort_word(p + 12, 8);
            uint64_t bn = kind == 3 ? abort_load(mem, b + 8, 8) : an;
            uint64_t ad = kind == 3 ? (an ? abort_load(mem, a, program[4]) : 0) : a;
            uint64_t bd = kind == 3 ? (bn ? abort_load(mem, b, program[4]) : 0) : b;
            const unsigned char *e = assert_node(program, element);
            if (e[0] == 1 && e[1] == 1 && e[2] == 0)
                return assert_bytes(mem, found, ad, bd, an, bn, 0);
            uint64_t n = an < bn ? an : bn;
            unsigned depth = found->depth;
            for (uint64_t i = 0; i < n; ++i) {
                struct AssertStep step = {.kind = 2, .index = i};
                if (assert_step(mem, program, element, ad + i*stride, bd + i*stride, found, step)) {
                    if (an != bn && !found->lengths) {
                        found->lengths = 1;
                        found->lengths_depth = depth;
                        found->lengths_left = an;
                        found->lengths_right = bn;
                    }
                    return 1;
                }
            }
            if (an == bn) return 0;
            if (found->depth < HIRSEL_ASSERT_PATH)
                found->path[found->depth++] = (struct AssertStep){.kind = 2, .index = n};
            found->kind = 3;
            found->node = element;
            found->left = ad + n*stride;
            found->right = bd + n*stride;
            found->at = an > n; /* the side that holds the element */
            found->lengths = 1;
            found->lengths_depth = depth;
            found->lengths_left = an;
            found->lengths_right = bn;
            return 1;
        }
        case 8: {
            uint64_t an, bn;
            uint64_t ad = abort_located(mem, program, a, &an);
            uint64_t bd = abort_located(mem, program, b, &bn);
            return assert_bytes(mem, found, ad, bd, an, bn, 1);
        }
        case 5:
            return assert_walk(mem, program, (unsigned)abort_word(p, 4),
                               abort_load(mem, a, program[4]), abort_load(mem, b, program[4]), found);
        case 6:
            assert_skip_text(&p);
            return assert_parts(mem, program, p, a, b, found);
        case 7: {
            unsigned left = assert_case(mem, p, a), right = assert_case(mem, p, b);
            if (left != right) break;
            const unsigned char *c = assert_case_entry(program, p, left);
            const unsigned char *name = c;
            assert_skip_text(&c);
            if (*c != 1 || !abort_word(c + 1, 4)) return 0;
            struct AssertStep step = {.kind = 3, .label = name};
            if (found->depth == HIRSEL_ASSERT_PATH) break;
            found->path[found->depth++] = step;
            if (assert_parts(mem, program, c + 1, a, b, found)) return 1;
            --found->depth;
            return 0;
        }
    }
    found->kind = 1;
    found->node = node;
    found->left = a;
    found->right = b;
    return 1;
}

/* One printed value: at most `share` bytes and five visible levels. */
static void assert_value(struct AbortOutput *out, struct AbortMemory mem,
                         const unsigned char *program, unsigned node, uint64_t addr,
                         unsigned share) {
    unsigned limit = out->limit;
    if (out->size + share < limit) out->limit = out->size + share;
    abort_value(out, mem, program, node, addr, 1);
    abort_close(out);
    out->limit = limit;
}

static void assert_path(struct AbortOutput *out, const struct AssertFound *found, unsigned depth) {
    for (unsigned i = 0; i < depth && !out->cut; ++i) {
        const struct AssertStep *step = &found->path[i];
        if (step->kind == 2) {
            ABORT_LITERAL(out, "[");
            abort_digits(out, step->index, 10);
            ABORT_LITERAL(out, "]");
        } else {
            ABORT_LITERAL(out, ".");
            if (step->kind == 1) {
                abort_digits(out, step->index, 10);
            } else {
                const unsigned char *label = step->label;
                abort_text(out, &label);
            }
        }
    }
}

static void assert_byte(struct AbortOutput *out, unsigned c) {
    static const unsigned char digits[] = "0123456789abcdef";
    if (c == '\\') { ABORT_LITERAL(out, "\\\\"); return; }
    if (c == '"') { ABORT_LITERAL(out, "\\\""); return; }
    if (c >= 0x20 && c < 0x7f) {
        unsigned char b = (unsigned char)c;
        abort_write(out, &b, 1);
        return;
    }
    unsigned char escaped[] = {'\\', 'x', digits[c >> 4], digits[c & 15]};
    abort_write(out, escaped, 4);
}

/* The ±32-unit window of a byte run around `at`, `...` marking what it leaves out.
 * A string's window starts and ends on character boundaries. */
static void assert_window(struct AbortOutput *out, struct AbortMemory mem, uint64_t data,
                          uint64_t n, uint64_t at, unsigned string, unsigned share) {
    unsigned limit = out->limit;
    if (out->size + share < limit) out->limit = out->size + share;
    uint64_t start = at > HIRSEL_ASSERT_WINDOW ? at - HIRSEL_ASSERT_WINDOW : 0;
    uint64_t end = n - at > HIRSEL_ASSERT_WINDOW ? at + HIRSEL_ASSERT_WINDOW : n;
    if (string) {
        while (start < end && (abort_load(mem, data + start, 1) & 0xc0) == 0x80) ++start;
        while (end < n && end > start && (abort_load(mem, data + end, 1) & 0xc0) == 0x80) --end;
    }
    if (start) ABORT_LITERAL(out, "...");
    if (string) {
        abort_string(out, mem, data + start, end - start);
    } else {
        ABORT_LITERAL(out, "b\"");
        for (uint64_t i = start; i < end && !out->cut; ++i)
            assert_byte(out, (unsigned)abort_load(mem, data + i, 1));
        ABORT_LITERAL(out, "\"");
    }
    if (end < n) ABORT_LITERAL(out, "...");
    abort_close(out);
    out->limit = limit;
}

/* Each printed value's share of what is left after `size`, keeping room for
 * the separators and a lengths clause. */
static unsigned assert_share(const struct AbortOutput *out) {
    unsigned room = out->limit - out->size;
    return room > 64 ? (room - 48) / 2 : 8;
}

/* `op`: 0 `==`, 1 `!=`, 2 `<`, 3 `<=`, 4 `>`, 5 `>=`. Writes at most `limit` bytes. */
unsigned hirsel_assert_render(unsigned char *bytes, unsigned limit, const unsigned char *program,
                              uint64_t left, uint64_t right, unsigned op, void *context,
                              void (*read)(void *, uint64_t, unsigned char *, unsigned)) {
    struct AbortOutput out = {.data = bytes, .limit = limit};
    struct AbortMemory mem = {context, read};
    unsigned root = (unsigned)abort_word(program, 4);
    left += abort_word(program + 8, 8);
    right += abort_word(program + 8, 8);
    struct AssertFound found = {0};
    if (op != 0 || !assert_walk(mem, program, root, left, right, &found)) {
        ABORT_LITERAL(&out, "left = ");
        unsigned share = assert_share(&out);
        assert_value(&out, mem, program, root, left, share);
        ABORT_LITERAL(&out, ", right = ");
        assert_value(&out, mem, program, root, right, share);
        abort_close(&out);
        return out.size;
    }
    ABORT_LITERAL(&out, "differ");
    if (found.depth) ABORT_LITERAL(&out, " at ");
    assert_path(&out, &found, found.depth);
    if (found.kind == 2) {
        if (found.depth) ABORT_LITERAL(&out, " byte ");
        else ABORT_LITERAL(&out, " at byte ");
        abort_digits(&out, found.at, 10);
    }
    ABORT_LITERAL(&out, ": ");
    unsigned share = assert_share(&out);
    if (found.kind == 1) {
        assert_value(&out, mem, program, found.node, found.left, share);
        ABORT_LITERAL(&out, " vs ");
        assert_value(&out, mem, program, found.node, found.right, share);
    } else if (found.kind == 2) {
        assert_window(&out, mem, found.left_data, found.left_len, found.at, found.string, share);
        ABORT_LITERAL(&out, " vs ");
        assert_window(&out, mem, found.right_data, found.right_len, found.at, found.string, share);
    } else {
        if (found.at) assert_value(&out, mem, program, found.node, found.left, share);
        else ABORT_LITERAL(&out, "(missing)");
        ABORT_LITERAL(&out, " vs ");
        if (!found.at) assert_value(&out, mem, program, found.node, found.right, share);
        else ABORT_LITERAL(&out, "(missing)");
    }
    if (found.lengths) {
        ABORT_LITERAL(&out, "; lengths");
        if (found.lengths_depth) ABORT_LITERAL(&out, " at ");
        assert_path(&out, &found, found.lengths_depth);
        ABORT_LITERAL(&out, ": ");
        abort_digits(&out, found.lengths_left, 10);
        ABORT_LITERAL(&out, " vs ");
        abort_digits(&out, found.lengths_right, 10);
    }
    abort_close(&out);
    return out.size;
}
#endif
