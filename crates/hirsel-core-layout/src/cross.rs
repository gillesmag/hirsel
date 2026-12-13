use crate::{
    Body, Encoding, Field, FieldTy, Fixed, Handle, Layout, RecipeRow, Row, Tag, TypeRef, field_size,
};

pub const SEQ: u64 = 0;
pub const CLIENT: u64 = 1;
pub const SOCKET: u64 = 2;
pub const SHARED: u64 = 3;
pub const CAPABILITY: u64 = 4;
pub const FUNCTION: u64 = 5;
pub const SECRET: u64 = 6;
pub const ELEMENT: u64 = 8;
/// Guard row: `[tag_offset, CASE | OTHER? | (width << 8) | (covered << 16), low, count]`.
pub const CASE: u64 = 16;
pub const OTHER: u64 = 32;
pub const PADDING: u64 = 64;
pub const MEDIA: u64 = 128;
/// Non-flag tag avoiding `ELEMENT | CASE | OTHER | PADDING`.
pub const POSTED_PUBLISHER: u64 = 129;
pub const POSTED_READER: u64 = 130;

pub fn owners(shapes: &[Row], recipes: &[RecipeRow], ty: TypeRef) -> Vec<[u64; 4]> {
    let mut out = Vec::new();
    row(shapes, recipes, ty, 0, &mut out);
    out
}

pub fn live(rows: &[[u64; 4]], tag: &dyn Fn(u64, u64) -> u64) -> Vec<[u64; 4]> {
    let mut out = Vec::with_capacity(rows.len());
    visit_live(rows, 0, tag, &mut |row| out.push(row), &mut |_| {});
    out
}

pub fn held_guards(rows: &[[u64; 4]], tag: &dyn Fn(u64, u64) -> u64) -> Vec<[u64; 4]> {
    let mut out = Vec::new();
    visit_live(rows, 0, tag, &mut |_| {}, &mut |guard| out.push(guard));
    out
}

pub fn inside(row: &[u64; 4], word: u64) -> bool {
    word.wrapping_sub(row[2]) & width_mask(row) < row[3]
}

pub fn width_mask(row: &[u64; 4]) -> u64 {
    let width = (row[1] >> 8) & 0xff;
    if width >= 8 {
        u64::MAX
    } else {
        (1 << (8 * width)) - 1
    }
}

pub fn guarded(rows: &[[u64; 4]]) -> bool {
    rows.iter().any(|r| r[1] & (CASE | ELEMENT) == CASE)
}

pub fn padding(
    rows: &[[u64; 4]],
    element: bool,
    tag: &dyn Fn(u64, u64) -> u64,
    mut clear: impl FnMut(u64, u64),
) {
    let flag = if element { ELEMENT } else { 0 };
    visit_live(
        rows,
        flag,
        tag,
        &mut |[at, kind, len, _]| {
            if kind == (PADDING | flag) {
                clear(at, len);
            }
        },
        &mut |_| {},
    );
}

pub fn elements(rows: &[[u64; 4]]) -> &[[u64; 4]] {
    let n = rows.iter().take_while(|r| r[1] & ELEMENT != 0).count();
    &rows[..n]
}

pub fn sequences(rows: &[[u64; 4]]) -> impl Iterator<Item = (&[u64; 4], &[[u64; 4]])> + Clone {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row[1] == SEQ)
        .map(|(i, row)| (row, elements(&rows[i + 1..])))
}

fn visit_live(
    rows: &[[u64; 4]],
    flag: u64,
    tag: &dyn Fn(u64, u64) -> u64,
    visit: &mut impl FnMut([u64; 4]),
    held: &mut impl FnMut([u64; 4]),
) {
    let mut i = 0;
    while i < rows.len() {
        let r = rows[i];
        i += 1;
        if r[1] & CASE == 0 || r[1] & ELEMENT != flag {
            visit(r);
            continue;
        }
        let covered = (r[1] >> 16) as usize;
        let width = (r[1] >> 8) & 0xff;
        if inside(&r, tag(r[0], width)) != (r[1] & OTHER != 0) {
            held(r);
            visit_live(&rows[i..i + covered], flag, tag, visit, held);
        }
        i += covered;
    }
}

fn row(shapes: &[Row], recipes: &[RecipeRow], ty: TypeRef, at: u64, out: &mut Vec<[u64; 4]>) {
    let Layout::Fixed(fixed) = &recipes[ty.index()].layout else {
        return;
    };
    match &shapes[ty.index()].body {
        Body::Record(fields) => {
            fields_at(shapes, recipes, fields, fixed, 0, at, out);
        }
        Body::Variant(cases) => {
            for (c, case) in cases.iter().enumerate() {
                let mut inner = Vec::new();
                fields_at(shapes, recipes, &case.fields, fixed, c, at, &mut inner);
                match fixed.tag {
                    _ if inner.is_empty() => {}
                    None => out.extend(inner),
                    Some(tag) => {
                        out.push(guard(&tag, c as u32, at, inner.len() as u64));
                        out.extend(inner);
                    }
                }
            }
        }
    }
}

