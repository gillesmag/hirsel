// Checked writer record/plain and locator step/seal operations.
#pragma once
uint32_t hirsel_rt_seal_builder(addr dest, addr source, word root_at, word used,
                                word width, word entry, word previous, word site) {
    if (invocation.status) return 1;
    addr block = (addr)load(source, 4);
    word cap_len = load(source + 8, 8);
    if ((width != 2 && width != 4 && width != 8) || !block || cap_len < 16 ||
        used > cap_len - 16 || root_at > used || used > UINT64_MAX - 7) {
        cause(1, site);
        return 1;
    }
    word retained = (used + 7) & ~(word)7;
    store(source, 0, 4);
    store(source + 8, 0, 8);
    store(source + 16, 0, 8);
    store(dest, block + 16, 8);
    store(dest + 8, used, 8);
    store(dest + 16, root_at, 8);
    store(dest + 24, width, 8);
    store(dest + 32, block, 8);
    store(dest + 40, entry, 8);
    store(dest + 48, previous, 8);
    store(dest + 56, retained, 8);
    return 0;
}

uint32_t hirsel_rt_freeze_span(addr dest, addr source, word site) {
    if (invocation.status) return 1;
    addr block = (addr)load(source, 4);
    word len = load(source + 8, 8);
    if (!block || len < 24) {
        cause(1, site);
        return 1;
    }
    store(source, 0, 4);
    store(source + 8, 0, 8);
    store(source + 16, 0, 8);
    store(dest, block + 16, 8);
    store(dest + 8, len - 16, 8);
    store(dest + 16, 0, 8);
    store(dest + 24, 8, 8);
    return 0;
}

