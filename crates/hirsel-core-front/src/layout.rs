//! Shapes for `hirsel_core_layout::compute`. A declaration with no parameters gets its
//! recipe once, with the closed types it holds inline; a body module's type table
//! (`Module::types`) gets one row per closed type its signatures and values use,
//! instances of generic declarations included (FORM v1b: `Option` and `Result` are
//! ordinary variant rows, one per instantiation).

use crate::Program;
use crate::decls::{DeclBody, LayoutKinds, Repr, Role};
use crate::types::*;
use hirsel_core_layout::{
    Body, Carried, Case, Field, FieldTy, FuncRef, Handle, LayoutError, Recipe, RecipeRow,
    Repr as LRepr, Row, Scalar, Shape, Ty, TypeRef, compute,
};
use rustc_hash::FxHashMap as HashMap;

/// One canonical layout identity (FORM #109) has one row. Reserve before filling
/// references, so recursive shapes use this same operation as ordinary shapes,
/// template substitution and imported argument closures.
pub(crate) type ShapeNames = HashMap<String, TypeRef>;

/// A checked program's layout recipes, owned by canonical shape name. Body
/// modules bind the recipe's operands to their own shape and function rows.
#[derive(Default)]
pub(crate) struct RecipeLayouts(HashMap<String, RecipeLayout>);

struct RecipeLayout {
    /// The recipe with each row it names numbered by its slot in `rows`, and the
    /// finalizer of the module that built it. One that names no row is shared by
    /// every module whose row has its finalizer.
    recipe: RecipeRow,
    rows: Vec<String>,
}

impl RecipeLayouts {
    pub(crate) fn resolve(
        &mut self,
        shapes: &[Row],
        names: &ShapeNames,
        row: TypeRef,
        make: &dyn Fn() -> Result<Recipe, LayoutError>,
    ) -> Result<RecipeRow, LayoutError> {
        let shape = &shapes[row.index()];
        if let Some(layout) = self.0.get(&shape.name) {
            let finalized = |r: &Recipe| {
                r.drop
                    .as_ref()
                    .is_none_or(|d| d.finalizer == shape.finalizer)
            };
            if layout.rows.is_empty() && finalized(&layout.recipe) {
                return Ok(RecipeRow::clone(&layout.recipe));
            }
            let mut recipe = Recipe::clone(&layout.recipe);
            recipe.map_refs(|r| names[&layout.rows[r.index()]]);
            if let Some(drop) = &mut recipe.drop {
                drop.finalizer = shape.finalizer;
            }
            return Ok(RecipeRow::new(recipe));
        }
        let result = RecipeRow::new(make()?);
        let mut rows = vec![];
        let recipe = if result.names_row() {
            let mut recipe = Recipe::clone(&result);
            recipe.map_refs(|r| {
                let slot = TypeRef(rows.len() as u32);
                rows.push(shapes[r.index()].name.clone());
                slot
            });
            RecipeRow::new(recipe)
        } else {
            RecipeRow::clone(&result)
        };
        self.0
            .insert(shape.name.clone(), RecipeLayout { recipe, rows });
        Ok(result)
    }
}

pub(crate) fn intern_shape(
    shapes: &mut Vec<Row>,
    names: &mut ShapeNames,
    shape: Shape,
) -> (TypeRef, bool) {
    hirsel_core_layout::intern_shape(shapes, names, shape.name.clone(), Row::new(shape))
}

/// A shape table being extended. A module publishes canonical row names. A temporary
/// table used only for recipes names rows by the interned types in its arena.
pub(crate) struct Shapes<'p, T: TyRead> {
    pub decls: &'p crate::Rows<crate::decls::TypeDecl>,
    pub types: &'p mut T,
    pub shapes: &'p mut Vec<Row>,
    pub of: &'p mut ShapeNames,
    /// A body module's table: a finalizer or clone body names a function row this
    /// table cannot name yet, so it is left to [`Self::hooks`].
    pub module: bool,
    /// The rows whose hook `.1` is the program's function `.2` at the type's arguments
    /// `.3` (its instance when the type is generic), for the caller to name.
    pub hooks: Vec<(TypeRef, Hook, u32, Vec<TyId>)>,
    /// The core types whose codec maker is std's ([`crate::Program::structural_codecs`]).
    pub codecs: &'p crate::StructuralCodecs,
    /// Closed codec tuples get their hook even when no source call requests it.
    pub tuple_codecs: Vec<(TypeRef, TyId)>,
    pub key_codecs: Vec<(TypeRef, TyId)>,
    pub kinds: LayoutKinds,
}

/// A row's declared function: its finalizer (`Shape::finalizer`), its clone body
/// (`Shape::clone`) or its derived codec maker (`Shape::codec`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Hook {
    Finalizer,
    Clone,
    Codec,
}

