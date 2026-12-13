use super::*;

fn fill_call_type(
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

impl Cx<'_, '_, '_> {
    /// An argument of type `at` for a parameter of type `pt` (LANG-11).
    pub(in crate::body) fn arg_ty(
        &mut self,
        pt: TyId,
        at: TyId,
        e: NodeId,
        found: &mut [Option<TyId>],
    ) {
        self.arg_ty_rooted(pt, at, e, found, &[])
    }
    pub(in crate::body) fn arg_ty_rooted(
        &mut self,
        pt: TyId,
        at: TyId,
        e: NodeId,
        found: &mut [Option<TyId>],
        roots: &[Option<TyId>],
    ) {
        match self.known_rooted(pt, found, roots) {
            Some(t) => {
                let view = self.type_kind(t) == Kind::Region;
                self.coerce(
                    at,
                    Want {
                        view,
                        ..Want::new(t)
                    },
                    e,
                );
            }
            None => {
                if let Err(failure) = self.match_argument(pt, at, found, roots) {
                    let before = self.partial_rooted(pt, found, roots);
                    self.refuse_argument(e, failure, at, before, sequence_forms::DETERMINED_TWICE);
                }
            }
        }
    }

    fn call_substitution(
        &self,
        ty: TyId,
        found: &[Option<TyId>],
        roots: &[Option<TyId>],
    ) -> (Option<(TyId, Option<TyId>)>, CallSubstitution) {
        let ([arg], []) = (found, roots) else {
            return (None, CallSubstitution::default());
        };
        let key = (ty, *arg);
        let result = self
            .t
            .call_substitution
            .filter(|(old, _)| *old == key)
            .map(|(_, result)| result)
            .unwrap_or_default();
        (Some(key), result)
    }

    /// `pt` with the type arguments found so far, a hole for each one still open.
    pub(in crate::body) fn partial(&mut self, pt: TyId, s: &[Option<TyId>]) -> TyId {
        self.partial_rooted(pt, s, &[])
    }
    // Substituted caller types and roots are atoms. Walking into them again would
    // confuse a caller's Parameter/Generic index with a callee's index.
    pub(in crate::body) fn partial_rooted(
        &mut self,
        pt: TyId,
        s: &[Option<TyId>],
        roots: &[Option<TyId>],
    ) -> TyId {
        if pt <= HOLE || (roots.is_empty() && !has_param(&self.t, pt)) {
            return pt;
        }
        match self.t.kind(pt) {
            TyKind::Param(i) | TyKind::Region(Root::Generic(i)) => {
                return s[*i as usize].unwrap_or(HOLE);
            }
            TyKind::Region(Root::Parameter(i)) => {
                return roots.get(*i as usize).copied().flatten().unwrap_or(pt);
            }
            _ => {}
        }
        let (key, mut memo) = self.call_substitution(pt, s, roots);
        if let Some(result) = memo.partial {
            return self.check_type(result, self.node);
        }
        let result = fill_call_type(&mut self.t, pt, s, roots);
        memo.partial = Some(result);
        if let Some(key) = key {
            self.t.call_substitution = Some((key, memo));
        }
        self.check_type(result, self.node)
    }
    /// `pt` with the type arguments found so far, when they determine it.
    pub(in crate::body) fn known(&mut self, pt: TyId, s: &[Option<TyId>]) -> Option<TyId> {
        self.known_rooted(pt, s, &[])
    }
    pub(in crate::body) fn known_rooted(
        &mut self,
        pt: TyId,
        s: &[Option<TyId>],
        roots: &[Option<TyId>],
    ) -> Option<TyId> {
        if pt <= HOLE || (roots.is_empty() && !has_param(&self.t, pt)) {
            return Some(pt);
        }
        match self.t.kind(pt) {
            TyKind::Param(i) | TyKind::Region(Root::Generic(i)) => return s[*i as usize],
            TyKind::Region(Root::Parameter(i)) => {
                return Some(roots.get(*i as usize).copied().flatten().unwrap_or(pt));
            }
            _ => {}
        }
        fn ready(t: &impl TyRead, ty: TyId, found: &[Option<TyId>]) -> bool {
            if !has_param(t, ty) {
                return true;
            }
            match t.kind(ty) {
                TyKind::Param(i) | TyKind::Region(Root::Generic(i)) => found[*i as usize].is_some(),
                TyKind::Anchored(x, root) => ready(t, *x, found) && ready(t, *root, found),
                TyKind::Array(x, _) => ready(t, *x, found),
                TyKind::Tuple(xs) | TyKind::Adt(_, xs) => xs.iter().all(|&x| ready(t, x, found)),
                TyKind::View(x) => ready(t, *x, found),
                TyKind::Fn(ps, r, _, _) => {
                    ps.iter().all(|&(_, p)| ready(t, p, found)) && ready(t, *r, found)
                }
                _ => true,
            }
        }
        let (key, mut memo) = self.call_substitution(pt, s, roots);
        if let Some(known) = memo.known {
            return known.map(|ty| self.check_type(ty, self.node));
        }
        // A fully bound call environment already proves readiness. The fill
        // still substitutes the same parameters and lexical roots.
        let known = (s.iter().all(Option::is_some) || ready(&self.t, pt, s)).then(|| {
            *memo
                .partial
                .get_or_insert_with(|| fill_call_type(&mut self.t, pt, s, roots))
        });
        memo.known = Some(known);
        if let Some(key) = key {
            self.t.call_substitution = Some((key, memo));
        }
        known.map(|ty| self.check_type(ty, self.node))
    }
}
