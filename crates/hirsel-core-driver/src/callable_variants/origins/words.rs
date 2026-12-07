use super::*;

/// Byte offsets of the code words of a value of declared type `t`: each
/// plain `fn`, `own fn` and borrowed field, through inline records and variants.
pub(crate) fn code_words(shapes: &[Row], recipes: &[RecipeRow], t: TypeRef) -> Vec<u64> {
    word_offsets(PhysicalLayout::Native64, shapes, recipes, t, false)
}

pub(crate) fn call_words(
    physical: PhysicalLayout,
    shapes: &[Row],
    recipes: &[RecipeRow],
    t: TypeRef,
) -> Vec<u64> {
    word_offsets(physical, shapes, recipes, t, true)
}

fn word_offsets(
    physical: PhysicalLayout,
    shapes: &[Row],
    recipes: &[RecipeRow],
    t: TypeRef,
    environments: bool,
) -> Vec<u64> {
    fn field(
        physical: PhysicalLayout,
        shapes: &[Row],
        recipes: &[RecipeRow],
        ty: &FieldTy,
        base: u64,
        out: &mut Vec<u64>,
        environments: bool,
    ) {
        match ty {
            FieldTy::OwnFn(_) | FieldTy::ScopedFn(_) => {
                out.push(base);
                if environments {
                    out.push(base + physical.pointer_bytes());
                }
            }
            FieldTy::Fn(_) => out.push(base),
            FieldTy::Inline(row) => walk(physical, shapes, recipes, *row, base, out, environments),
            FieldTy::Array(item, count) if field_holds_code(shapes, item) => {
                let stride = physical.held_size(shapes, recipes, Repr::Own, item).0;
                for i in 0..*count {
                    field(
                        physical,
                        shapes,
                        recipes,
                        item,
                        base + i * stride,
                        out,
                        environments,
                    );
                }
            }
            _ => {}
        }
    }
    fn walk(
        physical: PhysicalLayout,
        shapes: &[Row],
        recipes: &[RecipeRow],
        t: TypeRef,
        base: u64,
        out: &mut Vec<u64>,
        environments: bool,
    ) {
        let Some(Layout::Fixed(layout)) = recipes.get(t.index()).map(|r| &r.layout) else {
            return;
        };
        let Some(shape) = shapes.get(t.index()) else {
            return;
        };
        for (case, offsets) in layout.offsets.iter().enumerate() {
            let fields = if layout.offsets.len() == 1 {
                shape.fields(None).or_else(|| shape.fields(Some(0)))
            } else {
                shape.fields(Some(case as u32))
            };
            let Some(fields) = fields else {
                continue;
            };
            for (entry, &offset) in fields.iter().zip(offsets) {
                field(
                    physical,
                    shapes,
                    recipes,
                    &entry.ty,
                    base + offset,
                    out,
                    environments,
                );
            }
        }
    }
    let mut out = vec![];
    walk(physical, shapes, recipes, t, 0, &mut out, environments);
    out.sort_unstable();
    out.dedup();
    out
}

/// Whether function `f` of `m` takes known code a caller can bind: an immutable
/// callable parameter, or a viewed record holding a code word.
pub(crate) fn takes_code(m: &Module, f: FuncId) -> bool {
    let function = &m.functions[f.index()];
    function
        .body
        .as_ref()
        .is_some_and(|b| !b.callable_parameters.is_empty())
        || m.signatures[function.signature.index()]
            .params
            .iter()
            .any(|p| match p {
                Param::Address {
                    place: PlaceTy::Declared(t),
                    loan: Loan::View,
                } => holds_code(&m.types, TypeRef(t.0)),
                _ => false,
            })
}

fn field_holds_code(shapes: &[Row], mut ty: &FieldTy) -> bool {
    while let FieldTy::Array(item, count) = ty {
        if *count == 0 {
            return false;
        }
        ty = item;
    }
    match ty {
        FieldTy::Fn(_) | FieldTy::OwnFn(_) | FieldTy::ScopedFn(_) => true,
        FieldTy::Inline(t) => holds_code(shapes, *t),
        _ => false,
    }
}

/// Whether a value of declared type `t` holds a code word.
pub(crate) fn holds_code(shapes: &[Row], t: TypeRef) -> bool {
    let mut pending = vec![t];
    let mut visited = BTreeSet::new();
    while let Some(t) = pending.pop() {
        if visited.insert(t)
            && let Some(shape) = shapes.get(t.index())
        {
            let rows = shape
                .fields(None)
                .into_iter()
                .chain((0u32..).map_while(|c| shape.fields(Some(c))));
            for fields in rows {
                for field in fields {
                    let mut ty = &field.ty;
                    while let FieldTy::Array(item, count) = ty {
                        if *count == 0 {
                            break;
                        }
                        ty = item;
                    }
                    match *ty {
                        FieldTy::Fn(_) | FieldTy::OwnFn(_) | FieldTy::ScopedFn(_) => return true,
                        FieldTy::Inline(row) => pending.push(row),
                        _ => {}
                    }
                }
            }
        }
    }
    false
}