impl<T: TyRead> Shapes<'_, T> {
    fn with_name<R>(&self, ty: TyId, read: impl FnOnce(std::borrow::Cow<'_, str>) -> R) -> R {
        if self.module {
            return crate::decls::with_layout_name(self.decls, &*self.types, ty, read);
        }
        // Keep declaration names for layout diagnostics. Structural rows are internal
        // to this table, and expanding their spelling would unfold the type DAG.
        let name = match self.types.kind(ty) {
            TyKind::Adt(d, args) if args.is_empty() => self.decls[d.index()].path.to_string(),
            _ => format!("#{}", ty.0),
        };
        read(std::borrow::Cow::Owned(name))
    }

    /// The codec hook of the row `r` of the closed type `ty`, `d` at `args`, when `d` is
    /// a core type whose maker is std's (List, Map, Option, Result) and `ty` is `codec`:
    /// that maker at `args`, named by the caller ([`Self::hooks`]), so `of` through a
    /// generic body reaches it at the instance's argument row. Every such row of a body
    /// module gets it here, since a closed row's hook is part of it in the closure hash. A
    /// row holding a parameter gets one where an instance asks for it (body/mod.rs
    /// `structural_codec`); closed tuple components carry their derived hooks too. A body
    /// naming a closed row whose closure another body built copies that closure, hooks
    /// included, numbered after its own rows (body/row_closures.rs): the rows this builds.
    fn structural_codec(
        &mut self,
        r: TypeRef,
        d: DeclId,
        ty: TyId,
        args: &[TyId],
    ) -> Option<FuncRef> {
        let (maker, args) = self.codecs.maker(&*self.types, d, args)?;
        if !self.module
            || has_param(&*self.types, ty)
            || crate::decls::missing_bounds(self.decls, &*self.types, ty, &[], crate::decls::CODEC)
                != 0
        {
            return None;
        }
        self.hooks.push((r, Hook::Codec, maker, args));
        Some(FuncRef(u32::MAX))
    }
    /// Whether `ty`'s declaration gives it `send` when every type argument is `send`
    /// (CONC-2). It names the declaration only, so a generic row and each of its
    /// instances agree; the layout crate checks the arguments through the fields.
    fn declares_send(&self, ty: TyId) -> bool {
        let TyKind::Adt(d, _) = *self.types.kind(ty) else {
            return true;
        };
        crate::decls::permits_send(&self.decls[d.index()])
    }

    fn queue_product_codec(&mut self, row: TypeRef, ty: TyId) {
        if self.module
            && !self.codecs.rows_empty()
            && !has_param(&*self.types, ty)
            && crate::decls::has_bounds(self.decls, &*self.types, ty, &[]) & crate::decls::CODEC
                != 0
        {
            self.tuple_codecs.push((row, ty));
        }
    }
    /// The shape of a closed type held inline, or None when the layout crate has no
    /// field type for some part of it (recorded as a gap by the caller).
    pub fn shape(&mut self, ty: TyId) -> Option<TypeRef> {
        crate::cost_scope!("query", "shape lookup");
        // A view is held as its type's own bytes (FORM #56); an anchor only bounds where
        // a value may go.
        if let TyKind::Anchored(x, _) | TyKind::View(x) = *self.types.kind(ty) {
            return self.shape(x);
        }
        let name = match self.with_name(ty, |name| {
            self.of
                .get(name.as_ref())
                .copied()
                .ok_or_else(|| name.into_owned())
        }) {
            Ok(row) => return Some(row),
            Err(name) => name,
        };
        // Reserve the index first: a field reaching this type through an indirection
        // (`List[Tree]` in `Tree`) names it before its body is known.
        let (r, _) = intern_shape(
            self.shapes,
            self.of,
            Shape {
                name,
                repr: LRepr::Own,
                carried: carried(self.decls, &*self.types, ty).unwrap_or(Carried::Address),
                body: Body::Record(vec![]),
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            },
        );
        Row::make_mut(&mut self.shapes[r.index()]).send = self.declares_send(ty);
        if self.module
            && !has_param(&*self.types, ty)
            && crate::body::ordered_codec::composite(self.decls, self.types, ty)
        {
            self.key_codecs.push((r, ty));
        }
        let (repr, body, finalizer, held) = match self.types.kind(ty).clone() {
            TyKind::Scalar(s) => (
                LRepr::Own,
                Body::Record(vec![Field {
                    name: "0".into(),
                    ty: FieldTy::Scalar(s),
                }]),
                None,
                Some(FieldTy::Scalar(s)),
            ),
            // A rigid parameter is an opaque owned place until materialization.
            // A non-plain placeholder keeps every potential owner/drop edge alive;
            // the concrete shape replaces it before any execution.
            TyKind::Param(_) if self.module => (
                LRepr::Own,
                record(vec![(
                    "opaque",
                    FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))),
                )]),
                None,
                None,
            ),
            // `Never` has size 0 (core.md, built-in types), as unit does.
            TyKind::Unit | TyKind::Never => (LRepr::Own, Body::Record(vec![]), None, None),
            TyKind::Fn(_, _, _, callable) => {
                let callable_field = self.field(ty)?;
                (
                    if matches!(callable, Callable::Scoped | Callable::ScopedView) {
                        LRepr::Scoped
                    } else {
                        LRepr::Own
                    },
                    record(vec![("callable", callable_field.clone())]),
                    None,
                    Some(callable_field),
                )
            }
            // A holder writes an array of a plain or owned element as the array; of
            // any other element, nothing (`field`'s rule), so ask it.
            TyKind::Array(x, n) => {
                self.queue_product_codec(r, ty);
                let array = FieldTy::Array(Box::new(self.field(x)?), n);
                let body = Body::Record(vec![Field {
                    name: "0".into(),
                    ty: array,
                }]);
                (LRepr::Own, body, None, self.field(ty))
            }
            TyKind::Tuple(xs) => {
                self.queue_product_codec(r, ty);
                let mut fields = vec![];
                for (i, x) in xs.into_iter().enumerate() {
                    fields.push(Field {
                        name: i.to_string(),
                        ty: self.field(x)?,
                    });
                }
                (
                    if self.kinds.get(self.decls, self.types, ty) == crate::Kind::Scoped {
                        LRepr::Scoped
                    } else {
                        LRepr::Own
                    },
                    Body::Record(fields),
                    None,
                    None,
                )
            }
            TyKind::Adt(d, args) => {
                let decls = self.decls;
                let decl = &decls[d.index()];
                // Core storage hooks also apply to built-in carriers, whose body
                // below is supplied by the form rather than source fields.
                Row::make_mut(&mut self.shapes[r.index()]).clone = match decl.clone_body {
                    Some(f) if self.module => {
                        self.hooks.push((r, Hook::Clone, f, args.clone()));
                        Some(FuncRef(u32::MAX))
                    }
                    Some(_) => Some(FuncRef(d.0)),
                    None => None,
                };
                match decl.role {
                    // The core collections' carriers (message.core: `own "String"`).
                    Some(Role::String) => {
                        let bytes = FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8)));
                        let held = Some(bytes.clone());
                        let body = record(vec![("bytes", bytes)]);
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    Some(Role::FrozenBytes) => {
                        let body = record(vec![("bytes", FieldTy::FrozenBytes)]);
                        return self.fill(
                            r,
                            ty,
                            LRepr::Own,
                            body,
                            None,
                            Some(FieldTy::FrozenBytes),
                        );
                    }
                    Some(Role::List) => {
                        let items = FieldTy::Seq(Box::new(self.field(args[0])?));
                        let held = Some(items.clone());
                        let body = record(vec![("items", items)]);
                        Row::make_mut(&mut self.shapes[r.index()]).codec =
                            self.structural_codec(r, d, ty, &args);
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    Some(Role::Columns) => {
                        let items = FieldTy::Columns(Box::new(self.field(args[0])?));
                        let held = Some(items.clone());
                        let body = record(vec![("items", items)]);
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    Some(Role::ForeignHandle) => {
                        let body = record(vec![("handle", FieldTy::Scalar(Scalar::U64))]);
                        return self.fill(r, ty, LRepr::Own, body, None, None);
                    }
                    Some(Role::Map) => {
                        let entries = self.map_field(&args)?;
                        Row::make_mut(&mut self.shapes[r.index()]).codec =
                            self.structural_codec(r, d, ty, &args);
                        return self.fill(
                            r,
                            ty,
                            LRepr::Own,
                            record(vec![("entries", entries)]),
                            None,
                            None,
                        );
                    }
                    // A cell owns one boxed `T` (MEM-29).
                    Some(Role::Cell) => {
                        let node = FieldTy::Box(self.shape(args[0])?);
                        let body = record(vec![("node", node)]);
                        return self.fill(r, ty, LRepr::Own, body, None, None);
                    }
                    // Compact text or a span held as a value: a region reference to
                    // compact data in its region (core.md), plain. The locator names
                    // what it locates (FORM #63), so key, equality and order read it.
                    Some(
                        Role::Text
                        | Role::FixedSpan
                        | Role::SeqSpan
                        | Role::IndexedSpan
                        | Role::SeqIndex,
                    ) => {
                        let at = self.field(ty)?;
                        let held = Some(at.clone());
                        return self.fill(r, ty, LRepr::Own, record(vec![("at", at)]), None, held);
                    }
                    // A span builder held as a value: its region blob and its region
                    // (MEM-3); the blob lives in the region, so cleaning does nothing.
                    // A stream builder (MEM-4) is its blob, the root's offset, the bytes
                    // used, its region and the blob's payer entry (for `finish_trim`);
                    // a child is its destination's identity and its offset. Plain words.
                    // A writer held as a value: the pointer to its frame in the build
                    // (MEM-4), scoped and never cleaned.
                    Some(Role::Writer | Role::Dest) => {
                        let body = record(vec![("frame", FieldTy::Borrow)]);
                        return self.fill(r, ty, LRepr::Scoped, body, None, Some(FieldTy::Borrow));
                    }
                    Some(role @ (Role::SpanBuilder | Role::Builder | Role::Child)) => {
                        let k = if role == Role::Builder { 5 } else { 2 };
                        let words = FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U64)), k);
                        let held = Some(words.clone());
                        let body = record(vec![("words", words)]);
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    // A box or counted reference held as a value: its one pointer field,
                    // cleaned by the recipe (freed, or released, MEM-15/16).
                    Some(role @ (Role::Box | Role::Rc | Role::Arc | Role::Shared)) => {
                        let to = self.shape(args[0])?;
                        let field = match role {
                            Role::Box => FieldTy::Box(to),
                            Role::Rc => FieldTy::Rc(to),
                            Role::Shared => FieldTy::Shared(to),
                            _ => FieldTy::Arc(to),
                        };
                        let held = Some(field.clone());
                        let body = record(vec![("node", field)]);
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    // A provider handle's carrier: its one handle field, cleaned by the
                    // runtime (closing a channel side, abandoning a task, MEM-24).
                    Some(role) if let Some(handle) = role.owned_handle() => {
                        let body = record(vec![("handle", FieldTy::Handle(handle))]);
                        let held = Some(FieldTy::Handle(handle));
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    // A capability, Args, Unique, Site or StaticFn: one plain word,
                    // never cleaned by the holder. StaticFn is carried in CoreIR as a
                    // pointer because it is directly callable; its physical width stays
                    // one word.
                    _ if handle(decl)
                        || matches!(
                            decl.role,
                            Some(Role::Unique | Role::Site | Role::StaticFn | Role::FlowEndpoint)
                        ) =>
                    {
                        let field = if decl.role == Some(Role::Capability) {
                            FieldTy::Handle(Handle::Capability)
                        } else {
                            FieldTy::Scalar(Scalar::U64)
                        };
                        let body = record(vec![("handle", field.clone())]);
                        let held = Some(field);
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    Some(_) => return None,
                    None => {}
                }
                if decl.summary.cycle {
                    return None;
                }
                // A compact value is held like `Text`: its locator of the
                // compact row (FORM #65), which every compact context names instead.
                if decl.repr == Repr::Region {
                    let at = FieldTy::Locator(Box::new(FieldTy::Inline(self.compact(ty)?)));
                    let held = Some(at.clone());
                    return self.fill(r, ty, LRepr::Own, record(vec![("at", at)]), None, held);
                }
                let repr = match decl.repr {
                    // Option and Result follow their arguments' kind (OWN-3): over a
                    // view they are scoped, and hold the view as a borrow.
                    Repr::Own
                        if decl.structural
                            && args.iter().any(|&a| {
                                self.kinds.get(self.decls, self.types, a) == crate::Kind::Scoped
                            }) =>
                    {
                        LRepr::Scoped
                    }
                    Repr::Own => LRepr::Own,
                    Repr::Resource => LRepr::Resource,
                    Repr::Scoped => LRepr::Scoped,
                    Repr::Region => unreachable!("region values have a compact or built-in layout"),
                };
                let body = self.body(decl, &args, false)?;
                // A body module names the function row once the emitter has one.
                let mut hook = |kind, f: Option<u32>| match f {
                    Some(f) if self.module => {
                        self.hooks.push((r, kind, f, args.clone()));
                        Some(FuncRef(u32::MAX))
                    }
                    Some(_) => Some(FuncRef(d.0)),
                    None => None,
                };
                let finalizer = hook(Hook::Finalizer, decl.finalizer);
                let codec = hook(Hook::Codec, decl.codec().and_then(|c| c.maker));
                Row::make_mut(&mut self.shapes[r.index()]).codec = codec;
                if codec.is_none() {
                    Row::make_mut(&mut self.shapes[r.index()]).codec =
                        self.structural_codec(r, d, ty, &args);
                }
                Row::make_mut(&mut self.shapes[r.index()]).grant = decl.grant;
                (repr, body, finalizer, None)
            }
            _ => return None,
        };
        self.fill(r, ty, repr, body, finalizer, held)
    }
    /// The compact row of the compact type `ty` (FORM #65), named
    /// `compact <canonical>`: its fields encoded in the blob (MEM-9).
    fn compact(&mut self, ty: TyId) -> Option<TypeRef> {
        let name = self.with_name(ty, |name| format!("compact {name}"));
        if let Some(&r) = self.of.get(&name) {
            return Some(r);
        }
        let TyKind::Adt(d, args) = self.types.kind(ty).clone() else {
            return None;
        };
        let decls = self.decls;
        let decl = &decls[d.index()];
        // A structural `Option` inside compact data (only of a link) is as wide as any
        // container: its one link word takes the container's width.
        let width = match decl.compact {
            Some(w) => w,
            None if decl.structural => hirsel_core_layout::Width::U64,
            None => return None,
        };
        let (r, _) = intern_shape(
            self.shapes,
            self.of,
            Shape {
                name,
                repr: LRepr::Compact(width),
                carried: Carried::Address,
                body: Body::Record(vec![]),
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            },
        );
        Row::make_mut(&mut self.shapes[r.index()]).send = self.declares_send(ty);
        let body = self.body(decl, &args, true)?;
        Row::make_mut(&mut self.shapes[r.index()]).body = body;
        Some(r)
    }
    /// The row a compact context names for `ty`: a compact type's compact row.
    fn compact_or_shape(&mut self, ty: TyId) -> Option<TypeRef> {
        match *self.types.kind(ty) {
            TyKind::Adt(d, _)
                if self.decls[d.index()].repr == Repr::Region
                    && self.decls[d.index()].compact.is_some() =>
            {
                self.compact(ty)
            }
            TyKind::Anchored(x, _) | TyKind::View(x) => self.compact_or_shape(x),
            _ => self.shape(ty),
        }
    }
    /// A declaration's fields at `args`, each as a compact context when `compact`.
    fn body(
        &mut self,
        decl: &crate::decls::TypeDecl,
        args: &[TyId],
        compact: bool,
    ) -> Option<Body> {
        let map = |fs: &[crate::decls::FieldDecl], s: &mut Self| {
            let mut out = vec![];
            for f in fs {
                let fty = subst(s.types, f.ty, args);
                out.push(Field {
                    name: f.name.clone(),
                    ty: s.field_in(fty, compact)?,
                });
            }
            Some(out)
        };
        Some(match &decl.body {
            DeclBody::Record(fs) => Body::Record(map(fs, self)?),
            DeclBody::Variant(cs) => {
                let mut cases = vec![];
                for c in cs {
                    cases.push(Case {
                        name: c.name.clone(),
                        fields: map(&c.fields, self)?,
                    });
                }
                Body::Variant(cases)
            }
            DeclBody::Alias(_) => return None,
        })
    }
    /// Finish `ty`'s row `r`. `held` is how a holder writes a field of `ty` when that
    /// is not `Inline(r)`, which a substituted generic row writes the same (FORM #109).
    /// Each branch of [`Self::shape`] states it from the field it built, so it is not
    /// derived again per row: it is [`Self::field`] of `ty` (asserted in checked builds).
    fn fill(
        &mut self,
        r: TypeRef,
        ty: TyId,
        repr: LRepr,
        body: Body,
        finalizer: Option<FuncRef>,
        held: Option<FieldTy>,
    ) -> Option<TypeRef> {
        let shape = Row::make_mut(&mut self.shapes[r.index()]);
        shape.repr = repr;
        shape.body = body;
        shape.finalizer = finalizer;
        word_carriage(self.shapes, r.index());
        #[cfg(debug_assertions)]
        {
            let rows = self.shapes.len();
            let derived = match self.field(ty) {
                Some(FieldTy::Inline(x)) if x == r => None,
                derived => derived,
            };
            assert_eq!(held, derived, "held of {}", self.shapes[r.index()].name);
            assert_eq!(rows, self.shapes.len(), "deriving held adds no row");
        }
        #[cfg(not(debug_assertions))]
        let _ = ty;
        Row::make_mut(&mut self.shapes[r.index()]).held = held;
        Some(r)
    }
    /// Forget the rows from `mark` on: a type whose parts do not all map leaves no
    /// partial rows behind.
    pub fn truncate(&mut self, mark: usize) {
        self.shapes.truncate(mark);
        self.of.retain(|_, r| (r.0 as usize) < mark);
        self.hooks.retain(|(r, ..)| (r.0 as usize) < mark);
        self.tuple_codecs.retain(|(r, _)| (r.0 as usize) < mark);
        self.key_codecs.retain(|(r, _)| (r.0 as usize) < mark);
    }

    /// The table block of a `SeqIndex` of `elem` (MEM-12, MEM-24): the sequence's
    /// locator at 0, the count at 16, then `count` u64 offsets of each element from
    /// the span's first element byte, at 24 (outside the row, inside the block,
    /// which is charged round8(24 + 8 count)). Hash, equality and order read the
    /// row: the located sequence, and the count it determines.
    fn seq_index_block(&mut self, ty: TyId, elem: TyId) -> Option<TypeRef> {
        let name = if self.module {
            format!(
                "{} block",
                crate::decls::canonical(self.decls, &*self.types, ty)
            )
        } else {
            self.with_name(ty, |name| format!("{name} block"))
        };
        if let Some(&r) = self.of.get(&name) {
            return Some(r);
        }
        let seq = FieldTy::Locator(Box::new(FieldTy::SeqSpan(Box::new(
            self.field_in(elem, true)?,
        ))));
        let (r, _) = intern_shape(
            self.shapes,
            self.of,
            Shape {
                name,
                repr: LRepr::Region,
                carried: Carried::Address,
                body: record(vec![("seq", seq), ("count", FieldTy::Scalar(Scalar::U64))]),
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            },
        );
        Some(r)
    }
    fn map_field(&mut self, args: &[TyId]) -> Option<FieldTy> {
        let (k, v) = (self.field(args[0])?, self.field(args[1])?);
        Some(FieldTy::Map(Box::new(k), Box::new(v)))
    }
    pub(crate) fn field(&mut self, ty: TyId) -> Option<FieldTy> {
        self.field_in(ty, false)
    }

    fn field_in(&mut self, ty: TyId, compact: bool) -> Option<FieldTy> {
        Some(match self.types.kind(ty) {
            TyKind::Scalar(s) => FieldTy::Scalar(*s),
            TyKind::Anchored(x, _) => self.field_in(*x, compact)?,
            TyKind::Adt(d, args) => match self.decls[d.index()].role {
                Some(Role::Box) => FieldTy::Box(self.shape(args[0])?),
                Some(Role::Rc) => FieldTy::Rc(self.shape(args[0])?),
                Some(Role::Arc) => FieldTy::Arc(self.shape(args[0])?),
                Some(Role::Shared) => FieldTy::Shared(self.shape(args[0])?),
                Some(Role::List) => FieldTy::Seq(Box::new(self.field(args[0])?)),
                Some(Role::Columns) => FieldTy::Columns(Box::new(self.field(args[0])?)),
                Some(Role::String) => FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))),
                Some(Role::FrozenBytes) => FieldTy::FrozenBytes,
                Some(Role::Map | Role::Cell) => FieldTy::Inline(self.shape(ty)?),
                Some(Role::StaticFn | Role::FlowEndpoint) => FieldTy::Scalar(Scalar::U64),
                Some(Role::Capability) => FieldTy::Handle(Handle::Capability),
                Some(Role::ForeignHandle) => FieldTy::Inline(self.shape(ty)?),
                _ if handle(&self.decls[d.index()]) => FieldTy::Scalar(Scalar::U64),
                Some(role) if let Some(handle) = role.owned_handle() => FieldTy::Handle(handle),
                Some(Role::Text) => {
                    if compact {
                        FieldTy::Text
                    } else {
                        FieldTy::Locator(Box::new(FieldTy::Text))
                    }
                }
                Some(Role::FixedSpan) => {
                    let span = FieldTy::FixedSpan(Box::new(self.field_in(args[0], true)?));
                    if compact {
                        span
                    } else {
                        FieldTy::Locator(Box::new(span))
                    }
                }
                Some(Role::SeqSpan) => {
                    let span = FieldTy::SeqSpan(Box::new(self.field_in(args[0], true)?));
                    if compact {
                        span
                    } else {
                        FieldTy::Locator(Box::new(span))
                    }
                }
                Some(Role::IndexedSpan) => {
                    let span = FieldTy::IndexedSpan(Box::new(self.field_in(args[0], true)?));
                    if compact {
                        span
                    } else {
                        FieldTy::Locator(Box::new(span))
                    }
                }
                // A SeqIndex is held by its table block, a fixed-layout region value
                // (MEM-12, FORM M14).
                Some(Role::SeqIndex) => FieldTy::RegionRef(self.seq_index_block(ty, args[0])?),
                Some(Role::Link) if compact => FieldTy::Link(self.compact_or_shape(args[0])?),
                // A view field is the viewed type's own bytes, cleaned by nobody (FORM #56).
                Some(Role::View) => view_field(self.field_in(args[0], compact)?),
                Some(Role::Dest | Role::Writer) => FieldTy::Borrow,
                Some(Role::Child | Role::SpanBuilder) => {
                    FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U64)), 2)
                }
                Some(Role::Builder) => FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U64)), 5),
                Some(Role::Unique | Role::Site) => FieldTy::Scalar(Scalar::U64),
                Some(_) => return None,
                None if compact
                    && self.decls[d.index()].structural
                    && crate::decls::is_core_prelude(&self.decls[d.index()].path, &["Option"]) =>
                {
                    // MEM-10's optional link is a compact variant of its own, whose empty
                    // case is the link's zero distance (a niche the layout assigns).
                    match self.types.kind(args[0]) {
                        TyKind::Adt(link, _)
                            if self.decls[link.index()].role == Some(Role::Link) =>
                        {
                            FieldTy::Inline(self.compact(ty)?)
                        }
                        _ => FieldTy::Inline(self.shape(ty)?),
                    }
                }
                None if self.decls[d.index()].repr == Repr::Region
                    && self.decls[d.index()].compact.is_some() =>
                {
                    let k = FieldTy::Inline(self.compact(ty)?);
                    if compact {
                        k
                    } else {
                        FieldTy::Locator(Box::new(k))
                    }
                }
                None => FieldTy::Inline(self.shape(ty)?),
            },
            TyKind::Array(x, n) => {
                // A body template's parameter is bounded at its instance, whose array
                // row and holders' fields are then the same (FORM #109).
                if !matches!(
                    (self.kinds.get(self.decls, self.types, *x), self.module),
                    (crate::Kind::Plain | crate::Kind::Own, _) | (crate::Kind::Generic, true)
                ) {
                    return None;
                }
                let n = *n;
                FieldTy::Array(Box::new(self.field(*x)?), n)
            }
            TyKind::Tuple(_) | TyKind::Unit | TyKind::Never => FieldTy::Inline(self.shape(ty)?),
            TyKind::Param(_) if self.module => FieldTy::Inline(self.shape(ty)?),
            TyKind::View(x) => view_field(self.field_in(*x, compact)?),
            TyKind::Fn(_, _, _, callable) => match callable {
                Callable::Plain => FieldTy::Fn,
                Callable::Own | Callable::OwnSend => FieldTy::OwnFn,
                Callable::Scoped | Callable::ScopedView => FieldTy::Borrow,
            },
            _ => return None,
        })
    }
}

