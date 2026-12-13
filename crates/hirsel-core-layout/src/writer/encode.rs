use crate::{Body, Encoding, FieldTy, Layout, RecipeRow, Repr, Row, Scalar, Tag, TypeRef};

pub const KIND_PLAIN: u64 = 0;
pub const KIND_TEXT: u64 = 1;
pub const KIND_FIXED_SPAN: u64 = 2;

pub const OP_END: u64 = 0;
pub const OP_SCALAR: u64 = 1;
pub const OP_ARRAY: u64 = 2;
pub const OP_VARIANT: u64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordPlan {
    pub is_variant: bool,
    pub case: u64,
    pub tag_width: u64,
    pub fields: u64,
}

impl RecordPlan {
    pub fn encode(self) -> u64 {
        debug_assert!(self.case < (1 << 24));
        debug_assert!(self.fields < (1 << 24));
        u64::from(self.is_variant) | (self.tag_width << 8) | (self.case << 16) | (self.fields << 40)
    }

    pub fn decode(word: u64) -> Self {
        Self {
            is_variant: (word & 255) != 0,
            tag_width: (word >> 8) & 255,
            case: (word >> 16) & 0xFF_FFFF,
            fields: word >> 40,
        }
    }
}

pub fn record_plan(rows: &[Row], row: TypeRef, case: u32) -> Option<RecordPlan> {
    let shape = rows.get(row.index())?;
    if !matches!(shape.repr, Repr::Compact(_)) || shape.finalizer.is_some() {
        return None;
    }
    match &shape.body {
        Body::Record(fields) if case == 0 => Some(RecordPlan {
            is_variant: false,
            case: 0,
            tag_width: 0,
            fields: fields.len() as u64,
        }),
        Body::Variant(cases) => {
            let selected = cases.get(case as usize)?;
            let tag_width = if cases.len() <= 1 << 8 {
                1
            } else if cases.len() <= 1 << 16 {
                2
            } else {
                4
            };
            Some(RecordPlan {
                is_variant: true,
                case: u64::from(case),
                tag_width,
                fields: selected.fields.len() as u64,
            })
        }
        _ => None,
    }
}

fn byte_seq_row(rows: &[Row], row: TypeRef) -> bool {
    let Some(shape) = rows.get(row.index()) else {
        return false;
    };
    if !matches!(shape.repr, Repr::Own | Repr::Scoped) || shape.finalizer.is_some() {
        return false;
    }
    matches!(shape.fields(None), Some([f]) if matches!(&f.ty,
        FieldTy::Seq(e) if **e == FieldTy::Scalar(Scalar::U8)
    ) || matches!(&f.ty,
        FieldTy::View(v) if matches!(&**v, FieldTy::Seq(e) if **e == FieldTy::Scalar(Scalar::U8))
    ))
}

fn seq_element_of(rows: &[Row], row: TypeRef) -> Option<&FieldTy> {
    let shape = rows.get(row.index())?;
    if !matches!(shape.repr, Repr::Own | Repr::Scoped) || shape.finalizer.is_some() {
        return None;
    }
    let [field] = shape.fields(None)? else {
        return None;
    };
    match &field.ty {
        FieldTy::Seq(e) => Some(e.as_ref()),
        FieldTy::View(v) => match v.as_ref() {
            FieldTy::Seq(e) => Some(e.as_ref()),
            _ => None,
        },
        _ => None,
    }
}

