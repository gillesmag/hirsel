use super::*;

/// A view is a distinct generic argument. Its holder borrows the target's
/// field representation, while a parameter passes the target's own bytes.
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

/// The field holding a view of a value held as `inner`: its bytes again when `inner`
/// already is a view.
pub(crate) fn view_field(inner: FieldTy) -> FieldTy {
    match inner {
        FieldTy::View(_) => inner,
        _ => FieldTy::View(Box::new(inner)),
    }
}