/// A variant row whose bytes are one scalar word is carried as that word (FORM #78);
/// layout's `word` decides. Every other row keeps the type rule's [`carried`]. A
/// substituted generic row is decided again once its payload is known.
pub(crate) fn word_carriage(shapes: &mut [Row], row: usize) {
    crate::cost_scope!("phase", "layout/word carriage");
    if matches!(shapes[row].body, Body::Variant(_)) {
        let carried = hirsel_core_layout::word(shapes, &shapes[row])
            .map_or(Carried::Address, |s| Carried::Value(Ty::Scalar(s)));
        Row::make_mut(&mut shapes[row]).carried = carried;
    }
}

/// The field holding a view of a value held as `inner`: its bytes again when `inner`
/// already is a view.
pub(crate) fn view_field(inner: FieldTy) -> FieldTy {
    match inner {
        FieldTy::View(_) => inner,
        _ => FieldTy::View(Box::new(inner)),
    }
}

/// How every signature carries a value of `ty`: the closed rule, read by the body
/// emitter's `rep` and published on each row (FORM #64) so a generic instance's
/// signature reads it for its substituted rows. None for a type no value is built of.
pub(crate) fn carried(
    decls: &crate::Rows<crate::decls::TypeDecl>,
    types: &impl TyRead,
    ty: TyId,
) -> Option<Carried> {
    Some(match types.kind(ty) {
        TyKind::Scalar(s) => Carried::Value(Ty::Scalar(*s)),
        TyKind::Fn(_, _, _, Callable::Plain) => Carried::Value(Ty::Ptr),
        TyKind::Unit | TyKind::Never | TyKind::Error => Carried::Nothing,
        // A Region value is the region's pointer, scoped and never cleaned by its
        // holder: the block that opened it closes it (MEM-5, MEM-7). A writer is the
        // pointer to its frame in the build (MEM-4), scoped and never cleaned.
        TyKind::Adt(d, _)
            if matches!(
                decls[d.index()].role,
                Some(Role::Region | Role::Writer | Role::Dest | Role::StaticFn)
            ) =>
        {
            // StaticFn is an eight-byte plain word in storage. The callable kernels
            // reinterpret that word as the CoreIR FunctionRef pointer at the ABI edge.
            if decls[d.index()].role == Some(Role::StaticFn) {
                Carried::Value(Ty::Scalar(Scalar::U64))
            } else {
                Carried::Value(Ty::Ptr)
            }
        }
        // A capability or `Args` is a provider handle, plain and never cleaned by the
        // program (FORM e68de117); `Unique` and `Site` are one plain word (core.md
        // "Core types").
        TyKind::Adt(d, _)
            if handle(&decls[d.index()])
                || matches!(
                    decls[d.index()].role,
                    Some(Role::Unique | Role::Site | Role::FlowEndpoint)
                ) =>
        {
            Carried::Value(Ty::Scalar(Scalar::U64))
        }
        // A value anchored in a region is held like its type; the anchor only bounds
        // where it may go (MEM-6). A view is carried exactly as its type (FORM #56).
        TyKind::Anchored(x, _) | TyKind::View(x) => return carried(decls, types, *x),
        TyKind::Vector(v) => Carried::Value(Ty::Vector(*v)),
        TyKind::Tuple(_)
        | TyKind::Array(..)
        | TyKind::Adt(..)
        | TyKind::Fn(..)
        | TyKind::Param(_) => Carried::Address,
        _ => return None,
    })
}