/// A niche tag can overlap a field, so padding uses the union of field and tag ranges.
fn fields_at(
    shapes: &[Row],
    recipes: &[RecipeRow],
    fields: &[Field],
    fixed: &Fixed,
    case: usize,
    at: u64,
    out: &mut Vec<[u64; 4]>,
) {
    let mut occupied = Vec::with_capacity(fields.len() + usize::from(fixed.tag.is_some()));
    if let Some(tag) = fixed.tag {
        occupied.push((tag.offset, tag.offset + tag.width));
    }
    for (field, &offset) in fields.iter().zip(&fixed.offsets[case]) {
        held(shapes, recipes, &field.ty, at + offset, out);
        let bytes = field_size(shapes, recipes, &field.ty).0;
        if bytes != 0 {
            occupied.push((offset, offset + bytes));
        }
    }
    occupied.sort_unstable();
    let mut end = 0;
    for (start, next_end) in occupied {
        if start > end {
            out.push([at + end, PADDING, start - end, 0]);
        }
        end = end.max(next_end);
    }
    if end < fixed.size {
        out.push([at + end, PADDING, fixed.size - end, 0]);
    }
}

fn guard(tag: &Tag, c: u32, at: u64, covered: u64) -> [u64; 4] {
    let head = CASE | tag.width << 8 | covered << 16;
    match tag.encoding {
        Encoding::Niche {
            dataful,
            first,
            last,
            start,
        } if c == dataful => [
            at + tag.offset,
            head | OTHER,
            start,
            u64::from(last - first) + 1,
        ],
        _ => [
            at + tag.offset,
            head,
            crate::case_word(tag, c).unwrap_or(0),
            1,
        ],
    }
}

fn held(shapes: &[Row], recipes: &[RecipeRow], ty: &FieldTy, at: u64, out: &mut Vec<[u64; 4]>) {
    match ty {
        FieldTy::Inline(t) => row(shapes, recipes, *t, at, out),
        FieldTy::Seq(e) => {
            let (bytes, _, logical) = field_size(shapes, recipes, e);
            out.push([at, SEQ, bytes, logical]);
            let mut inner = Vec::new();
            held(shapes, recipes, e, 0, &mut inner);
            out.extend(
                inner
                    .into_iter()
                    .filter(|o| matches!(o[1], CAPABILITY | FUNCTION | PADDING) || o[1] & CASE != 0)
                    .map(|[offset, kind, low, count]| [offset, kind | ELEMENT, low, count]),
            );
        }
        FieldTy::Handle(Handle::Client) => out.push([at, CLIENT, 0, 0]),
        FieldTy::Handle(Handle::PostedPublisher) => out.push([at, POSTED_PUBLISHER, 0, 0]),
        FieldTy::Handle(Handle::PostedReader) => out.push([at, POSTED_READER, 0, 0]),
        FieldTy::Handle(Handle::Socket) => out.push([at, SOCKET, 0, 0]),
        FieldTy::Handle(Handle::Capability) => out.push([at, CAPABILITY, 0, 0]),
        FieldTy::Handle(Handle::Secret) => out.push([at, SECRET, 0, 0]),
        FieldTy::Handle(Handle::Media) => out.push([at, MEDIA, 0, 0]),
        FieldTy::Fn(_) => out.push([at, FUNCTION, 0, 0]),
        FieldTy::Shared(_) => out.push([at, SHARED, 0, 0]),
        FieldTy::Array(e, n) => {
            let (stride, _, _) = field_size(shapes, recipes, e);
            for i in 0..*n {
                held(shapes, recipes, e, at + i * stride, out);
            }
        }
        _ => {}
    }
}

pub fn entry_span(shapes: &[Row], recipes: &[RecipeRow], ty: TypeRef) -> [u64; 2] {
    match (&shapes[ty.index()].body, &recipes[ty.index()].layout) {
        (Body::Record(fields), Layout::Fixed(fixed)) if fields.len() == 2 => [
            fixed.offsets[0][1],
            field_size(shapes, recipes, &fields[1].ty).0,
        ],
        _ => [0, 0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Carried, Field, Repr, Shape, compute, show::Presentation};
    use std::sync::Arc;

    #[test]
    fn posted_cross_tags_are_non_flag_and_emitted_in_owners() {
        assert_eq!(crate::charge::POSTED_ROOT, 64);
        assert_eq!(POSTED_PUBLISHER, 129);
        assert_eq!(POSTED_READER, 130);
        let flags = ELEMENT | CASE | OTHER | PADDING;
        assert_eq!(POSTED_PUBLISHER & flags, 0);
        assert_eq!(POSTED_READER & flags, 0);
        let pair = Arc::new(Shape {
            name: "PostedPair".into(),
            presentation: Presentation::default(),
            repr: Repr::Own,
            carried: Carried::Address,
            body: Body::Record(vec![
                Field {
                    name: "pub".into(),
                    ty: FieldTy::Handle(Handle::PostedPublisher),
                },
                Field {
                    name: "rdr".into(),
                    ty: FieldTy::Handle(Handle::PostedReader),
                },
            ]),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: true,
            held: None,
        });
        let shapes = vec![pair];
        let recipes = compute(&shapes).unwrap();
        let rows = owners(&shapes, &recipes, TypeRef(0));
        assert_eq!(
            rows,
            vec![[0, POSTED_PUBLISHER, 0, 0], [8, POSTED_READER, 0, 0]]
        );
    }
}