fn emit_field(
    rows: &[Row],
    recipes: &[RecipeRow],
    field: &FieldTy,
    native_offset: u64,
    out: &mut Vec<u64>,
) -> Option<u64> {
    match field {
        FieldTy::Scalar(s) => {
            out.extend([OP_SCALAR, s.writer_leaf_code(), native_offset]);
            Some(s.size())
        }
        FieldTy::Array(elem, count) => {
            let (elem_native_stride, _, _) = crate::field_size(rows, recipes, elem);
            let mut body = Vec::new();
            let elem_packed = emit_field(rows, recipes, elem, 0, &mut body)?;
            body.push(OP_END);
            let total = elem_packed.checked_mul(*count)?;
            if *count != 0 && elem_packed != 0 {
                out.extend([
                    OP_ARRAY,
                    *count,
                    native_offset,
                    elem_native_stride,
                    body.len() as u64,
                ]);
                out.extend(body);
            }
            Some(total)
        }
        FieldTy::Inline(t) => {
            let shape = rows.get(t.index())?;
            if shape.repr != Repr::Own || shape.finalizer.is_some() {
                return None;
            }
            let recipe = recipes.get(t.index())?;
            let Layout::Fixed(layout) = &recipe.layout else {
                return None;
            };
            match &shape.body {
                Body::Record(fields) => {
                    let offsets = layout.offsets.first()?;
                    let mut total = 0u64;
                    for (f, &off) in fields.iter().zip(offsets) {
                        let sz =
                            emit_field(rows, recipes, &f.ty, native_offset.checked_add(off)?, out)?;
                        total = total.checked_add(sz)?;
                    }
                    Some(total)
                }
                Body::Variant(cases) => {
                    let packed_size = recipe.logical_size?;
                    let tag = layout.tag?;
                    let (enc_kind, dataful, first, last, niche_start) = match tag.encoding {
                        Encoding::Direct => (0u64, 0, 0, 0, 0),
                        Encoding::Niche {
                            dataful,
                            first,
                            last,
                            start,
                        } => (
                            1u64,
                            u64::from(dataful),
                            u64::from(first),
                            u64::from(last),
                            start,
                        ),
                    };
                    let mut case_bodies = Vec::with_capacity(cases.len());
                    for (ci, case) in cases.iter().enumerate() {
                        let offsets = layout.offsets.get(ci)?;
                        let mut body = Vec::new();
                        let mut case_packed = 8u64;
                        for (f, &off) in case.fields.iter().zip(offsets) {
                            let sz = emit_field(rows, recipes, &f.ty, off, &mut body)?;
                            case_packed = case_packed.checked_add(sz)?;
                        }
                        if case_packed > packed_size {
                            return None;
                        }
                        body.push(OP_END);
                        case_bodies.push(body);
                    }
                    out.extend([
                        OP_VARIANT,
                        packed_size,
                        native_offset,
                        tag.offset,
                        tag.width,
                        enc_kind,
                        dataful,
                        first,
                        last,
                        niche_start,
                        cases.len() as u64,
                    ]);
                    for body in &case_bodies {
                        out.push(body.len() as u64);
                    }
                    for body in case_bodies {
                        out.extend(body);
                    }
                    Some(packed_size)
                }
            }
        }
        _ => None,
    }
}

pub fn value_table(
    rows: &[Row],
    recipes: &[RecipeRow],
    target: &FieldTy,
    input: TypeRef,
) -> Option<Vec<u8>> {
    let mut words = Vec::new();
    match target {
        FieldTy::Text => {
            if !byte_seq_row(rows, input) {
                return None;
            }
            words.extend([KIND_TEXT, 0]);
        }
        FieldTy::FixedSpan(elem) => {
            if seq_element_of(rows, input)? != elem.as_ref() {
                return None;
            }
            let (native_stride, _, _) = crate::field_size(rows, recipes, elem);
            let mut body = Vec::new();
            let packed_stride = emit_field(rows, recipes, elem, 0, &mut body)?;
            body.push(OP_END);
            words.extend([KIND_FIXED_SPAN, packed_stride, native_stride]);
            words.extend(body);
        }
        _ => {
            let input_field = match target {
                FieldTy::Inline(t) if *t == input => FieldTy::Inline(input),
                FieldTy::Array(..) => {
                    let row = rows.get(input.index())?;
                    match row.fields(None)? {
                        [f] if &f.ty == target => FieldTy::Inline(input),
                        _ => return None,
                    }
                }
                _ => return None,
            };
            let mut body = Vec::new();
            let packed_size = emit_field(rows, recipes, &input_field, 0, &mut body)?;
            body.push(OP_END);
            words.extend([KIND_PLAIN, packed_size]);
            words.extend(body);
        }
    }
    Some(words.into_iter().flat_map(u64::to_le_bytes).collect())
}