/// A capability, `Args` or a foreign handle: an opaque word with no holder cleanup.
pub(crate) fn handle(decl: &crate::decls::TypeDecl) -> bool {
    matches!(decl.role, Some(Role::Capability | Role::ForeignHandle))
        || crate::decls::is_core_prelude(&decl.path, &["Args"])
}

fn record(fields: Vec<(&str, FieldTy)>) -> Body {
    Body::Record(
        fields
            .into_iter()
            .map(|(name, ty)| Field {
                name: name.into(),
                ty,
            })
            .collect(),
    )
}

/// The logical charge of a closed value. A size query needs no module rows or hooks.
pub(crate) fn logical_size(
    decls: &crate::Rows<crate::TypeDecl>,
    types: &mut impl TyRead,
    ty: TyId,
) -> Option<u64> {
    match carried(decls, types, ty)? {
        Carried::Nothing => return Some(0),
        Carried::Value(Ty::Scalar(s)) => return Some(s.size()),
        Carried::Value(Ty::Vector(v)) => return Some(v.size()),
        Carried::Value(Ty::Ptr) => return Some(hirsel_core_layout::POINTER),
        Carried::Address => {}
    }
    let mut shapes = vec![];
    let row = temporary_shapes(decls, types, &mut shapes, &mut ShapeNames::default()).shape(ty)?;
    let recipes = compute(&shapes).ok()?;
    hirsel_core_layout::charge::held(shapes[row.index()].repr, &recipes[row.index()])
}

