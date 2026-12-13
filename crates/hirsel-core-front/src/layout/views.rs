use super::*;

pub(crate) fn view_row(shapes: &mut Vec<Row>, names: &mut ShapeNames, target: TypeRef) -> TypeRef {
    let source = &shapes[target.index()];
    let name = format!("View[{}]", source.name);
    if let Some(&row) = names.get(&name) {
        return row;
    }
    let field = source.held.clone().unwrap_or(FieldTy::Inline(target));
    let shape = Shape {
        name,
        repr: LRepr::Scoped,
        carried: source.carried,
        presentation: hirsel_core_layout::show::Presentation {
            value: source.presentation.value.clone(),
            fields: vec![],
        },
        body: record(vec![("value", view_field(FieldTy::Inline(target)))]),
        held: Some(view_field(field)),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
    };
    intern_shape(shapes, names, shape).0
}

pub(crate) fn view_target(shape: &Shape) -> Option<TypeRef> {
    if !matches!(shape.held, Some(FieldTy::View(_))) {
        return None;
    }
    let [field] = shape.fields(None)? else {
        return None;
    };
    let FieldTy::View(inner) = &field.ty else {
        return None;
    };
    let FieldTy::Inline(target) = **inner else {
        return None;
    };
    Some(target)
}

pub(crate) fn view_field(inner: FieldTy) -> FieldTy {
    match inner {
        FieldTy::View(_) => inner,
        FieldTy::Mut(held) => FieldTy::View(held),
        _ => FieldTy::View(Box::new(inner)),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Blob {
    View,
    Buffer,
}

impl Blob {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::View => "core@1/core/$blob_carrier",
            Self::Buffer => "core@1/core/$blob_buffer",
        }
    }

    pub(crate) fn field(self) -> FieldTy {
        let bytes = Box::new(FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))));
        match self {
            Self::View => FieldTy::View(bytes),
            Self::Buffer => FieldTy::Mut(bytes),
        }
    }
}

pub(crate) fn blob_row(shapes: &mut Vec<Row>, names: &mut ShapeNames, blob: Blob) -> TypeId {
    scoped_slot_row(shapes, names, blob.name(), || ("data", blob.field()))
}

pub(crate) fn region_alias_row(shapes: &mut Vec<Row>, names: &mut ShapeNames, pt: PtId) -> TypeId {
    scoped_slot_row(shapes, names, "core@1/core/$region_alias", || {
        ("region", FieldTy::Ptr(pt))
    })
}

fn scoped_slot_row(
    shapes: &mut Vec<Row>,
    of: &mut ShapeNames,
    name: &str,
    field: impl FnOnce() -> (&'static str, FieldTy),
) -> TypeId {
    if let Some(&r) = of.get(name) {
        return TypeId(r.0);
    }
    let (row, _) = intern_shape(
        shapes,
        of,
        Shape {
            presentation: Default::default(),
            name: name.into(),
            repr: LRepr::Scoped,
            carried: Carried::Address,
            body: record(vec![field()]),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        },
    );
    TypeId(row.0)
}
