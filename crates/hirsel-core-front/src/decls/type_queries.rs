use super::*;

/// The kind of a type (OWN-3). `params` are the bounds of the enclosing definition's
/// type parameters.
pub fn kind(decls: &crate::Rows<TypeDecl>, t: &impl TyRead, ty: TyId, params: &[u16]) -> Kind {
    kind_row(decls, t, t.kind(ty), params)
}

pub(super) fn kind_row(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    row: &TyKind,
    params: &[u16],
) -> Kind {
    kind_row_with(decls, row, params, |ty| kind(decls, t, ty, params))
}

fn kind_row_with(
    decls: &crate::Rows<TypeDecl>,
    row: &TyKind,
    params: &[u16],
    mut child: impl FnMut(TyId) -> Kind,
) -> Kind {
    crate::cost_scope!("query", "kind computation");
    match row {
        TyKind::Error
        | TyKind::Hole
        | TyKind::Never
        | TyKind::Unit
        | TyKind::Scalar(_)
        | TyKind::Vector(_) => Kind::Plain,
        TyKind::Fn(_, _, _, callable) => match callable {
            Callable::Plain => Kind::Plain,
            Callable::Own | Callable::OwnSend => Kind::Own,
            Callable::Scoped | Callable::ScopedView => Kind::Scoped,
        },
        TyKind::Tuple(xs) => xs.iter().fold(Kind::Plain, |k, &x| join(k, child(x))),
        TyKind::Region(_) => Kind::Scoped,
        TyKind::Anchored(x, _) => {
            let k = child(*x);
            if k == Kind::Generic { Kind::Region } else { k }
        }
        TyKind::Array(x, _) => child(*x),
        TyKind::View(_) => Kind::Scoped,
        TyKind::Param(i) => {
            if params.get(*i as usize).is_some_and(|b| b & PLAIN != 0) {
                Kind::Plain
            } else {
                Kind::Generic
            }
        }
        TyKind::Adt(d, args) => {
            let decl = &decls[d.index()];
            if let Some(r) = decl.role {
                return r.kind();
            }
            match decl.repr {
                Repr::Region => Kind::Region,
                Repr::Resource => Kind::Resource,
                Repr::Scoped => Kind::Scoped,
                Repr::Own => {
                    let s = &decl.summary;
                    let mut k = s.kind_fixed.unwrap_or(Kind::Own);
                    if decl.structural {
                        k = Kind::Plain;
                    }
                    for (i, &a) in args.iter().enumerate() {
                        if s.inline_params.contains(i) {
                            k = join(k, child(a));
                        }
                    }
                    k
                }
            }
        }
    }
}

/// Whether `let` copies a value of this type (OWN-3).
pub fn copyable(decls: &crate::Rows<TypeDecl>, t: &impl TyRead, ty: TyId, params: &[u16]) -> bool {
    copyable_in(decls, t, ty, params, &mut Vec::new())
}

/// `seen` holds the scoped declarations being expanded: one that reaches itself
/// through its fields has no finite copy, so it moves.
fn copyable_in(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
    params: &[u16],
    seen: &mut Vec<DeclId>,
) -> bool {
    let row = t.kind(ty);
    match kind_row(decls, t, row, params) {
        Kind::Plain | Kind::Region => true,
        Kind::Scoped => match row {
            TyKind::Anchored(x, _) => copyable_in(decls, t, *x, params, seen),
            TyKind::View(_) => true,
            TyKind::Tuple(xs) => xs.iter().all(|&x| copyable_in(decls, t, x, params, seen)),
            TyKind::Adt(d, args) => {
                let decl = &decls[d.index()];
                if decl.role.is_some() {
                    return decl.role == Some(Role::Region) || decl.role == Some(Role::View);
                }
                if decl.structural {
                    return args.iter().all(|&x| copyable_in(decls, t, x, params, seen));
                }
                if seen.contains(d) {
                    return false;
                }
                // A scoped declaration copies when every field does, a scoped field
                // included (OWN-3); its fields were lowered against its own parameters.
                seen.push(*d);
                let copies = decl
                    .all_fields()
                    .all(|f| copyable_in(decls, t, f.ty, &[], seen));
                seen.pop();
                copies
            }
            _ => false,
        },
        _ => false,
    }
}

/// Kind queries over one arena and declaration table, with no enclosing bounds.
#[derive(Default)]
pub(crate) struct LayoutKinds(rustc_hash::FxHashMap<TyId, Kind>);

impl LayoutKinds {
    pub(crate) fn get(
        &mut self,
        decls: &crate::Rows<TypeDecl>,
        types: &impl TyRead,
        ty: TyId,
    ) -> Kind {
        if let Some(&kind) = self.0.get(&ty) {
            return kind;
        }
        let kind = kind_row_with(decls, types.kind(ty), &[], |child| {
            self.get(decls, types, child)
        });
        self.0.insert(ty, kind);
        kind
    }
}

/// Region roots of a type. The caller supplies and reuses the output arena.
pub fn collect_roots(t: &impl TyRead, ty: TyId, out: &mut Vec<TyId>) {
    if !has_region(t, ty) {
        return;
    }
    collect_roots_inner(t, ty, out, &mut rustc_hash::FxHashSet::default());
}