fn temporary_shapes<'a, T: TyRead>(
    decls: &'a crate::Rows<crate::TypeDecl>,
    types: &'a mut T,
    shapes: &'a mut Vec<Row>,
    of: &'a mut ShapeNames,
) -> Shapes<'a, T> {
    static NO_CODECS: crate::StructuralCodecs = crate::StructuralCodecs::NONE;
    Shapes {
        decls,
        types,
        shapes,
        of,
        module: false,
        hooks: vec![],
        codecs: &NO_CODECS,
        tuple_codecs: vec![],
        key_codecs: vec![],
        kinds: LayoutKinds::default(),
    }
}

/// Recipes for every declaration without parameters whose fields all map.
pub(crate) fn recipes(p: &mut Program) {
    let Program { decls, types, .. } = p;
    let (mut shapes, mut of) = (vec![], HashMap::default());
    let mut s = temporary_shapes(decls, types, &mut shapes, &mut of);
    let mut roots = vec![];
    for (i, decl) in s.decls.own_iter().enumerate() {
        let d = s.decls.base_len() + i;
        if !decl.generics.is_empty()
            || decl.role.is_some()
            || matches!(decl.body, DeclBody::Alias(_))
        {
            continue;
        }
        let ty = s.types.intern(TyKind::Adt(crate::DeclId(d as u32), vec![]));
        let mark = s.shapes.len();
        // A compact declaration's recipe is its compact row's (FORM #65).
        let row = if decl.repr == Repr::Region {
            s.shape(ty).and_then(|_| s.compact(ty))
        } else {
            s.shape(ty)
        };
        match row {
            Some(r) => roots.push((d, r)),
            None => s.truncate(mark),
        }
    }
    match compute(s.shapes) {
        Ok(recipes) => {
            p.layout_size_limit(roots.iter().map(|&(d, r)| (d, &recipes[r.index()].layout)));
            for (d, r) in roots {
                p.decls[d].summary.recipe = Some(Recipe::clone(&recipes[r.index()]));
            }
        }
        Err(LayoutError::NativeRange { ty, field, bytes }) => {
            // PROG-6: past the engine's 64-bit size range is the implementation's
            // resource refusal, at the field that reaches it.
            if let Some(decl) = s.decls.iter().find(|d| d.path.to_string() == ty) {
                let site = decl
                    .all_fields()
                    .find(|f| f.name == field)
                    .map_or(decl.site, |f| f.site);
                p.resource_refusals.push(crate::ResourceRefusal {
                    site,
                    message: format!(
                        "the native layout of `{ty}` needs {bytes} bytes at field `{field}`, \
                         past the engine's size range of {} bytes",
                        u64::MAX
                    ),
                });
            }
        }
        Err(error) => {
            let (name, field, why) = match &error {
                LayoutError::Field { ty, field, why } => (ty, Some(field.as_str()), *why),
                LayoutError::Cycle { ty } => (ty, None, "inline containment cycle"),
                LayoutError::TooLarge { ty } => (ty, None, "compact extent exceeds its width"),
                LayoutError::Empty { ty } => (ty, None, "compact encoding has zero size"),
                LayoutError::Carried { ty } => (ty, None, "row carried unlike its body"),
                LayoutError::NativeRange { .. } => unreachable!("matched above"),
            };
            let declaration = s.decls.iter().find(|d| {
                let path = d.path.to_string();
                path == *name || format!("compact {path}") == *name
            });
            if let Some(decl) = declaration {
                let site = field
                    .and_then(|name| decl.all_fields().find(|f| f.name == name))
                    .map_or(decl.site, |f| f.site);
                if p.refusals.iter().any(|r| r.primary == site) {
                    return;
                }
                let rule = if why.contains("overflow") || why.contains("2^64") {
                    "OWN-2"
                } else if decl.compact.is_some() {
                    "MEM-9"
                } else if matches!(error, LayoutError::Cycle { .. }) {
                    "OWN-2"
                } else {
                    "OWN-19"
                };
                p.refusals.push(crate::refusal(rule, site, why));
            } else if let Some(&(d, _)) = roots.first() {
                p.gaps.push(crate::Gap::new(
                    s.decls[d].site,
                    "nested layout failure is not diagnosed",
                ));
            }
        }
    }
}
#[cfg(test)]
mod tests;
