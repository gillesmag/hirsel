use super::*;

/// Cycles assume `send` conservatively so cleanup preserves reverse drop order.
#[derive(Default)]
pub(super) struct Sendable {
    /// 0 unknown, 1 send, 2 not, 3 on path.
    pub(super) rows: Vec<u8>,
}

impl Sendable {
    fn row(&mut self, shapes: &[Row], t: TypeRef) -> bool {
        if self.rows.len() < shapes.len() {
            self.rows.resize(shapes.len(), 0);
        }
        match self.rows[t.index()] {
            1 | 3 => return true,
            2 => return false,
            _ => {}
        }
        let shape = &shapes[t.index()];
        self.rows[t.index()] = 3;
        let send = shape.send && shape_fields(shape).all(|f| self.ty(shapes, &f.ty));
        self.rows[t.index()] = if send { 1 } else { 2 };
        send
    }
    fn ty(&mut self, shapes: &[Row], ty: &FieldTy) -> bool {
        match ty {
            FieldTy::Inline(t) | FieldTy::Box(t) => self.row(shapes, *t),
            FieldTy::Seq(e) | FieldTy::Columns(e) | FieldTy::Array(e, _) => self.ty(shapes, e),
            FieldTy::Map(k, v) => self.ty(shapes, k) && self.ty(shapes, v),
            FieldTy::Rc(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Ptr(_)
            | FieldTy::BorrowMut(_)
            | FieldTy::View(_)
            | FieldTy::SealedBuilder(_)
            | FieldTy::Mut(_)
            | FieldTy::RegionRef(_) => false,
            FieldTy::Text
            | FieldTy::Link(_)
            | FieldTy::Locator(_)
            | FieldTy::FixedSpan(_)
            | FieldTy::SeqSpan(_)
            | FieldTy::IndexedSpan(_)
            | FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Fn(_)
            | FieldTy::Descriptor(_)
            | FieldTy::OwnFn(_)
            | FieldTy::Arc(_)
            | FieldTy::Shared(_)
            | FieldTy::Code(_)
            | FieldTy::CodeSlot(_)
            | FieldTy::Handle(_)
            | FieldTy::FrozenBytes => true,
        }
    }
}

/// Allow-list of field types whose own cleanup cannot observe drop order; anything else is treated as effectful.
pub(super) fn owned_rows(
    shapes: &[Row],
    send: &mut Sendable,
    ty: &FieldTy,
    rows: &mut Vec<TypeRef>,
) -> bool {
    match ty {
        FieldTy::Box(t) if send.row(shapes, *t) => false,
        FieldTy::Seq(e) | FieldTy::Columns(e) if send.ty(shapes, e) => false,
        FieldTy::Map(k, v) if send.ty(shapes, k) && send.ty(shapes, v) => false,
        FieldTy::Inline(t) | FieldTy::Box(t) | FieldTy::Rc(t) => {
            rows.push(*t);
            true
        }
        FieldTy::Seq(e) | FieldTy::Columns(e) | FieldTy::Array(e, _) => {
            owned_rows(shapes, send, e, rows)
        }
        FieldTy::Map(k, v) => {
            owned_rows(shapes, send, k, rows) && owned_rows(shapes, send, v, rows)
        }
        FieldTy::Scalar(_)
        | FieldTy::Vector(_)
        | FieldTy::Fn(_)
        | FieldTy::Descriptor(_)
        | FieldTy::ScopedFn(_)
        | FieldTy::Dest
        | FieldTy::Writer
        | FieldTy::Ptr(_)
        | FieldTy::BorrowMut(_)
        | FieldTy::View(_)
        | FieldTy::SealedBuilder(_)
        | FieldTy::Mut(_)
        | FieldTy::Text
        | FieldTy::Link(_)
        | FieldTy::Locator(_)
        | FieldTy::Handle(Handle::Capability) => true,
        FieldTy::FixedSpan(e) | FieldTy::SeqSpan(e) | FieldTy::IndexedSpan(e) => {
            owned_rows(shapes, send, e, rows)
        }
        FieldTy::FrozenBytes
        | FieldTy::Arc(_)
        | FieldTy::Shared(_)
        | FieldTy::RegionRef(_)
        | FieldTy::OwnFn(_)
        | FieldTy::Code(_)
        | FieldTy::CodeSlot(_)
        | FieldTy::Handle(_) => false,
    }
}
