use super::*;

pub(super) fn place_fixed_size(m: &Module, recipes: &[RecipeRow], p: PlaceTy) -> Option<u64> {
    match p {
        PlaceTy::Value(Ty::Scalar(s)) => Some(s.size()),
        PlaceTy::Value(Ty::Ptr(_)) => Some(8),
        PlaceTy::Value(Ty::Vector(v)) => Some(v.size()),
        PlaceTy::Declared(t) => {
            if matches!(
                m.types.get(t.index()).map(|r| &r.repr),
                Some(Repr::Resource | Repr::Region)
            ) {
                Some(8)
            } else {
                match &recipes.get(t.index())?.layout {
                    Layout::Fixed(f) => Some(f.size),
                    Layout::Compact(_) => None,
                }
            }
        }
    }
}

pub(super) fn at_fixed_size(m: &Module, recipes: &[RecipeRow], at: &At) -> Option<u64> {
    match at {
        At::Value(v) => place_fixed_size(m, recipes, PlaceTy::Value(*v)),
        At::Declared(t) => place_fixed_size(m, recipes, PlaceTy::Declared(*t)),
        At::Array(e, n) => {
            let stride = hirsel_core_layout::field_size(&m.types, recipes, e).0;
            n.checked_mul(stride)
        }
        _ => None,
    }
}

pub(super) fn plain_bytes_only(
    m: &Module,
    recipes: &[RecipeRow],
    at: &At,
    start: u64,
    end: u64,
) -> bool {
    if start > end {
        return false;
    }
    match at {
        At::Value(Ty::Scalar(s)) => end <= s.size(),
        At::Value(Ty::Vector(v)) => end <= v.size(),
        At::Value(Ty::Ptr(_))
        | At::Pointer(_)
        | At::Counted(_)
        | At::Node(_)
        | At::Env(_)
        | At::Field(_)
        | At::Static(_)
        | At::Descriptor(_)
        | At::Pack(_)
        | At::Storage(_)
        | At::StorageRegion { .. }
        | At::MapEntry(..) => false,
        At::Array(e, n) => {
            let stride = hirsel_core_layout::field_size(&m.types, recipes, e).0;
            let Some(total) = n.checked_mul(stride) else {
                return false;
            };
            if end > total {
                return false;
            }
            if start == end || stride == 0 {
                return true;
            }
            let elem_at = places::field_at(m, e);
            if plain_whole_no_tags(m, recipes, &elem_at) {
                return true;
            }
            let first = start / stride;
            let last = (end - 1) / stride;
            for idx in first..=last {
                let elem_start = idx * stride;
                let sub_s = start.saturating_sub(elem_start);
                let sub_e = (end - elem_start).min(stride);
                if !plain_bytes_only(m, recipes, &elem_at, sub_s, sub_e) {
                    return false;
                }
            }
            true
        }
        At::Declared(t) => {
            let Some(shape) = m.types.get(t.index()) else {
                return false;
            };
            if matches!(shape.repr, Repr::Resource | Repr::Region) {
                return false;
            }
            let Some(recipe) = recipes.get(t.index()) else {
                return false;
            };
            let Layout::Fixed(fixed) = &recipe.layout else {
                return false;
            };
            if end > fixed.size {
                return false;
            }
            if fixed.tag.is_some() {
                return false;
            }
            let RowBody::Record(fields) = &shape.body else {
                return false;
            };
            if recipe.plain && plain_whole_no_tags(m, recipes, at) {
                return true;
            }
            for (fi, f) in fields.iter().enumerate() {
                let f_off = fixed.offsets[0][fi];
                let f_size = hirsel_core_layout::field_size(&m.types, recipes, &f.ty).0;
                let f_end = f_off.saturating_add(f_size);
                if start < f_end && end > f_off {
                    let sub_s = start.saturating_sub(f_off);
                    let sub_e = (end - f_off).min(f_size);
                    let fat = places::field_at(m, &f.ty);
                    if !plain_bytes_only(m, recipes, &fat, sub_s, sub_e) {
                        return false;
                    }
                }
            }
            true
        }
    }
}

pub(super) fn plain_whole_no_tags(m: &Module, recipes: &[RecipeRow], at: &At) -> bool {
    match at {
        At::Value(Ty::Scalar(_) | Ty::Vector(_)) => true,
        At::Array(e, _) => plain_whole_no_tags(m, recipes, &places::field_at(m, e)),
        At::Declared(t) => {
            let Some(shape) = m.types.get(t.index()) else {
                return false;
            };
            if matches!(shape.repr, Repr::Resource | Repr::Region) {
                return false;
            }
            let Some(recipe) = recipes.get(t.index()) else {
                return false;
            };
            if !recipe.plain {
                return false;
            }
            let Layout::Fixed(fixed) = &recipe.layout else {
                return false;
            };
            if fixed.tag.is_some() {
                return false;
            }
            let RowBody::Record(fields) = &shape.body else {
                return false;
            };
            fields
                .iter()
                .all(|f| plain_whole_no_tags(m, recipes, &places::field_at(m, &f.ty)))
        }
        _ => false,
    }
}

impl Analysis<'_> {
    pub(super) fn fixed_byte_extent(&self, st: &State, a: AddressId) -> Option<(Term, u64)> {
        let info = &self.b.addresses[a.index()];
        let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
        if let Some(&Step::Byte(off)) = steps.last() {
            let mut at = match info.base {
                AddressBase::Slot(s) => places::stated(self.m, self.b.slots[s.index()]),
                AddressBase::Address(x) => self.ats[x.index()].at.clone(),
                AddressBase::Value(v) => match self.b.values[v.index()] {
                    Ty::Ptr(pt) => pointee_at(self.m, pt)?,
                    _ => return None,
                },
            };
            for s in &steps[..steps.len() - 1] {
                at = match *s {
                    Step::Deref => deref_at(self.m, at)?,
                    Step::Field(f) => field_step_at(self.m, at, f)?,
                    Step::CaseField { case, field: f } => {
                        let At::Declared(t) = at else { return None };
                        let field = &self.m.types[t.index()].fields(Some(case))?[f as usize];
                        places::field_at(self.m, &field.ty)
                    }
                    _ => return None,
                };
            }
            match at {
                At::Static(d) => match self.m.statics.get(d.index()) {
                    Some(Static::Bytes { bytes, .. }) => {
                        return Some((self.term_of(off), bytes.len() as u64));
                    }
                    _ => return None,
                },
                At::Descriptor(_) | At::Storage(_) | At::StorageRegion { .. } => return None,
                _ => {
                    let sz = at_fixed_size(self.m, self.recipes, &at)?;
                    let start = st.val.const_u64(off).map_or(self.term_of(off), Term::Const);
                    return Some((start, sz));
                }
            }
        }
        match &self.ats[a.index()].at {
            At::Static(d) => match self.m.statics.get(d.index()) {
                Some(Static::Bytes { bytes, .. }) => Some((Term::Const(0), bytes.len() as u64)),
                _ => None,
            },
            At::Descriptor(_) | At::Storage(_) | At::StorageRegion { .. } => None,
            at => {
                let sz = at_fixed_size(self.m, self.recipes, at)?;
                Some((Term::Const(0), sz))
            }
        }
    }
}
