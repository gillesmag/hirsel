//! Types of the check: one interner per program for declarations and signatures, and
//! a body-local overlay for the types a body makes, so bodies check independently.
//! A type parameter is `Param(i)`, the i-th generic of the definition being read; it
//! is rigid (OWN-23) and means nothing outside that definition.

use hirsel_core_ids::published::{Publisher, Table};
use hirsel_core_layout::{Scalar, Vector};
use rustc_hash::FxHashMap as HashMap;
use std::hash::BuildHasher;

pub use crate::callable::{Callable, Marks};

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct TyId(pub u32);

/// Index of a type declaration in [`crate::Program::decls`].
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct DeclId(pub u32);
impl DeclId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A parameter mode (OWN-7).
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Mode {
    View,
    Mut,
    Take,
    Bytes,
    Steps,
}

impl Mode {
    /// The mode as source writes it, a compared fact of a mode refusal (PROG-7).
    pub fn keyword(self) -> &'static str {
        match self {
            Mode::View => "view",
            Mode::Mut => "mut",
            Mode::Take => "take",
            Mode::Bytes => "bytes",
            Mode::Steps => "steps",
        }
    }
}

/// A root in a published signature or a body. Identities are local to the definition.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Root {
    Generic(u32),
    Parameter(u32),
    Local(u32),
    /// The enclosing stable declaration's region (MEM-6).
    Enclosing,
    /// A callable's invocation parameter, distinguished from lexical function
    /// parameters. Depth counts intervening callable signatures.
    CallableParameter {
        depth: u32,
        index: u32,
    },
}

#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TyKind {
    /// A type that already produced a refusal; it satisfies every check silently.
    Error,
    Never,
    Unit,
    Scalar(Scalar),
    Tuple(Vec<TyId>),
    /// An inline array with a literal length (SEM-9).
    Array(TyId, u64),
    /// A region argument, which is never an ordinary value type.
    Region(Root),
    /// A stable or scoped type with its explicit root (MEM-6, OWN-20).
    Anchored(TyId, TyId),
    /// A nominal type: a declaration and its arguments.
    Adt(DeclId, Vec<TyId>),
    /// `View[T]` (OWN-8).
    View(TyId),
    /// The i-th type parameter of the definition being read.
    Param(u32),
    /// A callable signature; parameter and result types are not environment fields.
    Fn(Vec<(Mode, TyId)>, TyId, Marks, Callable),
    /// A part of a call's expected type not fixed yet; it constrains nothing (LANG-11).
    Hole,
    /// A first-class vector (SEM-11).
    Vector(Vector),
}