uint32_t hirsel_rt_locator_step(addr dest, addr source, addr cursor_ptr, addr plan, word site) {
    if (invocation.status) return 1;
    addr data = (addr)load(source, 4);
    word len = load(source + 8, 8), at = load(source + 16, 8), w = load(source + 24, 8);
    if (!fits(data, len) || at > len || (w != 2 && w != 4 && w != 8) || 2 * w > len - at)
        goto bounds;
    word bytes = load(data + at + w, w);
    word first = at + 2 * w;
    word cur = load(cursor_ptr, 8);
    if (bytes > len - first || cur >= bytes) goto bounds;
    word end = first + bytes;
    word start = first + cur;
    word next = start;
    addr table = plan + 8;
    word node = load(table + (w == 2 ? 0 : w == 4 ? 8 : 16), 8);
    if (!writer_skip(table, node, w, data, &next, end)) goto bounds;
    store(cursor_ptr, next - first, 8);
    if (!load(plan + 1, 1)) {
        data += start;
        len = next - start;
        at = 0;
    } else {
        at = start;
    }
    store(dest, data, 8);
    store(dest + 8, len, 8);
    store(dest + 16, at, 8);
    store(dest + 24, w, 8);
    return 0;
bounds:
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_seq_index_element(addr dest, addr source, word index, addr plan, word site) {
    if (invocation.status) return 1;
    addr sdata = (addr)load(source, 4);
    word slen = load(source + 8, 8), sat = load(source + 16, 8), sw = load(source + 24, 8);
    addr odata = (addr)load(source + 32, 4);
    word olen = load(source + 40, 8), oat = load(source + 48, 8), ow = load(source + 56, 8);
    if (!fits(sdata, slen) || !fits(odata, olen) ||
        (sw != 2 && sw != 4 && sw != 8) || (ow != 2 && ow != 4 && ow != 8) ||
        sat > slen || 2 * sw > slen - sat || oat > olen || ow > olen - oat)
        goto bounds;
    word count = load(odata + oat, ow);
    if (index >= count || index > (olen - oat - ow) / 8) goto bounds;
    word off = load(odata + oat + ow + index * 8, 8);
    word bytes = load(sdata + sat + sw, sw);
    word first = sat + 2 * sw;
    if (bytes > slen - first || off >= bytes) goto bounds;
    word end = first + bytes;
    word start = first + off;
    word next = start;
    addr table = plan + 8;
    word node = load(table + (sw == 2 ? 0 : sw == 4 ? 8 : 16), 8);
    if (!writer_skip(table, node, sw, sdata, &next, end)) goto bounds;
    if (!load(plan + 1, 1)) {
        sdata += start;
        slen = next - start;
        sat = 0;
    } else {
        sat = start;
    }
    store(dest, sdata, 8);
    store(dest + 8, slen, 8);
    store(dest + 16, sat, 8);
    store(dest + 24, sw, 8);
    return 0;
bounds:
    cause(1, site);
    return 1;
}

static word expected_record_cursor(word rec_plan, word field) {
    word is_var = rec_plan & 255;
    word c = (rec_plan >> 16) & 0xffffff;
    return is_var ? (((word)1 << 63) | (c << 32) | field) : field;
}

static int valid_scalar_bits(word code, word bits, unsigned *size) {
    if (code == 0) { *size = 1; return bits <= 1; }
    if (code == 3) { *size = 4; return bits <= 0x10ffff && !(bits >= 0xd800 && bits <= 0xdfff); }
    if (code == 1 || code == 2 || code == 4 || code == 8) { *size = (unsigned)code; return 1; }
    return 0;
}

// The arrays and variant cases being encoded. An array resumes at its next
// element; a case pads to its packed size. Both continue at `after` with the
// enclosing `src`. A case's `count` is its packed size from `start`. No
// encoding calls out, so one stack serves every encoding.
static struct {
    word array, after, body, index, count, off, stride;
    addr src, start;
} writer_plain_stack[WRITER_TABLE_DEPTH];

static int writer_encode_plain(addr table, word pc, addr src, addr *dst) {
    unsigned depth = 0;
    for (;;) {
        word op = load(table + pc * 8, 8);
        if (op == 0) {
            if (!depth) return 1;
            unsigned top = depth - 1;
            if (writer_plain_stack[top].array) {
                word i = writer_plain_stack[top].index + 1;
                if (i < writer_plain_stack[top].count) {
                    writer_plain_stack[top].index = i;
                    src = writer_plain_stack[top].src +
                          (addr)(writer_plain_stack[top].off + i * writer_plain_stack[top].stride);
                    pc = writer_plain_stack[top].body;
                    continue;
                }
            } else {
                addr end = writer_plain_stack[top].start + (addr)writer_plain_stack[top].count;
                if (*dst > end) return 0;
                while (*dst < end) {
                    store(*dst, 0, 1);
                    *dst += 1;
                }
            }
            src = writer_plain_stack[top].src;
            pc = writer_plain_stack[top].after;
            depth = top;
        } else if (op == 1) {
            word code = load(table + (pc + 1) * 8, 8);
            word off = load(table + (pc + 2) * 8, 8);
            unsigned sz = 0;
            word bits;
            if (!valid_scalar_bits(code, 0, &sz)) return 0;
            bits = load(src + (addr)off, sz);
            if (!valid_scalar_bits(code, bits, &sz)) return 0;
            store(*dst, bits, sz);
            *dst += sz;
            pc += 3;
        } else if (op == 2) {
            word count = load(table + (pc + 1) * 8, 8);
            word off = load(table + (pc + 2) * 8, 8);
            word stride = load(table + (pc + 3) * 8, 8);
            word body_words = load(table + (pc + 4) * 8, 8);
            word body_pc = pc + 5;
            pc = body_pc + body_words;
            if (!count) continue;
            if (depth == WRITER_TABLE_DEPTH) return 0;
            writer_plain_stack[depth].array = 1;
            writer_plain_stack[depth].after = pc;
            writer_plain_stack[depth].body = body_pc;
            writer_plain_stack[depth].index = 0;
            writer_plain_stack[depth].count = count;
            writer_plain_stack[depth].off = off;
            writer_plain_stack[depth].stride = stride;
            writer_plain_stack[depth].src = src;
            ++depth;
            src += (addr)off;
            pc = body_pc;
        } else if (op == 3) {
            word packed = load(table + (pc + 1) * 8, 8);
            word off = load(table + (pc + 2) * 8, 8);
            word tag_off = load(table + (pc + 3) * 8, 8);
            word tag_w = load(table + (pc + 4) * 8, 8);
            word enc = load(table + (pc + 5) * 8, 8);
            word dataful = load(table + (pc + 6) * 8, 8);
            word first = load(table + (pc + 7) * 8, 8);
            word last = load(table + (pc + 8) * 8, 8);
            word nstart = load(table + (pc + 9) * 8, 8);
            word ncases = load(table + (pc + 10) * 8, 8);
            if (tag_w != 1 && tag_w != 2 && tag_w != 4 && tag_w != 8) return 0;
            addr base = src + (addr)off;
            word raw = load(base + (addr)tag_off, (unsigned)tag_w);
            word c;
            if (enc == 0) {
                c = raw;
            } else {
                word mask = tag_w == 8 ? UINT64_MAX : (((word)1 << (8 * tag_w)) - 1);
                word d = (raw - nstart) & mask;
                word span = (last - first) + 1;
                c = d < span ? (first + d) : dataful;
            }
            if (c >= ncases) return 0;
            word lens_pc = pc + 11;
            word body_pc = lens_pc + ncases;
            word chosen_pc = 0;
            for (word i = 0; i < ncases; ++i) {
                word blen = load(table + (lens_pc + i) * 8, 8);
                if (i == c) chosen_pc = body_pc;
                body_pc += blen;
            }
            if (depth == WRITER_TABLE_DEPTH) return 0;
            writer_plain_stack[depth].array = 0;
            writer_plain_stack[depth].after = body_pc;
            writer_plain_stack[depth].count = packed;
            writer_plain_stack[depth].src = src;
            writer_plain_stack[depth].start = *dst;
            ++depth;
            store(*dst, c, 8);
            *dst += 8;
            src = base;
            pc = chosen_pc;
        } else {
            return 0;
        }
    }
}

static int writer_run_value_table(addr frame, addr root, addr source, addr table) {
    word kind = load(table, 8);
    word width = load(root + 8, 8);
    word used = load(root + 24, 8), cap = load(root + 16, 8);
    addr data = (addr)load(root, 8);
    word max_w = UINT64_MAX >> (64 - 8 * width);
    if (width != 2 && width != 4 && width != 8) return 2;
    if (kind == 0) {
        word packed = load(table + 8, 8);
        if (used > cap || packed > cap - used) { store(root + 40, 1, 8); return 1; }
        store(root + 24, used + packed, 8);
        addr dst = data + (addr)used;
        if (!writer_encode_plain(table, 2, source, &dst) || dst != data + (addr)(used + packed)) {
            store(root + 40, 2, 8);
            return 2;
        }
        return 0;
    } else if (kind == 1) {
        addr sdata = (addr)load(source, 4);
        word slen = load(source + 8, 8);
        if (slen > max_w || width > UINT64_MAX - slen) { store(root + 40, 1, 8); return 1; }
        word total = width + slen;
        if (used > cap || total > cap - used) { store(root + 40, 1, 8); return 1; }
        store(root + 24, used + total, 8);
        if (slen && (!fits(sdata, slen) || !valid_utf8((const uint8_t *)(uintptr_t)sdata, slen))) {
            store(root + 40, 2, 8);
            return 2;
        }
        store(data + (addr)used, slen, (unsigned)width);
        if (slen) __builtin_memcpy((void *)(uintptr_t)(data + (addr)(used + width)),
                                   (const void *)(uintptr_t)sdata, slen);
        return 0;
    } else if (kind == 2) {
        word pstride = load(table + 8, 8), nstride = load(table + 16, 8);
        addr sdata = (addr)load(source, 4);
        word count = load(source + 8, 8);
        if (count > max_w || (pstride && count > (UINT64_MAX - width) / pstride)) {
            store(root + 40, 1, 8);
            return 1;
        }
        word total = width + count * pstride;
        if (used > cap || total > cap - used) { store(root + 40, 1, 8); return 1; }
        store(root + 24, used + total, 8);
        store(data + (addr)used, count, (unsigned)width);
        addr dst = data + (addr)(used + width);
        for (word i = 0; i < count; ++i) {
            if (!writer_encode_plain(table, 3, sdata + (addr)(i * nstride), &dst)) {
                store(root + 40, 2, 8);
                return 2;
            }
        }
        if (dst != data + (addr)(used + total)) { store(root + 40, 2, 8); return 2; }
        return 0;
    }
    store(root + 40, 2, 8);
    return 2;
}

uint32_t hirsel_rt_writer_case(addr frame, addr fit, word plan, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    word tag_w = (plan >> 8) & 255, c = (plan >> 16) & 0xffffff;
    if (failure == 1) { store(fit, 0, 1); return 0; }
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        load(frame + 24, 8) != 0 || load(frame + 8, 8) != load(root + 24, 8) ||
        (tag_w != 1 && tag_w != 2 && tag_w != 4)) goto bounds;
    word used = load(root + 24, 8), cap = load(root + 16, 8);
    if (used > cap || tag_w > cap - used) {
        store(root + 40, 1, 8);
        store(fit, 0, 1);
        return 0;
    }
    store(root + 24, used + tag_w, 8);
    store((addr)load(root, 8) + (addr)used, c, (unsigned)tag_w);
    store(frame + 24, ((word)1 << 63) | (c << 32), 8);
    store(fit, 1, 1);
    return 0;
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_begin_field(addr parent, addr scratch, addr fit,
                                      word rec_plan, word field, word cb_plan, word site) {
    AppendFrame *child = (AppendFrame *)(uintptr_t)scratch;
    addr root = (addr)load(parent, 8);
    word failure = load(root + 40, 8);
    word start = load(root + 24, 8), capacity = load(root + 16, 8);
    word width = load(root + 8, 8), header = (cb_plan & 255) * width;
    if (failure == 1) goto overflow;
    if (failure || load(root + 32, 8) != parent || load(parent + 48, 8) ||
        load(parent + 24, 8) != expected_record_cursor(rec_plan, field) ||
        (width != 2 && width != 4 && width != 8)) {
        store(root + 40, 2, 8);
        cause(1, site);
        return 2;
    }
    if (start > capacity || header > capacity - start) goto overflow;
    *child = (AppendFrame){.root=root, .start=start, .first=start+header, .end=start+header,
                           .parent=parent, .fit=fit};
    store(root + 24, start + header, 8);
    store(root + 32, scratch, 8);
    if (!take_steps(1, site)) {
        store(root + 32, 0, 8);
        store(root + 40, 2, 8);
        return 2;
    }
    return 1;
overflow:
    store(root + 40, 1, 8);
    store(fit, 0, 1);
    return 0;
}

uint32_t hirsel_rt_writer_receive_field(addr scratch, word rec_plan, word field,
                                        word cb_plan, word site) {
    const AppendFrame *child = (const AppendFrame *)(uintptr_t)scratch;
    addr root = (addr)child->root, parent = child->parent;
    word failure = load(root + 40, 8);
    if (invocation.failed) {
        if (!failure) store(root + 40, 2, 8);
        store(root + 32, 0, 8);
        return 1;
    }
    unsigned tag = child->result[(cb_plan >> 8) & 255];
    if (failure == 1 || (tag == 1 && !failure)) goto overflow;
    addr receipt = (addr)(uintptr_t)child->result + (addr)(cb_plan >> 16);
    word cur = load(parent + 24, 8);
    if (failure || tag || child->finished != 1 || load(root + 32, 8) ||
        load(parent + 48, 8) || cur != expected_record_cursor(rec_plan, field) ||
        load(receipt, 8) != load(root + 48, 8) || load(receipt + 8, 8) != child->start) {
        store(root + 32, 0, 8);
        store(root + 40, 2, 8);
        cause(1, site);
        return 1;
    }
    store(parent + 24, cur + 1, 8);
    store(root + 32, parent, 8);
    store(child->fit, 1, 1);
    return 0;
overflow:
    store(root + 32, 0, 8);
    store(root + 40, 1, 8);
    store(child->fit, 0, 1);
    return 0;
}

uint32_t hirsel_rt_writer_field_scalar(addr frame, addr source, addr fit,
                                       word rec_plan, word field, word code, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    unsigned sz = 0;
    if (failure == 1) { store(fit, 0, 1); return 0; }
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        load(frame + 24, 8) != expected_record_cursor(rec_plan, field) ||
        !valid_scalar_bits(code, 0, &sz)) goto bounds;
    word used = load(root + 24, 8), cap = load(root + 16, 8);
    if (used > cap || sz > cap - used) {
        store(root + 40, 1, 8);
        store(fit, 0, 1);
        return 0;
    }
    word bits = load(source, sz);
    if (!valid_scalar_bits(code, bits, &sz)) goto bounds;
    store(root + 24, used + sz, 8);
    store((addr)load(root, 8) + (addr)used, bits, sz);
    store(frame + 24, load(frame + 24, 8) + 1, 8);
    store(fit, 1, 1);
    return 0;
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_field_value(addr frame, addr source, addr fit,
                                      word rec_plan, word field, addr table, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    if (failure == 1) { store(fit, 0, 1); return 0; }
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        load(frame + 24, 8) != expected_record_cursor(rec_plan, field)) goto bounds;
    int r = writer_run_value_table(frame, root, source, table);
    if (r == 0) {
        store(frame + 24, load(frame + 24, 8) + 1, 8);
        store(fit, 1, 1);
        return 0;
    }
    if (r == 1) { store(fit, 0, 1); return 0; }
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_emit_plain(addr frame, addr source, addr fit, addr id, addr offset,
                                     addr table, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    if (failure == 1) { store(fit, 0, 1); store(id, 0, 8); store(offset, 0, 8); return 0; }
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        load(frame + 8, 8) != load(root + 24, 8)) goto bounds;
    int r = writer_run_value_table(frame, root, source, table);
    if (r == 0) {
        store(frame + 48, 1, 8);
        store(root + 32, 0, 8);
        store(fit, 1, 1);
        store(id, load(root + 48, 8), 8);
        store(offset, load(frame + 8, 8), 8);
        return 0;
    }
    if (r == 1) { store(fit, 0, 1); store(id, 0, 8); store(offset, 0, 8); return 0; }
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}

uint32_t hirsel_rt_writer_finish_record(addr frame, addr fit, addr id, addr offset,
                                        word rec_plan, word site) {
    addr root = (addr)load(frame, 8);
    word failure = load(root + 40, 8);
    word fields = rec_plan >> 40;
    if (failure == 1) { store(fit, 0, 1); store(id, 0, 8); store(offset, 0, 8); return 0; }
    if (failure || load(root + 32, 8) != frame || load(frame + 48, 8) ||
        load(frame + 24, 8) != expected_record_cursor(rec_plan, fields)) goto bounds;
    store(frame + 48, 1, 8);
    store(root + 32, 0, 8);
    store(fit, 1, 1);
    store(id, load(root + 48, 8), 8);
    store(offset, load(frame + 8, 8), 8);
    return 0;
bounds:
    store(root + 40, 2, 8);
    cause(1, site);
    return 1;
}
