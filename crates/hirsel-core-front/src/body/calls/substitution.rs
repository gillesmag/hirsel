use super::*;

pub(super) fn fill_call_type(
    t: &mut impl TyRead,
    ty: TyId,
    found: &[Option<TyId>],
    roots: &[Option<TyId>],
) -> TyId {
    if roots.is_empty() && !has_param(t, ty) {
        return ty;
    }
    match t.kind(ty).clone() {
        TyKind::Param(i) | TyKind::Region(Root::Generic(i)) => found[i as usize].unwrap_or(HOLE),
        TyKind::Region(Root::Parameter(i)) => {
            roots.get(i as usize).copied().flatten().unwrap_or(ty)
        }
        TyKind::Anchored(x, root) => {
            let x = fill_call_type(t, x, found, roots);
            let root = fill_call_type(t, root, found, roots);
            t.mk(TyKind::Anchored(x, root))
        }
        TyKind::Array(x, n) => {
            let x = fill_call_type(t, x, found, roots);
            t.mk(TyKind::Array(x, n))
        }
        TyKind::Tuple(xs) => {
            let xs = xs
                .into_iter()
                .map(|x| fill_call_type(t, x, found, roots))
                .collect();
            t.mk(TyKind::Tuple(xs))
        }
        TyKind::Adt(d, xs) => {
            let xs = xs
                .into_iter()
                .map(|x| fill_call_type(t, x, found, roots))
                .collect();
            t.mk(TyKind::Adt(d, xs))
        }
        TyKind::View(x) => {
            let x = fill_call_type(t, x, found, roots);
            t.mk(TyKind::View(x))
        }
        TyKind::Fn(ps, r, w, k) => {
            let ps = ps
                .into_iter()
                .map(|(m, p)| (m, fill_call_type(t, p, found, roots)))
                .collect();
            let r = fill_call_type(t, r, found, roots);
            t.mk(TyKind::Fn(ps, r, w, k))
        }
        _ => ty,
    }
}

/// Whether type parameter `i` occurs in `ty` as, or inside, a type argument of a generic
/// other than Option and Result, or an array element (OWN-19). A callable's parameters
/// and result are not containers.
pub(super) fn contained(
    decls: &crate::Rows<crate::decls::TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
    i: u32,
    inside: bool,
) -> bool {
    match t.kind(ty) {
        TyKind::Param(j) => inside && *j == i,
        TyKind::Adt(d, args) => {
            let inside = inside || !decls[d.index()].structural;
            args.iter().any(|&a| contained(decls, t, a, i, inside))
        }
        TyKind::Tuple(xs) => xs.iter().any(|&x| contained(decls, t, x, i, inside)),
        TyKind::Array(x, _) => contained(decls, t, *x, i, true),
        TyKind::View(x) | TyKind::Anchored(x, _) => contained(decls, t, *x, i, inside),
        _ => false,
    }
}