/// Syntactic properties of an immutable interned type, including its arguments.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct TypeFlags(u8);
impl TypeFlags {
    const PARAM: u8 = 1;
    const HOLE: u8 = 2;
    const ERROR: u8 = 4;
    const REGION: u8 = 8;
    fn of(t: &impl TyRead, kind: &TyKind) -> Self {
        let flags = match kind {
            TyKind::Param(_) => Self::PARAM,
            TyKind::Region(Root::Generic(_)) => Self::PARAM | Self::REGION,
            TyKind::Region(_) => Self::REGION,
            TyKind::Hole => Self::HOLE,
            TyKind::Error => Self::ERROR,
            TyKind::Tuple(xs) | TyKind::Adt(_, xs) => xs.iter().fold(0, |f, &x| f | t.flags(x).0),
            TyKind::Anchored(x, r) => Self::REGION | t.flags(*x).0 | t.flags(*r).0,
            TyKind::View(x) | TyKind::Array(x, _) => t.flags(*x).0,
            TyKind::Fn(ps, r, _, _) => ps.iter().fold(t.flags(*r).0, |f, &(_, x)| f | t.flags(x).0),
            _ => 0,
        };
        Self(flags)
    }
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct TypeEntry {
    kind: TyKind,
    flags: TypeFlags,
}

// Type tables keep one entry per interned type, including every body-local type.
const _: () = {
    assert!(std::mem::size_of::<TypeEntry>() <= 40);
    assert!(std::mem::align_of::<TypeEntry>() <= 8);
};
impl TypeEntry {
    fn new(t: &impl TyRead, kind: TyKind) -> Self {
        let flags = TypeFlags::of(t, &kind);
        Self { kind, flags }
    }
}

#[derive(Debug, Default, serde::Serialize)]
pub struct Types {
    base: Option<std::sync::Arc<Types>>,
    #[serde(skip)]
    base_len: usize,
    kinds: Table<TypeEntry>,
    #[serde(skip)]
    map: hashbrown::HashTable<(TyId, u64)>,
    #[serde(skip)]
    published_answers: Option<Box<std::sync::Mutex<HashMap<TyKind, Option<TyId>>>>>,
    /// One past the largest declaration a published kind names: a kind naming
    /// a later declaration was interned after publication and is not probed.
    published_decls: u32,
}
impl Clone for Types {
    fn clone(&self) -> Self {
        let has_published = self.published_root().kinds.base_len() > 0;
        Self {
            base: self.base.clone(),
            base_len: self.base_len,
            kinds: self.kinds.clone(),
            map: self.map.clone(),
            published_answers: has_published.then(Box::default),
            published_decls: self.published_decls,
        }
    }
}
impl<'de> serde::Deserialize<'de> for Types {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Wire {
            base: Option<std::sync::Arc<Types>>,
            kinds: Table<TypeEntry>,
            published_decls: u32,
        }
        let wire: Wire = serde::Deserialize::deserialize(decoder)?;
        let base_len = wire.base.as_ref().map_or(0, |b| b.len());
        let offset = base_len + wire.kinds.base_len();
        let mut map = hashbrown::HashTable::with_capacity(wire.kinds.len() - wire.kinds.base_len());
        for (i, k) in wire.kinds.own_iter().enumerate() {
            let hash = rustc_hash::FxBuildHasher.hash_one(&k.kind);
            map.insert_unique(hash, (TyId((offset + i) as u32), hash), |&(_, hash)| hash);
        }
        Ok(Self {
            base: wire.base,
            base_len,
            kinds: wire.kinds,
            map,
            published_answers: None,
            published_decls: wire.published_decls,
        })
    }
}
impl Types {
    #[inline(always)]
    fn published_root(&self) -> &Self {
        let mut root = self;
        while let Some(base) = root.base.as_deref() {
            root = base;
        }
        root
    }
    pub fn publish(&self, writer: &mut impl Publisher) -> std::io::Result<Self> {
        self.publish_inner(writer, None)
    }
    pub fn publish_filtered(
        &self,
        writer: &mut impl Publisher,
        outward: &[bool],
        indexed: &[bool],
    ) -> std::io::Result<Self> {
        self.publish_inner(writer, Some((outward, indexed)))
    }
    fn publish_inner(
        &self,
        writer: &mut impl Publisher,
        keep: Option<(&[bool], &[bool])>,
    ) -> std::io::Result<Self> {
        let rows: Table<TypeEntry> = (0..self.len())
            .map(|i| self.entry(TyId(i as u32)).clone())
            .collect::<Vec<_>>()
            .into();
        let (out_marks, idx_marks): (Vec<bool>, Vec<bool>) = match keep {
            Some((out, idx)) => (
                (0..rows.len())
                    .map(|i| out.get(i).copied().unwrap_or(false))
                    .collect(),
                (0..rows.len())
                    .map(|i| idx.get(i).copied().unwrap_or(false))
                    .collect(),
            ),
            None => (vec![true; rows.len()], vec![true; rows.len()]),
        };
        let published_decls = rows
            .iter()
            .enumerate()
            .filter(|&(i, _)| idx_marks[i])
            .filter_map(|(_, entry)| match entry.kind {
                TyKind::Adt(d, _) => Some(d.0 + 1),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        Ok(Self {
            base: None,
            base_len: 0,
            kinds: writer.outward_keyed_table(&rows, |e| &e.kind, &out_marks, &idx_marks)?,
            map: hashbrown::HashTable::new(),
            published_answers: None,
            published_decls,
        })
    }
    pub fn new() -> Self {
        let mut t = Self::default();
        for k in [TyKind::Error, TyKind::Never, TyKind::Unit] {
            t.intern(k);
        }
        for s in Scalar::ALL {
            t.intern(TyKind::Scalar(s));
        }
        t.intern(TyKind::Hole);
        t
    }
    pub fn overlay(base: std::sync::Arc<Types>) -> Self {
        let base_len = base.len();
        let has_published = base.published_root().kinds.base_len() > 0;
        Self {
            published_answers: has_published.then(Box::default),
            published_decls: base.published_decls,
            base: Some(base),
            base_len,
            kinds: Table::default(),
            map: hashbrown::HashTable::new(),
        }
    }
    fn find_shared(&self, k: &TyKind) -> Option<TyId> {
        self.base
            .as_ref()
            .and_then(|b| b.find_interned(k, None))
            .or_else(|| self.find_published(k))
    }
    #[inline(always)]
    fn find_hashed(&self, k: &TyKind, hash: u64) -> Option<TyId> {
        self.find_interned(k, Some(hash))
            .or_else(|| self.find_published(k))
    }
    /// A kind in the published prefix. Published kinds name only the types and
    /// declarations published with them, so a kind naming a later one is
    /// absent without a probe.
    fn find_published(&self, k: &TyKind) -> Option<TyId> {
        let published = self.published_root();
        let types = published.kinds.base_len();
        if types == 0 {
            return None;
        }
        let ty = |t: &TyId| (t.0 as usize) < types;
        let named = match k {
            TyKind::Tuple(xs) => xs.iter().all(ty),
            TyKind::Array(x, _) | TyKind::View(x) => ty(x),
            TyKind::Anchored(x, r) => ty(x) && ty(r),
            TyKind::Adt(d, xs) => d.0 < self.published_decls && xs.iter().all(ty),
            TyKind::Fn(ps, r, _, _) => ty(r) && ps.iter().all(|(_, x)| ty(x)),
            TyKind::Error
            | TyKind::Never
            | TyKind::Unit
            | TyKind::Scalar(_)
            | TyKind::Region(_)
            | TyKind::Param(_)
            | TyKind::Hole
            | TyKind::Vector(_) => true,
        };
        if !named {
            return None;
        }
        if let Some(answers) = &self.published_answers {
            if let Some(&answer) = answers.lock().unwrap().get(k) {
                return answer;
            }
            let answer = published.kinds.find_published_key(k).map(TyId);
            answers.lock().unwrap().insert(k.clone(), answer);
            return answer;
        }
        published.kinds.find_published_key(k).map(TyId)
    }
    /// A kind interned in this table or its bases, not in a published prefix:
    /// an overlay asks its own clone of the base's published kinds. A loop, so
    /// every intern inlines it; the key hashes once, at the first level with kinds.
    #[inline(always)]
    fn find_interned(&self, k: &TyKind, mut hash: Option<u64>) -> Option<TyId> {
        let mut types = self;
        loop {
            if !types.map.is_empty() {
                let hash = *hash.get_or_insert_with(|| rustc_hash::FxBuildHasher.hash_one(k));
                let kinds = types.kinds.own_slice();
                let base = types.base_len + types.kinds.base_len();
                if let Some(&(id, _)) = types
                    .map
                    .find(hash, |&(id, _)| kinds[id.0 as usize - base].kind == *k)
                {
                    return Some(id);
                }
            }
            types = types.base.as_deref()?;
        }
    }
    pub fn intern(&mut self, k: TyKind) -> TyId {
        crate::cost_scope!("phase", "type interning/hashing");
        if self.map.is_empty()
            && let Some(id) = self.find_shared(&k)
        {
            return id;
        }
        let hash = rustc_hash::FxBuildHasher.hash_one(&k);
        if let Some(id) = self.find_hashed(&k, hash) {
            return id;
        }
        let id = TyId(self.len() as u32);
        self.kinds.push(TypeEntry::new(self, k));
        self.map.insert_unique(hash, (id, hash), |&(_, hash)| hash);
        id
    }
    #[inline(always)]
    fn entry(&self, t: TyId) -> &TypeEntry {
        if (t.0 as usize) < self.base_len {
            self.base.as_ref().unwrap().entry(t)
        } else {
            &self.kinds[t.0 as usize - self.base_len]
        }
    }
    #[inline(always)]
    pub fn kind(&self, t: TyId) -> &TyKind {
        &self.entry(t).kind
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.base_len + self.kinds.len()
    }
    /// The first id this table interned itself, past its base's.
    pub(crate) fn own_start(&self) -> usize {
        self.base_len
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub const ERROR: TyId = TyId(0);
pub const NEVER: TyId = TyId(1);
pub const UNIT: TyId = TyId(2);
pub fn scalar(s: Scalar) -> TyId {
    TyId(BOOL.0 + Scalar::ALL.iter().position(|&x| x == s).unwrap() as u32)
}
/// The fixed scalar identities assigned by `Types::new`.
pub(crate) fn scalar_kind(ty: TyId) -> Option<Scalar> {
    Scalar::ALL.get(ty.0.wrapping_sub(BOOL.0) as usize).copied()
}
pub const BOOL: TyId = TyId(3);
pub const HOLE: TyId = TyId(3 + Scalar::ALL.len() as u32);

#[derive(Clone, Copy, Default)]
pub(crate) struct CallSubstitution {
    pub partial: Option<TyId>,
    // A failed readiness check must not intern a partial type.
    pub known: Option<Option<TyId>>,
}

/// Recycled backing buffers for [`Local`] across bodies on a worker thread.
#[derive(Default)]
pub(crate) struct LocalScratch {
    kinds: Vec<TypeEntry>,
    map: hashbrown::HashTable<TyId>,
    layout_names: HashMap<TyId, String>,
}

/// The program's types plus the types one body makes.
pub struct Local<'a> {
    pub base: &'a Types,
    kinds: Vec<TypeEntry>,
    map: hashbrown::HashTable<TyId>,
    layout_names: Option<LayoutNames<'a>>,
    // Single-binding roots are the common repeated substitution. The memo
    // follows the arena when a nested body borrows it.
    substitution: Option<(TyId, TyId, TyId)>,
    pub(crate) call_substitution: Option<((TyId, Option<TyId>), CallSubstitution)>,
}
struct LayoutNames<'a> {
    base: &'a Types,
    decls: &'a crate::Rows<crate::decls::TypeDecl>,
    values: std::cell::RefCell<HashMap<TyId, String>>,
    shared: Option<&'a [std::sync::OnceLock<String>]>,
}
impl<'a> Local<'a> {
    pub fn new(base: &'a Types) -> Self {
        Self {
            base,
            kinds: vec![],
            map: hashbrown::HashTable::new(),
            layout_names: None,
            substitution: None,
            call_substitution: None,
        }
    }
    pub(crate) fn with_decls(
        base: &'a Types,
        decls: &'a crate::Rows<crate::decls::TypeDecl>,
    ) -> Self {
        Self {
            layout_names: Some(LayoutNames {
                base,
                decls,
                values: Default::default(),
                shared: None,
            }),
            ..Self::new(base)
        }
    }
    pub(crate) fn with_program(p: &'a crate::Program<'_>) -> Self {
        Self::with_program_scratch(p, LocalScratch::default())
    }
    pub(crate) fn with_program_scratch(p: &'a crate::Program<'_>, scratch: LocalScratch) -> Self {
        let shared = p.layout_type_names.get_or_init(|| {
            (0..p.types.len())
                .map(|_| std::sync::OnceLock::new())
                .collect()
        });
        Self {
            base: &p.types,
            kinds: scratch.kinds,
            map: scratch.map,
            layout_names: Some(LayoutNames {
                base: &p.types,
                decls: &p.decls,
                values: std::cell::RefCell::new(scratch.layout_names),
                shared: Some(shared),
            }),
            substitution: None,
            call_substitution: None,
        }
    }
    pub(crate) fn into_scratch(mut self) -> LocalScratch {
        self.kinds.clear();
        self.map.clear();
        let mut layout_names = self
            .layout_names
            .map(|n| n.values.into_inner())
            .unwrap_or_default();
        layout_names.clear();
        LocalScratch {
            kinds: self.kinds,
            map: self.map,
            layout_names,
        }
    }
    pub fn intern(&mut self, k: TyKind) -> TyId {
        crate::cost_scope!("phase", "type interning/hashing");
        let hash = rustc_hash::FxBuildHasher.hash_one(&k);
        if let Some(id) = self.base.find_hashed(&k, hash) {
            return id;
        }
        let base = self.base.len();
        if let Some(&id) = self
            .map
            .find(hash, |id| self.kinds[id.0 as usize - base].kind == k)
        {
            return id;
        }
        let id = TyId((base + self.kinds.len()) as u32);
        self.kinds.push(TypeEntry::new(self, k));
        let kinds = &self.kinds;
        self.map.insert_unique(hash, id, |id| {
            rustc_hash::FxBuildHasher.hash_one(&kinds[id.0 as usize - base].kind)
        });
        id
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.base.len() + self.kinds.len()
    }
    pub fn is_empty(&self) -> bool {
        false
    }
}

/// Read access to types, shared by the declaration pass and body checks.
pub trait TyRead {
    fn kind(&self, t: TyId) -> &TyKind;
    fn mk(&mut self, k: TyKind) -> TyId;
    fn substitute(&mut self, ty: TyId, args: &[TyId]) -> TyId
    where
        Self: Sized,
    {
        subst_at(self, ty, args, 0)
    }
    fn flags(&self, ty: TyId) -> TypeFlags
    where
        Self: Sized,
    {
        TypeFlags::of(self, self.kind(ty))
    }
    fn layout_name(&self, decls: &crate::Rows<crate::decls::TypeDecl>, ty: TyId) -> String
    where
        Self: Sized,
    {
        crate::decls::uncached_layout_name(decls, self, ty)
    }
    fn with_layout_name<R>(
        &self,
        decls: &crate::Rows<crate::decls::TypeDecl>,
        ty: TyId,
        read: impl FnOnce(std::borrow::Cow<'_, str>) -> R,
    ) -> R
    where
        Self: Sized,
    {
        read(std::borrow::Cow::Owned(self.layout_name(decls, ty)))
    }
}
impl TyRead for Types {
    #[inline(always)]
    fn flags(&self, ty: TyId) -> TypeFlags {
        self.entry(ty).flags
    }
    #[inline(always)]
    fn kind(&self, t: TyId) -> &TyKind {
        Types::kind(self, t)
    }
    fn mk(&mut self, k: TyKind) -> TyId {
        self.intern(k)
    }
}
impl TyRead for Local<'_> {
    #[inline(always)]
    fn flags(&self, ty: TyId) -> TypeFlags {
        let i = ty.0 as usize;
        if i < self.base.len() {
            self.base.flags(ty)
        } else {
            self.kinds[i - self.base.len()].flags
        }
    }
    #[inline(always)]
    fn kind(&self, t: TyId) -> &TyKind {
        let i = t.0 as usize;
        if i < self.base.len() {
            self.base.kind(t)
        } else {
            &self.kinds[i - self.base.len()].kind
        }
    }
    fn mk(&mut self, k: TyKind) -> TyId {
        self.intern(k)
    }
    fn layout_name(&self, decls: &crate::Rows<crate::decls::TypeDecl>, ty: TyId) -> String {
        self.with_layout_name(decls, ty, |name| name.into_owned())
    }
    fn substitute(&mut self, ty: TyId, args: &[TyId]) -> TyId {
        if !has_param(self, ty) {
            return ty;
        }
        if let TyKind::Param(i) | TyKind::Region(Root::Generic(i)) = self.kind(ty) {
            return args.get(*i as usize).copied().unwrap_or(ERROR);
        }
        let [arg] = args else {
            return subst_open(self, ty, args, 0);
        };
        if let Some((input, value, result)) = self.substitution
            && (input, value) == (ty, *arg)
        {
            return result;
        }
        // Only roots are memoized. The walk still shifts bound roots at the
        // depth where it replaces a parameter.
        let result = subst_open(self, ty, args, 0);
        self.substitution = Some((ty, *arg, result));
        result
    }
    fn with_layout_name<R>(
        &self,
        decls: &crate::Rows<crate::decls::TypeDecl>,
        ty: TyId,
        read: impl FnOnce(std::borrow::Cow<'_, str>) -> R,
    ) -> R {
        use std::borrow::Cow;
        let Some(cache) = self.layout_names.as_ref().filter(|cache| {
            std::ptr::eq(cache.base, self.base) && std::ptr::eq(cache.decls, decls)
        }) else {
            return read(Cow::Owned(crate::decls::uncached_layout_name(
                decls, self, ty,
            )));
        };
        if let Some(name) = cache.shared.and_then(|names| names.get(ty.0 as usize)) {
            let name = name.get_or_init(|| crate::decls::uncached_layout_name(decls, self, ty));
            return read(Cow::Borrowed(name));
        }
        let values = cache.values.borrow();
        if let Some(name) = values.get(&ty) {
            return read(Cow::Borrowed(name));
        }
        drop(values);
        let name = crate::decls::uncached_layout_name(decls, self, ty);
        cache.values.borrow_mut().insert(ty, name.clone());
        read(Cow::Owned(name))
    }
}

/// Replace `Param(i)` by `args[i]`.
pub fn subst(t: &mut impl TyRead, ty: TyId, args: &[TyId]) -> TyId {
    crate::cost_scope!("phase", "type substitution");
    if ty <= HOLE || args.is_empty() {
        return ty;
    }
    t.substitute(ty, args)
}

fn subst_at(t: &mut impl TyRead, ty: TyId, args: &[TyId], depth: u32) -> TyId {
    if !has_param(t, ty) {
        return ty;
    }
    subst_open(t, ty, args, depth)
}

fn subst_open(t: &mut impl TyRead, ty: TyId, args: &[TyId], depth: u32) -> TyId {
    match t.kind(ty).clone() {
        TyKind::Param(i) | TyKind::Region(Root::Generic(i)) => {
            let value = args.get(i as usize).copied().unwrap_or(ERROR);
            if depth == 0 {
                value
            } else {
                callable_roots(t, value, 0, RootSubstitution::Shift(depth))
            }
        }
        TyKind::Anchored(x, root) => {
            let x = subst_at(t, x, args, depth);
            let root = subst_at(t, root, args, depth);
            t.mk(TyKind::Anchored(x, root))
        }
        TyKind::Tuple(xs) => {
            let xs = xs.iter().map(|&x| subst_at(t, x, args, depth)).collect();
            t.mk(TyKind::Tuple(xs))
        }
        TyKind::Adt(d, xs) => {
            let xs = xs.iter().map(|&x| subst_at(t, x, args, depth)).collect();
            t.mk(TyKind::Adt(d, xs))
        }
        TyKind::Array(x, n) => {
            let x = subst_at(t, x, args, depth);
            t.mk(TyKind::Array(x, n))
        }
        TyKind::View(x) => {
            let x = subst_at(t, x, args, depth);
            t.mk(TyKind::View(x))
        }
        TyKind::Fn(ps, r, w, k) => {
            let ps = ps
                .iter()
                .map(|&(m, p)| (m, subst_at(t, p, args, depth + 1)))
                .collect();
            let r = subst_at(t, r, args, depth + 1);
            t.mk(TyKind::Fn(ps, r, w, k))
        }
        _ => ty,
    }
}

/// Replace the root `from` by the root type `to` (a call's Region parameter by the
/// region its argument names, MEM-6).
pub fn reroot(t: &mut impl TyRead, ty: TyId, from: Root, to: TyId) -> TyId {
    if !has_region(t, ty) {
        return ty;
    }
    match t.kind(ty).clone() {
        TyKind::Region(r) if r == from => to,
        TyKind::Anchored(x, root) => {
            let x = reroot(t, x, from, to);
            let root = reroot(t, root, from, to);
            t.mk(TyKind::Anchored(x, root))
        }
        TyKind::Tuple(xs) => {
            let xs = xs.iter().map(|&x| reroot(t, x, from, to)).collect();
            t.mk(TyKind::Tuple(xs))
        }
        TyKind::Adt(d, xs) => {
            let xs = xs.iter().map(|&x| reroot(t, x, from, to)).collect();
            t.mk(TyKind::Adt(d, xs))
        }
        TyKind::Array(x, n) => {
            let x = reroot(t, x, from, to);
            t.mk(TyKind::Array(x, n))
        }
        TyKind::View(x) => {
            let x = reroot(t, x, from, to);
            t.mk(TyKind::View(x))
        }
        TyKind::Fn(ps, r, w, k) => {
            let ps = ps
                .iter()
                .map(|&(m, p)| (m, reroot(t, p, from, to)))
                .collect();
            let r = reroot(t, r, from, to);
            t.mk(TyKind::Fn(ps, r, w, k))
        }
        _ => ty,
    }
}

/// Close a function/closure declaration's formal roots over its callable binder.
pub fn bind_callable_roots(t: &mut impl TyRead, ty: TyId) -> TyId {
    if !has_region(t, ty) {
        return ty;
    }
    callable_signature_roots(t, ty, 0, RootSubstitution::Bind)
}

/// Open only the invoked callable binder. Lexical roots and roots bound by a
/// nested returned callable remain untouched.
pub fn open_callable_roots(t: &mut impl TyRead, ty: TyId, roots: &[Option<TyId>]) -> TyId {
    if !has_region(t, ty) || roots.iter().all(Option::is_none) {
        return ty;
    }
    callable_roots(t, ty, 0, RootSubstitution::Open(roots))
}

#[derive(Clone, Copy)]
enum RootSubstitution<'a> {
    Bind,
    Open(&'a [Option<TyId>]),
    Shift(u32),
}

fn callable_roots(
    t: &mut impl TyRead,
    ty: TyId,
    depth: u32,
    operation: RootSubstitution<'_>,
) -> TyId {
    if !has_region(t, ty) {
        return ty;
    }
    match t.kind(ty) {
        TyKind::Region(Root::Parameter(index)) if matches!(operation, RootSubstitution::Bind) => {
            let index = *index;
            t.mk(TyKind::Region(Root::CallableParameter { depth, index }))
        }
        TyKind::Region(Root::CallableParameter {
            depth: bound,
            index,
        }) => match operation {
            RootSubstitution::Open(roots) if *bound == depth => {
                let value = roots.get(*index as usize).copied().flatten().unwrap_or(ty);
                if depth == 0 {
                    value
                } else {
                    callable_roots(t, value, 0, RootSubstitution::Shift(depth))
                }
            }
            RootSubstitution::Shift(amount) if *bound >= depth => {
                let root = Root::CallableParameter {
                    depth: bound + amount,
                    index: *index,
                };
                t.mk(TyKind::Region(root))
            }
            _ => ty,
        },
        TyKind::Anchored(x, r) => {
            let (x, r) = (*x, *r);
            let new_x = callable_roots(t, x, depth, operation);
            let new_r = callable_roots(t, r, depth, operation);
            if (new_x, new_r) == (x, r) {
                ty
            } else {
                t.mk(TyKind::Anchored(new_x, new_r))
            }
        }
        TyKind::Tuple(xs) | TyKind::Adt(_, xs) => {
            let len = xs.len();
            let mut changed: Option<TyKind> = None;
            for i in 0..len {
                let original = match t.kind(ty) {
                    TyKind::Tuple(xs) | TyKind::Adt(_, xs) => xs[i],
                    _ => unreachable!(
                        "the outer match verified this immutable row is a tuple or nominal application"
                    ),
                };
                let new = callable_roots(t, original, depth, operation);
                if new != original {
                    match changed.get_or_insert_with(|| t.kind(ty).clone()) {
                        TyKind::Tuple(xs) | TyKind::Adt(_, xs) => xs[i] = new,
                        _ => unreachable!(
                            "the mutable copy was cloned from the tuple or nominal application"
                        ),
                    }
                }
            }
            changed.map_or(ty, |k| t.mk(k))
        }
        TyKind::Array(x, n) => {
            let (x, n) = (*x, *n);
            let new = callable_roots(t, x, depth, operation);
            if new == x {
                ty
            } else {
                t.mk(TyKind::Array(new, n))
            }
        }
        TyKind::View(x) => {
            let x = *x;
            let new = callable_roots(t, x, depth, operation);
            if new == x {
                ty
            } else {
                t.mk(TyKind::View(new))
            }
        }
        TyKind::Fn(..) => callable_signature_roots(t, ty, depth + 1, operation),
        _ => ty,
    }
}

fn callable_signature_roots(
    t: &mut impl TyRead,
    ty: TyId,
    depth: u32,
    operation: RootSubstitution<'_>,
) -> TyId {
    let TyKind::Fn(ps, r, w, k) = t.kind(ty) else {
        unreachable!("callable-root substitution enters this helper only for a function row")
    };
    let (len, r, w, k) = (ps.len(), *r, *w, *k);
    let mut changed: Option<Vec<(Mode, TyId)>> = None;
    for i in 0..len {
        let TyKind::Fn(ps, ..) = t.kind(ty) else {
            unreachable!("the function row remains immutable while its child types are interned")
        };
        let original = ps[i].1;
        let new = callable_roots(t, original, depth, operation);
        if new != original {
            let ps = changed.get_or_insert_with(|| {
                let TyKind::Fn(ps, ..) = t.kind(ty) else {
                    unreachable!(
                        "the original function row keeps its parameters after child interning"
                    )
                };
                ps.clone()
            });
            ps[i].1 = new;
        }
    }
    let new_r = callable_roots(t, r, depth, operation);
    if changed.is_none() && new_r == r {
        return ty;
    }
    let ps = changed.unwrap_or_else(|| {
        let TyKind::Fn(ps, ..) = t.kind(ty) else {
            unreachable!(
                "the original function row's parameters are retained when only its result changed"
            )
        };
        ps.clone()
    });
    t.mk(TyKind::Fn(ps, new_r, w, k))
}

/// Whether `ty` names a type parameter anywhere.
pub fn has_hole(t: &impl TyRead, ty: TyId) -> bool {
    crate::cost_scope!("query", "has hole");
    t.flags(ty).0 & TypeFlags::HOLE != 0
}
pub fn has_param(t: &impl TyRead, ty: TyId) -> bool {
    crate::cost_scope!("query", "has parameter");
    t.flags(ty).0 & TypeFlags::PARAM != 0
}

/// Whether a part of the type has already been refused or hit a gap.
pub(crate) fn mentions_error(t: &impl TyRead, ty: TyId) -> bool {
    t.flags(ty).0 & TypeFlags::ERROR != 0
}

/// Whether `ty` mentions a region root or anchored type anywhere.
#[inline(always)]
pub(crate) fn has_region(t: &impl TyRead, ty: TyId) -> bool {
    t.flags(ty).0 & TypeFlags::REGION != 0
}

#[cfg(test)]
mod interner_tests;

#[cfg(test)]
mod callable_roots_tests;