pub fn field_table(
    rows: &[Row],
    recipes: &[RecipeRow],
    parent: TypeRef,
    case: u32,
    field: u32,
    input: TypeRef,
) -> Option<Vec<u8>> {
    let shape = rows.get(parent.index())?;
    if !matches!(shape.repr, Repr::Compact(_)) || shape.finalizer.is_some() {
        return None;
    }
    let fields = match &shape.body {
        Body::Record(fs) if case == 0 => fs,
        Body::Variant(cs) => &cs.get(case as usize)?.fields,
        _ => return None,
    };
    let target = &fields.get(field as usize)?.ty;
    value_table(rows, recipes, target, input)
}

fn word_at(table: &[u8], index: usize) -> Option<u64> {
    let start = index.checked_mul(8)?;
    let bytes: [u8; 8] = table.get(start..start + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

pub fn run_plain(
    table: &[u8],
    mut pc: usize,
    src_base: u64,
    dst: &mut u64,
    read: &impl Fn(u64, usize) -> u64,
    write: &mut impl FnMut(u64, usize, u64),
) -> Option<()> {
    loop {
        match word_at(table, pc)? {
            OP_END => return Some(()),
            OP_SCALAR => {
                let code = word_at(table, pc + 1)?;
                let offset = word_at(table, pc + 2)?;
                let scalar = super::leaf_scalar(code)?;
                let size = scalar.size() as usize;
                let bits = read(src_base.checked_add(offset)?, size);
                if !scalar.valid_bits(bits) {
                    return None;
                }
                write(*dst, size, bits);
                *dst = dst.checked_add(size as u64)?;
                pc += 3;
            }
            OP_ARRAY => {
                let count = word_at(table, pc + 1)?;
                let offset = word_at(table, pc + 2)?;
                let stride = word_at(table, pc + 3)?;
                let body_words = usize::try_from(word_at(table, pc + 4)?).ok()?;
                let body_pc = pc + 5;
                let base = src_base.checked_add(offset)?;
                for i in 0..count {
                    let elem_src = base.checked_add(i.checked_mul(stride)?)?;
                    run_plain(table, body_pc, elem_src, dst, read, write)?;
                }
                pc = body_pc.checked_add(body_words)?;
            }
            OP_VARIANT => {
                let packed_size = word_at(table, pc + 1)?;
                let offset = word_at(table, pc + 2)?;
                let tag_offset = word_at(table, pc + 3)?;
                let tag_width = word_at(table, pc + 4)?;
                let enc_kind = word_at(table, pc + 5)?;
                let dataful = u32::try_from(word_at(table, pc + 6)?).ok()?;
                let first = u32::try_from(word_at(table, pc + 7)?).ok()?;
                let last = u32::try_from(word_at(table, pc + 8)?).ok()?;
                let niche_start = word_at(table, pc + 9)?;
                let num_cases = usize::try_from(word_at(table, pc + 10)?).ok()?;
                if !matches!(tag_width, 1 | 2 | 4 | 8) {
                    return None;
                }
                let base = src_base.checked_add(offset)?;
                let raw_tag = read(base.checked_add(tag_offset)?, tag_width as usize);
                let encoding = if enc_kind == 0 {
                    Encoding::Direct
                } else {
                    Encoding::Niche {
                        dataful,
                        first,
                        last,
                        start: niche_start,
                    }
                };
                let tag = Tag {
                    offset: tag_offset,
                    width: tag_width,
                    encoding,
                };
                let case = crate::case_of(&tag, raw_tag) as usize;
                if case >= num_cases {
                    return None;
                }
                let lens_pc = pc + 11;
                let mut body_pc = lens_pc.checked_add(num_cases)?;
                let mut chosen_pc = 0usize;
                for i in 0..num_cases {
                    let len = usize::try_from(word_at(table, lens_pc + i)?).ok()?;
                    if i == case {
                        chosen_pc = body_pc;
                    }
                    body_pc = body_pc.checked_add(len)?;
                }
                let start = *dst;
                write(*dst, 8, case as u64);
                *dst = dst.checked_add(8)?;
                run_plain(table, chosen_pc, base, dst, read, write)?;
                let end = start.checked_add(packed_size)?;
                if *dst > end {
                    return None;
                }
                while *dst < end {
                    write(*dst, 1, 0);
                    *dst += 1;
                }
                pc = body_pc;
            }
            _ => return None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn emit_value(
    table: &[u8],
    frame: u64,
    root: &mut super::WriteRoot,
    src_addr: u64,
    read: &impl Fn(u64, usize) -> u64,
    read_bytes: &impl Fn(u64, usize) -> Vec<u8>,
    write: &mut impl FnMut(u64, usize, u64),
    copy_bytes: &mut impl FnMut(u64, u64, usize),
) -> super::Reservation {
    use super::{BOUNDS, OVERFLOW, Reservation};
    let Some(kind) = word_at(table, 0) else {
        root.failure = BOUNDS;
        return Reservation::Bounds;
    };
    let width = root.width;
    if !matches!(width, 2 | 4 | 8) {
        root.failure = BOUNDS;
        return Reservation::Bounds;
    }
    let max_w = u64::MAX >> (64 - 8 * width);
    match kind {
        KIND_PLAIN => {
            let Some(packed_size) = word_at(table, 1) else {
                root.failure = BOUNDS;
                return Reservation::Bounds;
            };
            let at = match root.reserve(frame, packed_size) {
                Reservation::Fits(at) => at,
                other => return other,
            };
            let mut dst = at;
            if run_plain(table, 2, src_addr, &mut dst, read, write).is_none()
                || dst != at + packed_size
            {
                root.failure = BOUNDS;
                return Reservation::Bounds;
            }
            Reservation::Fits(at)
        }
        KIND_TEXT => {
            let data = read(src_addr, 8);
            let len = read(src_addr + 8, 8);
            if len > max_w {
                root.failure = OVERFLOW;
                return Reservation::Overflow;
            }
            let Some(total) = width.checked_add(len) else {
                root.failure = OVERFLOW;
                return Reservation::Overflow;
            };
            let at = match root.reserve(frame, total) {
                Reservation::Fits(at) => at,
                other => return other,
            };
            if len != 0 {
                let Ok(byte_len) = usize::try_from(len) else {
                    root.failure = BOUNDS;
                    return Reservation::Bounds;
                };
                let bytes = read_bytes(data, byte_len);
                if std::str::from_utf8(&bytes).is_err() {
                    root.failure = BOUNDS;
                    return Reservation::Bounds;
                }
                write(at, width as usize, len);
                copy_bytes(at + width, data, byte_len);
            } else {
                write(at, width as usize, 0);
            }
            Reservation::Fits(at)
        }
        KIND_FIXED_SPAN => {
            let (Some(packed_stride), Some(native_stride)) = (word_at(table, 1), word_at(table, 2))
            else {
                root.failure = BOUNDS;
                return Reservation::Bounds;
            };
            let data = read(src_addr, 8);
            let count = read(src_addr + 8, 8);
            if count > max_w {
                root.failure = OVERFLOW;
                return Reservation::Overflow;
            }
            let Some(total) = count
                .checked_mul(packed_stride)
                .and_then(|n| width.checked_add(n))
            else {
                root.failure = OVERFLOW;
                return Reservation::Overflow;
            };
            let at = match root.reserve(frame, total) {
                Reservation::Fits(at) => at,
                other => return other,
            };
            write(at, width as usize, count);
            let mut dst = at + width;
            for i in 0..count {
                let Some(elem_src) = i
                    .checked_mul(native_stride)
                    .and_then(|off| data.checked_add(off))
                else {
                    root.failure = BOUNDS;
                    return Reservation::Bounds;
                };
                if run_plain(table, 3, elem_src, &mut dst, read, write).is_none() {
                    root.failure = BOUNDS;
                    return Reservation::Bounds;
                }
            }
            if dst != at + total {
                root.failure = BOUNDS;
                return Reservation::Bounds;
            }
            Reservation::Fits(at)
        }
        _ => {
            root.failure = BOUNDS;
            Reservation::Bounds
        }
    }
}
