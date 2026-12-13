use super::*;
use hirsel_core_layout::{Body as RowBody, Carried, Field, FieldTy, Repr, TypeRef};

pub(super) struct Row {
    pub(super) ty: TypeId,
    pub(super) ptr: Ty,
    pub(super) record: SigId,
    fields: BTreeMap<u64, (u32, bool)>,
    pub(super) children: BTreeMap<FuncId, TypeId>,
}

impl Row {
    pub(super) fn field(&self, offset: u64) -> (u32, bool) {
        *self.fields.get(&offset).unwrap_or_else(|| {
            unreachable!("the frame row has a field at each offset the shape placed")
        })
    }
}

fn place_field(place: PlaceTy) -> FieldTy {
    match place {
        PlaceTy::Value(Ty::Scalar(s)) => FieldTy::Scalar(s),
        PlaceTy::Value(Ty::Vector(v)) => FieldTy::Vector(v),
        PlaceTy::Value(Ty::Ptr(pt)) => FieldTy::Ptr(pt),
        PlaceTy::Declared(t) => FieldTy::Inline(TypeRef(t.0)),
    }
}

pub(super) fn declare(
    module: &mut Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    old: &Body,
    s: &Shape,
    callee: &dyn Fn(FuncId) -> (TypeId, u64),
    name: String,
) -> Row {
    let u64_ = FieldTy::Scalar(Scalar::U64);
    let mut items: Vec<(u64, u64, String, FieldTy, bool)> =
        vec![(0, 8, "own".into(), u64_.clone(), false)];
    let mut children = BTreeMap::new();
    if s.child_at.is_empty() {
        items.push((CHILD, 8, "child".into(), u64_, false));
    }
    for (&g, &off) in &s.child_at {
        let (row, area) = callee(g);
        children.insert(g, row);
        items.push((
            off,
            area,
            format!("c{off}"),
            FieldTy::Inline(TypeRef(row.0)),
            false,
        ));
    }
    for (k, off) in s.slot_at.iter().enumerate() {
        if let Some(off) = *off {
            let place = old.slots[k];
            let (size, _) = place_layout(module, recipes, place)
                .unwrap_or_else(|| unreachable!("a homed slot has a fixed layout"));
            items.push((off, size, format!("s{k}"), place_field(place), false));
        }
    }
    if let Some((_, t, off, size)) = s.dest {
        items.push((
            off,
            size,
            "dest".into(),
            FieldTy::Inline(TypeRef(t.0)),
            false,
        ));
    }
    for (&a, &off) in &s.saved_addresses {
        let pt = module.intern_pointee(Pointee::Place(old.addresses[a.index()].ty));
        items.push((off, 8, format!("a{}", a.0), FieldTy::Ptr(pt), false));
    }
    for (&(k, v), &off) in &s.kept_at {
        let t = old.values[v.index()];
        let (ty, bytes) = match t {
            Ty::Scalar(sc) => (FieldTy::Scalar(sc), false),
            Ty::Ptr(pt) => (FieldTy::Ptr(pt), false),
            Ty::Vector(vec_ty) => (
                FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U8)), vec_ty.size()),
                true,
            ),
        };
        items.push((
            off,
            shape::cell_size(t),
            format!("k{k}_v{}", v.0),
            ty,
            bytes,
        ));
    }
    items.sort_by_key(|item| item.0);

    let mut fields: Vec<Field> = vec![];
    let mut at = BTreeMap::new();
    let mut cursor = 0;
    let mut pads = 0u32;
    let mut pad = |fields: &mut Vec<Field>, bytes: u64| {
        fields.push(Field {
            name: format!("pad_{pads}"),
            ty: FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U8)), bytes),
        });
        pads += 1;
    };
    for (off, size, name, ty, bytes) in items {
        if let Some(&(i, _)) = at.get(&off) {
            assert!(
                fields[i as usize].ty == ty,
                "the shape shares record bytes only between places of one type: {} and {name} at {off}",
                fields[i as usize].name
            );
            continue;
        }
        assert!(
            off >= cursor,
            "the shape's record places of distinct types are apart"
        );
        if off > cursor {
            pad(&mut fields, off - cursor);
        }
        at.insert(off, (fields.len() as u32, bytes));
        fields.push(Field { name, ty });
        cursor = off + size;
    }
    assert!(
        cursor <= s.area,
        "the shape's record places are inside its area"
    );
    if cursor < s.area {
        pad(&mut fields, s.area - cursor);
    }
    module
        .types
        .push(std::sync::Arc::new(hirsel_core_layout::Shape {
            presentation: Default::default(),
            name,
            repr: Repr::Scoped,
            carried: Carried::Address,
            body: RowBody::Record(fields),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        }));
    let ty = TypeId(module.types.len() as u32 - 1);
    let ptr = Ty::Ptr(module.intern_pointee(Pointee::Place(PlaceTy::Declared(ty))));
    let record = sig_id(
        module,
        Signature::new(
            vec![Param::Value(Ty::Scalar(Scalar::U64))],
            vec![Result_::carried(ptr)],
            None,
        ),
    );
    Row {
        ty,
        ptr,
        record,
        fields: at,
        children,
    }
}