fn collect_roots_inner(
    t: &impl TyRead,
    ty: TyId,
    out: &mut Vec<TyId>,
    seen: &mut rustc_hash::FxHashSet<TyId>,
) {
    if !has_region(t, ty) || !seen.insert(ty) {
        return;
    }
    match t.kind(ty) {
        TyKind::Region(_) => {
            if !out.contains(&ty) {
                out.push(ty);
            }
        }
        TyKind::Anchored(x, r) => {
            collect_roots_inner(t, *x, out, seen);
            collect_roots_inner(t, *r, out, seen);
        }
        TyKind::Tuple(xs) | TyKind::Adt(_, xs) => {
            for &x in xs {
                collect_roots_inner(t, x, out, seen);
            }
        }
        TyKind::View(x) | TyKind::Array(x, _) => collect_roots_inner(t, *x, out, seen),
        _ => {}
    }
}

pub(super) fn declaration_region_params(t: &impl TyRead, decl: &TypeDecl) -> Vec<u32> {
    let mut roots = vec![];
    let mut seen = rustc_hash::FxHashSet::default();
    let mut collect = |ty| {
        if has_param(t, ty) && has_region(t, ty) {
            collect_roots_inner(t, ty, &mut roots, &mut seen);
        }
    };
    match decl.body {
        DeclBody::Alias(ty) => collect(ty),
        _ => decl.all_fields().for_each(|f| collect(f.ty)),
    }
    roots
        .into_iter()
        .filter_map(|r| match t.kind(r) {
            TyKind::Region(Root::Generic(i)) => Some(*i),
            _ => None,
        })
        .collect()
}

/// What a definition declares: a type row or a function row.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Def {
    Type(DeclId),
    Fn(#[serde(with = "hirsel_core_ids::relocate::function")] u32),
}

/// Whether `ty` is a SEM-11 vector or holds one inline (through tuples, inline
/// arrays, or declared record/variant fields). Used to refuse vectors in region
/// data and span elements (SEM-11).
pub fn holds_vector(decls: &crate::Rows<TypeDecl>, t: &impl TyRead, ty: TyId) -> bool {
    fn walk(
        decls: &crate::Rows<TypeDecl>,
        t: &impl TyRead,
        ty: TyId,
        seen: &mut Vec<DeclId>,
    ) -> bool {
        match t.kind(ty) {
            TyKind::Vector(_) => true,
            TyKind::Tuple(xs) => xs.iter().any(|&x| walk(decls, t, x, seen)),
            TyKind::Array(x, _) | TyKind::Anchored(x, _) | TyKind::View(x) => {
                walk(decls, t, *x, seen)
            }
            TyKind::Adt(d, args) => {
                if args.iter().any(|&a| walk(decls, t, a, seen)) {
                    return true;
                }
                let decl = &decls[d.index()];
                if decl.role.is_some() && !decl.structural {
                    return false;
                }
                if seen.contains(d) {
                    return false;
                }
                seen.push(*d);
                let found = match &decl.body {
                    DeclBody::Alias(inner) => walk(decls, t, *inner, seen),
                    DeclBody::Record(_) | DeclBody::Variant(_) => {
                        decl.all_fields().any(|f| walk(decls, t, f.ty, seen))
                    }
                };
                seen.pop();
                found
            }
            _ => false,
        }
    }
    walk(decls, t, ty, &mut Vec::new())
}

/// Scoped roots are part of a callable's result contract; expression values keep
/// them in anchor facts instead. Nested callable signatures retain their contracts.
pub(crate) fn erase_scoped_result(
    decls: &crate::Rows<TypeDecl>,
    t: &mut impl TyRead,
    ty: TyId,
) -> TyId {
    if !has_region(t, ty) || !scoped_payload(decls, t, ty) {
        return ty;
    }
    match t.kind(ty).clone() {
        TyKind::Anchored(x, _) => erase_scoped_result(decls, t, x),
        TyKind::Tuple(mut xs) => {
            for x in &mut xs {
                *x = erase_scoped_result(decls, t, *x);
            }
            t.mk(TyKind::Tuple(xs))
        }
        TyKind::Adt(d, mut xs) => {
            for x in &mut xs {
                *x = erase_scoped_result(decls, t, *x);
            }
            t.mk(TyKind::Adt(d, xs))
        }
        TyKind::Array(x, n) => {
            let x = erase_scoped_result(decls, t, x);
            t.mk(TyKind::Array(x, n))
        }
        _ => ty,
    }
}

/// A literal inline length, checked without evaluating a body or a constant.
pub(crate) fn literal_length(item: hirsel_core_syntax::Item<'_>, n: NodeId) -> Option<u64> {
    if item.tree.node(n).kind != NodeKind::Literal {
        return None;
    }
    let token = item.tree.node(n).token?;
    let text = item.tree.token_text(item.text, token);
    let suffix = Scalar::ALL
        .into_iter()
        .find(|&s| hirsel_core_ir::Ty::Scalar(s).int().is_some() && text.ends_with(s.name()));
    let digits = suffix
        .and_then(|s| text.strip_suffix(s.name()))
        .unwrap_or(text);
    let (radix, digits) = if let Some(d) = digits.strip_prefix("0x") {
        (16u64, d)
    } else if let Some(d) = digits.strip_prefix("0o") {
        (8, d)
    } else if let Some(d) = digits.strip_prefix("0b") {
        (2, d)
    } else {
        (10, digits)
    };
    let mut seen = false;
    let value = digits
        .chars()
        .filter(|&c| c != '_')
        .try_fold(0u64, |n, c| {
            seen = true;
            n.checked_mul(radix)?
                .checked_add(u64::from(c.to_digit(radix as u32)?))
        })?;
    if !seen {
        return None;
    }
    if let Some(suffix) = suffix {
        let (signed, width) = hirsel_core_ir::Ty::Scalar(suffix).int().unwrap();
        let bits = width - u32::from(signed);
        let max = if bits == 64 {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        };
        if value > max {
            return None;
        }
    }
    Some(value)
}
