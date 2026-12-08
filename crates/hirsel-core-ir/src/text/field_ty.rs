use super::HANDLE_NAMES;
use hirsel_core_layout::FieldTy;

pub(super) fn field_ty(f: &FieldTy) -> String {
    match f {
        FieldTy::Scalar(s) => s.name().into(),
        FieldTy::Vector(v) => format!("v{}x{}", v.lanes(), v.lane().name()),
        FieldTy::Inline(t) => format!("t{}", t.0),
        FieldTy::Box(t) => format!("box t{}", t.0),
        FieldTy::Seq(e) => format!("seq {}", field_ty(e)),
        FieldTy::Columns(e) => format!("columns {}", field_ty(e)),
        FieldTy::FrozenBytes => "frozen_bytes".into(),
        FieldTy::Rc(t) => format!("rc t{}", t.0),
        FieldTy::Arc(t) => format!("arc t{}", t.0),
        FieldTy::Shared(t) => format!("shared t{}", t.0),
        FieldTy::RegionRef(t) => format!("region_ref t{}", t.0),
        FieldTy::Array(e, n) => format!("array {n} {}", field_ty(e)),
        FieldTy::Fn(s) => format!("fn g{}", s.0),
        FieldTy::OwnFn(s) => format!("ownfn g{}", s.0),
        FieldTy::ScopedFn(s) => format!("scopedfn g{}", s.0),
        FieldTy::Dest => "dest".into(),
        FieldTy::Writer => "writer".into(),
        FieldTy::Code(s) => format!("code g{}", s.0),
        FieldTy::Ptr(p) => format!("ptr p{}", p.0),
        FieldTy::Descriptor(s) => format!("descriptor g{}", s.0),
        FieldTy::CodeSlot(s) => format!("codeslot g{}", s.0),
        FieldTy::View(e) => format!("view {}", field_ty(e)),
        FieldTy::Handle(handle) => HANDLE_NAMES
            .iter()
            .find_map(|&(name, kind)| (*handle == kind).then_some(name))
            .expect("every Handle has a text spelling")
            .into(),
        FieldTy::Map(k, v) => format!("map {} {}", field_ty(k), field_ty(v)),
        FieldTy::Text => "text".into(),
        FieldTy::FixedSpan(e) => format!("fixed {}", field_ty(e)),
        FieldTy::SeqSpan(e) => format!("seqspan {}", field_ty(e)),
        FieldTy::IndexedSpan(e) => format!("indexed {}", field_ty(e)),
        FieldTy::Link(t) => format!("link t{}", t.0),
        FieldTy::Locator(t) => format!("locator {}", field_ty(t)),
    }
}
