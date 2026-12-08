//! OWN-2's holds set, read by one walk over a type, and the parameter-position sets a
//! summary states it in. A declaration may have any number of type parameters, so a
//! position set has no width limit.

use super::*;

/// Holds bits (OWN-2). LANG-14 distinguishes communication handles from
/// other resources; rules about resources in general read both bits.
pub(crate) const H_OTHER_RESOURCE: u8 = 1;
pub(crate) const H_COMMUNICATION_HANDLE: u8 = 64;
pub const H_RESOURCE: u8 = H_OTHER_RESOURCE | H_COMMUNICATION_HANDLE;
pub const H_CAPABILITY: u8 = 2;
pub const H_SCOPED: u8 = 4;
pub const H_REGION: u8 = 8;
/// An owner without a copy contract (OWN-2).
pub const H_OPAQUE: u8 = 16;
/// A foreign handle outside its owning resource (OWN-2 and FFI-6).
pub const H_RAW_HANDLE: u8 = 32;

/// What a rigid type parameter may hold (OWN-2): every category its bounds do not
/// exclude. `plain` and `shareable` exclude resources, scoped values and region
/// references, and `shareable` also excludes raw handles. `inert` and `codec` exclude
/// every held category.
pub fn param_holds(bounds: u16) -> u8 {
    let all = H_RESOURCE | H_CAPABILITY | H_SCOPED | H_REGION | H_OPAQUE | H_RAW_HANDLE;
    if bounds & (CODEC | INERT) != 0 {
        0
    } else if bounds & SHAREABLE != 0 {
        H_CAPABILITY
    } else if bounds & (PLAIN | SHAREABLE) != 0 {
        all & !(H_RESOURCE | H_SCOPED | H_REGION | H_OPAQUE)
    } else {
        all
    }
}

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
        // The environment is erased from the callable type. Its capture mask
        // permits communication handles but no other resource or authority.
        TyKind::Fn(_, _, _, Callable::Own | Callable::OwnSend) => H_OPAQUE | H_COMMUNICATION_HANDLE,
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
struct Fields<'a> {
    params: &'a mut ParamSet,
    refs: &'a mut Vec<usize>,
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

impl Program<'_> {
    /// Holds sets: types that name each other through any field form a group, and each
    /// member holds the group's union (OWN-2). The same graph propagates drop admission.
    pub(super) fn holds(&mut self) {
        let base = self.decls.base_len();
        let n = self.decls.len() - base;
        let mut facts = vec![[0, 0]; n];
        let mut refs: Vec<Vec<usize>> = vec![vec![]; n];
        for d in base..self.decls.len() {
            let decl = &self.decls[d];
            let mut params = ParamSet::default();
            let mut admits_below = false;
            let mut h = match decl.role {
                Some(role) => role.holds(),
                None => match decl.repr {
                    Repr::Resource => H_OTHER_RESOURCE,
                    Repr::Scoped => H_SCOPED,
                    Repr::Region => H_REGION,
                    Repr::Own => 0,
                },
            };
            if decl.role.is_some() {
                // A built-in holds what its arguments hold: `List[T]` holds a resource
                // when `T` does, so MEM-17 and LANG-14 also check `T`.
                if decl.role != Some(Role::FlowEndpoint) {
                    params = ParamSet::first(decl.generics.len());
                }
            } else {
                let mut fields = Fields {
                    params: &mut params,
                    refs: &mut refs[d - base],
                };
                for f in decl.all_fields() {
                    h |= holds_of(&self.decls, &self.types, f.ty, &mut fields);
                }
            }
            refs[d - base].retain_mut(|other| {
                if *other < base {
                    // A base row's raw-handle bit reaches this program's rows
                    // only through `mark_raw_handle_summaries`, which stops at
                    // owning resources (FFI-6). Folding it here would mark an
                    // owning resource of a published `foreign.Ptr` as raw.
                    h |= self.decls[*other].summary.holds & !H_RAW_HANDLE;
                    admits_below |= self.decls[*other].summary.drop_admits;
                    false
                } else {
                    *other -= base;
                    true
                }
            });
            let admits = u8::from(
                admits_below
                    || decl
                        .finalizer
                        .is_some_and(|f| !self.fns[f as usize].noalloc),
            );
            facts[d - base] = [h, admits];
            self.decls[d].summary.holds_params = params;
        }
        // OWN-4 `noalloc_drop` closes the same graph over each row's finalizer.
        for (i, [holds, admits]) in close_facts(&refs, facts).into_iter().enumerate() {
            let summary = &mut self.decls[base + i].summary;
            summary.holds = holds;
            summary.drop_admits = admits != 0;
        }
    }
}

/// Each row's facts with those of every row it reaches. A cycle shares their union.
pub(crate) fn close_facts<const N: usize>(
    refs: &[Vec<usize>],
    facts: Vec<[u8; N]>,
) -> Vec<[u8; N]> {
    let n = refs.len();
    let mut walk = Tarjan {
        index: vec![usize::MAX; n],
        low: vec![0; n],
        stack_slot: vec![0; n],
        stack: Vec::new(),
        next: 0,
        refs,
        facts,
    };
    for row in 0..n {
        if walk.index[row] == usize::MAX {
            walk.visit(row);
        }
    }
    walk.facts
}

struct Tarjan<'a, const N: usize> {
    index: Vec<usize>,
    low: Vec<usize>,
    /// One-based position on the stack, or zero once the row is closed.
    stack_slot: Vec<usize>,
    stack: Vec<usize>,
    next: usize,
    refs: &'a [Vec<usize>],
    facts: Vec<[u8; N]>,
}

impl<const N: usize> Tarjan<'_, N> {
    fn visit(&mut self, v: usize) {
        self.index[v] = self.next;
        self.low[v] = self.next;
        self.next += 1;
        self.stack.push(v);
        self.stack_slot[v] = self.stack.len();
        for &w in &self.refs[v] {
            if self.index[w] == usize::MAX {
                self.visit(w);
                self.low[v] = self.low[v].min(self.low[w]);
            } else if self.stack_slot[w] != 0 {
                self.low[v] = self.low[v].min(self.index[w]);
            }
        }
        if self.low[v] != self.index[v] {
            return;
        }

        let start = self.stack_slot[v] - 1;
        let mut union = [0; N];
        for &member in &self.stack[start..] {
            merge(&mut union, self.facts[member]);
            for &w in &self.refs[member] {
                // Outgoing edges reach either this component or a closed one.
                if self.stack_slot[w] == 0 {
                    merge(&mut union, self.facts[w]);
                }
            }
        }
        for member in self.stack.drain(start..) {
            self.stack_slot[member] = 0;
            self.facts[member] = union;
        }
    }
}

fn merge<const N: usize>(into: &mut [u8; N], facts: [u8; N]) {
    for (out, fact) in into.iter_mut().zip(facts) {
        *out |= fact;
    }
}
