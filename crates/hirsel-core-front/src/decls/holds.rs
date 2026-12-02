//! OWN-2's holds set, read by one walk over a type, and the parameter-position sets a
//! summary states it in. A declaration may have any number of type parameters, so a
//! position set has no width limit.

use super::*;

/// Type-parameter positions. Words past the last set bit are never stored, so two sets
/// with the same positions are equal.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ParamSet(Vec<u64>);

impl ParamSet {
    /// Positions `0..n`.
    pub fn first(n: usize) -> Self {
        let mut words = vec![u64::MAX; n / 64];
        if n % 64 != 0 {
            words.push((1 << (n % 64)) - 1);
        }
        ParamSet(words)
    }
    pub fn one(i: usize) -> Self {
        let mut set = ParamSet::default();
        set.insert(i);
        set
    }
    pub fn insert(&mut self, i: usize) {
        if self.0.len() <= i / 64 {
            self.0.resize(i / 64 + 1, 0);
        }
        self.0[i / 64] |= 1 << (i % 64);
    }
    pub fn contains(&self, i: usize) -> bool {
        self.0.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn union(&mut self, other: &ParamSet) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        for (w, o) in self.0.iter_mut().zip(&other.0) {
            *w |= o;
        }
    }
    /// The least position in both sets.
    pub fn first_common(&self, other: &ParamSet) -> Option<usize> {
        self.0
            .iter()
            .zip(&other.0)
            .position(|(a, b)| a & b != 0)
            .map(|k| k * 64 + (self.0[k] & other.0[k]).trailing_zeros() as usize)
    }
}

/// What a holds walk reads beyond the type's own shape.
pub(crate) trait HoldsRead {
    /// What rigid parameter `i` may hold.
    fn param(&mut self, i: u32) -> u8;
    /// What declaration `d` holds of itself, before its arguments.
    fn decl(&mut self, decl: &TypeDecl, _d: DeclId) -> u8 {
        decl.summary.holds
    }
    /// Whether argument `i` of `decl` adds its holds.
    fn argument(&self, decl: &TypeDecl, i: usize) -> bool {
        decl.summary.holds_params.contains(i)
    }
}

/// A read of published summaries with each rigid parameter read by `F`.
pub(crate) struct Params<F>(pub F);
impl<F: FnMut(u32) -> u8> HoldsRead for Params<F> {
    fn param(&mut self, i: u32) -> u8 {
        (self.0)(i)
    }
}

/// Each rigid parameter read from its declared bounds.
pub(crate) fn bounded(params: &[u16]) -> Params<impl FnMut(u32) -> u8 + '_> {
    Params(|i: u32| param_holds(params.get(i as usize).copied().unwrap_or(0)))
}

/// The holds set of `ty` (OWN-2), at any depth and through indirections: an anchored
/// type adds its region reference, a view or region its scope, and a view what it views.
pub(crate) fn holds_of(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
    read: &mut impl HoldsRead,
) -> u8 {
    match t.kind(ty) {
        TyKind::Param(i) => read.param(*i),
        TyKind::Tuple(xs) => xs.iter().fold(0, |h, &x| h | holds_of(decls, t, x, read)),
        TyKind::Array(x, _) => holds_of(decls, t, *x, read),
        TyKind::Anchored(x, _) => holds_of(decls, t, *x, read) | H_REGION,
        TyKind::View(x) => holds_of(decls, t, *x, read) | H_SCOPED,
        TyKind::Region(_) => H_SCOPED,
        TyKind::Fn(_, _, _, Callable::Scoped | Callable::ScopedView) => H_SCOPED,
        TyKind::Fn(_, _, _, Callable::Own | Callable::OwnSend) => H_OPAQUE,
        TyKind::Adt(d, xs) => {
            let decl = &decls[d.index()];
            let mut h = read.decl(decl, *d);
            for (i, &x) in xs.iter().enumerate() {
                if read.argument(decl, i) {
                    h |= holds_of(decls, t, x, read);
                }
            }
            h
        }
        _ => 0,
    }
}

/// The fixed holds set and the rigid parameters that contribute to it. This
/// reads the actual fields' summaries, including for a type with `codec via`.
pub(crate) fn holds_components(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
) -> (u8, ParamSet) {
    let mut params = ParamSet::default();
    let holds = holds_of(
        decls,
        t,
        ty,
        &mut Params(|i: u32| {
            params.insert(i as usize);
            0
        }),
    );
    (holds, params)
}

/// An empty holds set (OWN-2) for `ty`, reading each rigid parameter's bounds.
pub(crate) fn holds_nothing(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
    params: &[u16],
) -> bool {
    holds_of(decls, t, ty, &mut bounded(params)) == 0
}

/// A field's direct holds while the summaries are computed: each declaration it names
/// is an edge of the group graph, closed afterwards, and a named declaration's
/// arguments add their holds where they condition its bounds.
pub(super) struct Fields<'a> {
    pub params: &'a mut ParamSet,
    pub refs: &'a mut Vec<usize>,
}
impl HoldsRead for Fields<'_> {
    fn param(&mut self, i: u32) -> u8 {
        self.params.insert(i as usize);
        0
    }
    fn decl(&mut self, _: &TypeDecl, d: DeclId) -> u8 {
        self.refs.push(d.index());
        0
    }
    fn argument(&self, decl: &TypeDecl, i: usize) -> bool {
        decl.summary.bound_params.contains(&(i as u32))
    }
}
