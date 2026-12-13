mod diagnostics;
mod presentation;
mod row_recipes;
mod signatures;
mod views;
pub(crate) use row_recipes::RowRecipes;
pub(crate) use views::{Blob, blob_row, region_alias_row, view_field, view_row, view_target};

use crate::Program;
use crate::decls::{DeclBody, LayoutKinds, Repr, Role};
use crate::types::*;
use hirsel_core_ir::{
    Loan, Param, PlaceTy, Pointee, PtId, Result_, SigId, Signature, TokenKind, TypeId,
};
use hirsel_core_layout::{
    Body, Carried, Case, Field, FieldTy, FuncRef, Handle, LayoutError, Recipe, RecipeRow, RefMap,
    Repr as LRepr, Row, Scalar, Shape, SigRef, Ty, TypeRef, Vector, compute,
};
use rustc_hash::FxHashMap as HashMap;

pub(crate) type ShapeNames = HashMap<String, TypeRef>;

pub(crate) type PointeeMap = HashMap<Pointee, PtId>;

pub(crate) fn intern_pointee(
    pointees: &mut Vec<Pointee>,
    map: &mut PointeeMap,
    pt: Pointee,
) -> PtId {
    if let Some(&id) = map.get(&pt) {
        return id;
    }
    let id = hirsel_core_layout::PtRef(pointees.len() as u32);
    pointees.push(pt.clone());
    map.insert(pt, id);
    id
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum ParamSigKind {
    Pack(TypeId),
    Callable(TypeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CarriedShape {
    Nothing,
    Scalar(Scalar),
    Vector(Vector),
    Pointer,
    Address,
}

#[derive(Default)]
pub(crate) struct RecipeLayouts(HashMap<String, RecipeLayout>);

struct RecipeLayout {
    recipe: RecipeRow,
    operands: Vec<(TypeRef, String)>,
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
            if finalized(&layout.recipe)
                && layout
                    .operands
                    .iter()
                    .all(|(id, name)| shapes.get(id.index()).is_some_and(|s| s.name == *name))
            {
                return Ok(RecipeRow::clone(&layout.recipe));
            }
            let mut recipe = Recipe::clone(&layout.recipe);
            let mut operands = layout.operands.iter();
            recipe.map_refs(|_| names[&operands.next().expect("recipe operand").1]);
            if let Some(drop) = &mut recipe.drop {
                drop.finalizer = shape.finalizer;
            }
            return Ok(RecipeRow::new(recipe));
        }
        let mut result = make()?;
        let mut operands = Vec::new();
        if result.names_row() {
            result.map_refs(|id| {
                operands.push((id, shapes[id.index()].name.clone()));
                id
            });
        }
        let result = RecipeRow::new(result);
        self.0.insert(
            shape.name.clone(),
            RecipeLayout {
                recipe: result.clone(),
                operands,
            },
        );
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

pub(crate) struct Shapes<'p, T: TyRead> {
    pub decls: &'p crate::Rows<crate::decls::TypeDecl>,
    pub types: &'p mut T,
    pub shapes: &'p mut Vec<Row>,
    pub of: &'p mut ShapeNames,
    pub signatures: &'p mut Vec<Signature>,
    pub pointees: &'p mut Vec<Pointee>,
    pub pointee_map: &'p mut PointeeMap,
    pub source_signatures: &'p mut crate::body::SourceSignatures,
    pub code_param_sigs: Option<&'p mut std::collections::BTreeMap<SigId, ParamSigKind>>,
    pub module: bool,
    pub hooks: Vec<(TypeRef, Hook, u32, Vec<TyId>)>,
    pub kinds: LayoutKinds,
    pub recipes: Option<(&'p RowRecipes, usize)>,
    pub demands: Option<Vec<row_recipes::Demand>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Hook {
    Finalizer,
    Clone,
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

    fn declares_send(&self, ty: TyId) -> bool {
        let TyKind::Adt(d, _) = *self.types.kind(ty) else {
            return true;
        };
        crate::decls::permits_send(&self.decls[d.index()])
    }

    pub fn shape(&mut self, ty: TyId) -> Option<TypeRef> {
        self.demand(row_recipes::RowRequest::Shape(ty))
    }

    fn shape_row(&mut self, ty: TyId) -> Option<TypeRef> {
        crate::cost_scope!("query", "shape lookup");
        if let TyKind::Anchored(x, _) = *self.types.kind(ty) {
            return self.shape(x);
        }
        if let TyKind::View(inner) = *self.types.kind(ty) {
            let target = self.shape(inner)?;
            return Some(view_row(self.shapes, self.of, target));
        }
        if matches!(self.types.kind(ty), TyKind::Adt(d, _) if self.decls[d.index()].role == Some(Role::Writer))
        {
            return None;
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
        let recipe = self.recipe_slot(row_recipes::RowKey::Shape(ty));
        let cached = recipe.and_then(std::sync::OnceLock::get);
        if let Some(recipe) = cached
            && recipe.ready_to_share()
        {
            return Some(
                hirsel_core_layout::intern_shape(
                    self.shapes,
                    self.of,
                    name,
                    Row::clone(&recipe.shape),
                )
                .0,
            );
        }
        let (r, _) = intern_shape(
            self.shapes,
            self.of,
            Shape {
                presentation: Default::default(),
                name,
                repr: LRepr::Own,
                carried: cached.map_or(Carried::Address, |recipe| recipe.carried),
                body: Body::Record(vec![]),
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: cached.map_or_else(|| self.declares_send(ty), |plan| plan.shape.send),
                held: None,
            },
        );
        if cached.is_none() {
            let carried = self.shape_carried(ty).unwrap_or(Carried::Address);
            Row::make_mut(&mut self.shapes[r.index()]).carried = carried;
        }
        self.fill_from_recipe(r, recipe, |s| s.build_shape(r, ty))
    }

    fn build_shape(&mut self, r: TypeRef, ty: TyId) -> Option<TypeRef> {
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
            TyKind::Vector(v) => (
                LRepr::Own,
                Body::Record(vec![Field {
                    name: "0".into(),
                    ty: FieldTy::Vector(v),
                }]),
                None,
                Some(FieldTy::Vector(v)),
            ),
            TyKind::Param(_) if self.module => (
                LRepr::Own,
                record(vec![(
                    "opaque",
                    FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))),
                )]),
                None,
                None,
            ),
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
            TyKind::Array(x, n) => {
                let array = FieldTy::Array(Box::new(self.field(x)?), n);
                let body = Body::Record(vec![Field {
                    name: "0".into(),
                    ty: array,
                }]);
                (LRepr::Own, body, None, self.field(ty))
            }
            TyKind::Tuple(xs) => {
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
                Row::make_mut(&mut self.shapes[r.index()]).clone = match decl.clone_body {
                    Some(f) if self.module => {
                        self.push_hook(r, Hook::Clone, f, &args);
                        Some(FuncRef(u32::MAX))
                    }
                    Some(_) => Some(FuncRef(d.0)),
                    None => None,
                };
                match decl.role {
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
                        return self.fill(
                            r,
                            ty,
                            LRepr::Own,
                            record(vec![("entries", entries)]),
                            None,
                            None,
                        );
                    }
                    Some(Role::Cell) => {
                        let node = FieldTy::Box(self.shape(args[0])?);
                        let body = record(vec![("node", node)]);
                        return self.fill(r, ty, LRepr::Own, body, None, None);
                    }
                    Some(Role::Text | Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan) => {
                        let at = self.field(ty)?;
                        let held = Some(at.clone());
                        return self.fill(r, ty, LRepr::Own, record(vec![("at", at)]), None, held);
                    }
                    Some(Role::SeqIndex) => {
                        let seq = FieldTy::Locator(Box::new(FieldTy::SeqSpan(Box::new(
                            self.field_in(args[0], true)?,
                        ))));
                        let offsets = FieldTy::Locator(Box::new(FieldTy::FixedSpan(Box::new(
                            FieldTy::Scalar(Scalar::U64),
                        ))));
                        let body = record(vec![("seq", seq), ("offsets", offsets)]);
                        return self.fill(r, ty, LRepr::Own, body, None, None);
                    }
                    Some(Role::Dest) => {
                        let state_row = writer_state_row(
                            self.shapes,
                            self.of,
                            self.pointees,
                            self.pointee_map,
                            6,
                        );
                        let pt = self.intern_pointee(Pointee::Place(PlaceTy::Declared(state_row)));
                        let field = FieldTy::Ptr(hirsel_core_layout::PtRef(pt.0));
                        let body = record(vec![("frame", field.clone())]);
                        return self.fill(r, ty, LRepr::Scoped, body, None, Some(field));
                    }
                    Some(Role::Code) => {
                        let handle = FieldTy::Code(self.code_sig(args[0])?);
                        let body = record(vec![("handle", handle.clone())]);
                        return self.fill(r, ty, LRepr::Own, body, None, Some(handle));
                    }
                    Some(Role::CodeSlot) => {
                        let handle = FieldTy::CodeSlot(self.code_sig(args[0])?);
                        let body = record(vec![("handle", handle.clone())]);
                        return self.fill(r, ty, LRepr::Own, body, None, Some(handle));
                    }
                    Some(Role::StaticFn) => {
                        let field = FieldTy::Descriptor(self.callable_sig(args[0])?);
                        let body = record(vec![("handle", field.clone())]);
                        return self.fill(r, ty, LRepr::Own, body, None, Some(field));
                    }
                    Some(Role::SpanBuilder) => {
                        let blob = Blob::Buffer.field();
                        let region_pt = self.intern_pointee(Pointee::Token(TokenKind::Region));
                        let body = record(vec![
                            ("blob", blob),
                            (
                                "region",
                                FieldTy::Ptr(hirsel_core_layout::PtRef(region_pt.0)),
                            ),
                        ]);
                        return self.fill(r, ty, LRepr::Scoped, body, None, None);
                    }
                    Some(Role::Builder) => {
                        let target = self.field_in(args[0], true)?;
                        let body =
                            record(vec![("sealed", FieldTy::SealedBuilder(Box::new(target)))]);
                        return self.fill(r, ty, LRepr::Scoped, body, None, None);
                    }
                    Some(Role::Child) => {
                        let words = FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U64)), 2);
                        let held = Some(words.clone());
                        let body = record(vec![("words", words)]);
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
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
                    Some(role) if let Some(handle) = role.owned_handle() => {
                        let body = record(vec![("handle", FieldTy::Handle(handle))]);
                        let held = Some(FieldTy::Handle(handle));
                        return self.fill(r, ty, LRepr::Own, body, None, held);
                    }
                    _ if handle(decl)
                        || matches!(
                            decl.role,
                            Some(Role::Unique | Role::Site | Role::FlowEndpoint)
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
                if decl.repr == Repr::Region {
                    let at = FieldTy::Locator(Box::new(FieldTy::Inline(self.compact(ty)?)));
                    let held = Some(at.clone());
                    return self.fill(r, ty, LRepr::Own, record(vec![("at", at)]), None, held);
                }
                let repr = match decl.repr {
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
                let repr = if repr == LRepr::Own && decl.structural && self.holds_scoped(&body) {
                    LRepr::Scoped
                } else {
                    repr
                };
                let mut hook = |kind, f: Option<u32>| match f {
                    Some(f) if self.module => {
                        self.push_hook(r, kind, f, &args);
                        Some(FuncRef(u32::MAX))
                    }
                    Some(_) => Some(FuncRef(d.0)),
                    None => None,
                };
                let finalizer = hook(Hook::Finalizer, decl.finalizer);
                Row::make_mut(&mut self.shapes[r.index()]).grant = decl.grant;
                (repr, body, finalizer, None)
            }
            _ => return None,
        };
        self.fill(r, ty, repr, body, finalizer, held)
    }
    fn compact(&mut self, ty: TyId) -> Option<TypeRef> {
        self.demand(row_recipes::RowRequest::Compact(ty))
    }

    fn compact_row(&mut self, ty: TyId) -> Option<TypeRef> {
        let name = self.with_name(ty, |name| format!("compact {name}"));
        if let Some(&r) = self.of.get(&name) {
            return Some(r);
        }
        let TyKind::Adt(d, _) = *self.types.kind(ty) else {
            return None;
        };
        let decls = self.decls;
        let decl = &decls[d.index()];
        let width = match decl.compact {
            Some(w) => w,
            None if decl.structural => hirsel_core_layout::Width::U64,
            None => return None,
        };
        let (r, _) = intern_shape(
            self.shapes,
            self.of,
            Shape {
                presentation: Default::default(),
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
        let recipe = self.recipe_slot(row_recipes::RowKey::Compact(ty));
        self.fill_from_recipe(r, recipe, |s| {
            let TyKind::Adt(_, args) = s.types.kind(ty).clone() else {
                unreachable!("only declared types have compact rows")
            };
            let body = s.body(decl, &args, true)?;
            Row::make_mut(&mut s.shapes[r.index()]).body = body;
            Some(r)
        })
    }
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
    fn holds_scoped(&self, body: &Body) -> bool {
        let scoped = |f: &Field| {
            matches!(f.ty, FieldTy::Inline(t)
                if self.shapes.get(t.index()).is_some_and(|row| row.repr == LRepr::Scoped))
        };
        match body {
            Body::Record(fields) => fields.iter().any(scoped),
            Body::Variant(cases) => cases.iter().flat_map(|c| &c.fields).any(scoped),
        }
    }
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
    pub fn truncate(&mut self, mark: usize, sig_mark: usize, pt_mark: usize) {
        self.shapes.truncate(mark);
        self.of.retain(|_, r| (r.0 as usize) < mark);
        self.hooks.retain(|(r, ..)| (r.0 as usize) < mark);
        self.signatures.truncate(sig_mark);
        self.source_signatures.truncate(sig_mark);
        self.pointees.truncate(pt_mark);
        self.pointee_map.retain(|_, p| p.index() < pt_mark);
        if let Some(map) = self.code_param_sigs.as_deref_mut() {
            map.retain(|sig, kind| {
                let row = match *kind {
                    ParamSigKind::Pack(r) | ParamSigKind::Callable(r) => r,
                };
                sig.index() < sig_mark && row.index() < mark
            });
        }
    }
    pub(crate) fn intern_pointee(&mut self, pt: Pointee) -> PtId {
        intern_pointee(self.pointees, self.pointee_map, pt)
    }
    fn callable_sig(&mut self, ty: TyId) -> Option<SigRef> {
        self.demand_sig(row_recipes::SigRequest::Callable(ty))
    }
    fn code_sig(&mut self, arg: TyId) -> Option<SigRef> {
        self.demand_sig(row_recipes::SigRequest::Pack(arg))
    }
    pub(crate) fn shape_carried(&mut self, mut ty: TyId) -> Option<Carried> {
        loop {
            match *self.types.kind(ty) {
                TyKind::Anchored(x, _) | TyKind::View(x) => ty = x,
                _ => break,
            }
        }
        Some(match self.types.kind(ty).clone() {
            TyKind::Scalar(s) => Carried::Value(Ty::Scalar(s)),
            TyKind::Fn(_, _, _, Callable::Plain) => {
                let g = self.callable_sig(ty)?;
                let pt = self.intern_pointee(Pointee::Function(SigId(g.0)));
                Carried::Value(Ty::Ptr(pt))
            }
            TyKind::Unit | TyKind::Never | TyKind::Error => Carried::Nothing,
            TyKind::Adt(d, args) => match self.decls[d.index()].role {
                Some(Role::Region) => Carried::Value(Ty::Ptr(
                    self.intern_pointee(Pointee::Token(TokenKind::Region)),
                )),
                Some(Role::Writer) => {
                    let target = self.field_in(args[0], true)?;
                    Carried::Value(Ty::Ptr(self.intern_pointee(Pointee::Writer(target))))
                }
                Some(Role::Dest) => {
                    let state_row =
                        writer_state_row(self.shapes, self.of, self.pointees, self.pointee_map, 6);
                    Carried::Value(Ty::Ptr(
                        self.intern_pointee(Pointee::Place(PlaceTy::Declared(state_row))),
                    ))
                }
                Some(Role::StaticFn) => {
                    let g = self.callable_sig(args[0])?;
                    let pt = self.intern_pointee(Pointee::Descriptor(SigId(g.0)));
                    Carried::Value(Ty::Ptr(pt))
                }
                _ if handle(&self.decls[d.index()])
                    || matches!(
                        self.decls[d.index()].role,
                        Some(Role::Unique | Role::Site | Role::FlowEndpoint)
                    ) =>
                {
                    Carried::Value(Ty::Scalar(Scalar::U64))
                }
                _ => Carried::Address,
            },
            TyKind::Vector(v) => Carried::Value(Ty::Vector(v)),
            TyKind::Tuple(_) | TyKind::Array(..) | TyKind::Fn(..) | TyKind::Param(_) => {
                Carried::Address
            }
            _ => return None,
        })
    }
    pub(super) fn build_callable_sig(&mut self, mut ty: TyId) -> Option<SigRef> {
        while let TyKind::Anchored(x, _) = *self.types.kind(ty) {
            ty = x;
        }
        match self.types.kind(ty).clone() {
            TyKind::Fn(params, result, _, _) => self
                .indirect_signature_parts(&params, result)
                .map(|id| SigRef(id.0)),
            TyKind::Param(_) if self.module => {
                let param_row = TypeId(self.shape(ty)?.0);
                let sig = Signature::new(vec![], vec![], Some(param_row));
                let id = self.source_signatures.intern(
                    self.signatures,
                    sig,
                    crate::body::scalar_abi::SignatureAbi::default(),
                );
                if let Some(map) = self.code_param_sigs.as_deref_mut() {
                    map.insert(id, ParamSigKind::Callable(param_row));
                }
                Some(SigRef(id.0))
            }
            _ if !self.module => {
                let id = self.source_signatures.intern(
                    self.signatures,
                    Signature::new(vec![], vec![], None),
                    crate::body::scalar_abi::SignatureAbi::default(),
                );
                Some(SigRef(id.0))
            }
            _ => None,
        }
    }
    fn seq_index_block(&mut self, ty: TyId, elem: TyId) -> Option<TypeRef> {
        self.demand(row_recipes::RowRequest::Index(ty, elem))
    }

    fn index_row(&mut self, ty: TyId, elem: TyId) -> Option<TypeRef> {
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
                presentation: Default::default(),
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
            TyKind::Vector(v) => FieldTy::Vector(*v),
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
                Some(Role::StaticFn) => FieldTy::Descriptor(self.callable_sig(args[0])?),
                Some(Role::CodeSlot) => FieldTy::CodeSlot(self.code_sig(args[0])?),
                Some(Role::FlowEndpoint) => FieldTy::Scalar(Scalar::U64),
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
                Some(Role::SeqIndex) => FieldTy::Inline(self.shape(ty)?),
                Some(Role::Link) if compact => FieldTy::Link(self.compact_or_shape(args[0])?),
                Some(Role::View) => view_field(self.field_in(args[0], compact)?),
                Some(Role::Code) => FieldTy::Code(self.code_sig(args[0])?),
                Some(Role::Dest) => {
                    let state_row =
                        writer_state_row(self.shapes, self.of, self.pointees, self.pointee_map, 6);
                    let pt = self.intern_pointee(Pointee::Place(PlaceTy::Declared(state_row)));
                    FieldTy::Ptr(hirsel_core_layout::PtRef(pt.0))
                }
                Some(Role::Writer) => return None,
                Some(Role::SpanBuilder | Role::Builder) => FieldTy::Inline(self.shape(ty)?),
                Some(Role::Child) => FieldTy::Array(Box::new(FieldTy::Scalar(Scalar::U64)), 2),
                Some(Role::Unique | Role::Site) => FieldTy::Scalar(Scalar::U64),
                Some(_) => return None,
                None if compact
                    && self.decls[d.index()].structural
                    && crate::decls::is_core_prelude(&self.decls[d.index()].path, &["Option"]) =>
                {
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
            TyKind::Fn(_, _, _, callable) => {
                let callable = *callable;
                let sig = self.callable_sig(ty)?;
                match callable {
                    Callable::Plain => FieldTy::Fn(sig),
                    Callable::Own | Callable::OwnSend => FieldTy::OwnFn(sig),
                    Callable::Scoped | Callable::ScopedView => FieldTy::ScopedFn(sig),
                }
            }
            _ => return None,
        })
    }
}

pub(crate) fn word_carriage(shapes: &mut [Row], row: usize) {
    crate::cost_scope!("phase", "layout/word carriage");
    if matches!(shapes[row].body, Body::Variant(_)) {
        let carried = hirsel_core_layout::word(shapes, &shapes[row])
            .map_or(Carried::Address, |s| Carried::Value(Ty::Scalar(s)));
        Row::make_mut(&mut shapes[row]).carried = carried;
    }
}

pub(crate) fn carried_shape(
    decls: &crate::Rows<crate::decls::TypeDecl>,
    types: &impl TyRead,
    ty: TyId,
) -> Option<CarriedShape> {
    Some(match types.kind(ty) {
        TyKind::Scalar(s) => CarriedShape::Scalar(*s),
        TyKind::Fn(_, _, _, Callable::Plain) => CarriedShape::Pointer,
        TyKind::Unit | TyKind::Never | TyKind::Error => CarriedShape::Nothing,
        TyKind::Adt(d, _)
            if matches!(
                decls[d.index()].role,
                Some(Role::Region | Role::Writer | Role::Dest | Role::StaticFn)
            ) =>
        {
            CarriedShape::Pointer
        }
        TyKind::Adt(d, _)
            if handle(&decls[d.index()])
                || matches!(
                    decls[d.index()].role,
                    Some(Role::Unique | Role::Site | Role::FlowEndpoint)
                ) =>
        {
            CarriedShape::Scalar(Scalar::U64)
        }
        TyKind::Anchored(x, _) | TyKind::View(x) => return carried_shape(decls, types, *x),
        TyKind::Vector(v) => CarriedShape::Vector(*v),
        TyKind::Tuple(_)
        | TyKind::Array(..)
        | TyKind::Adt(..)
        | TyKind::Fn(..)
        | TyKind::Param(_) => CarriedShape::Address,
        _ => return None,
    })
}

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

pub(crate) fn logical_size(
    decls: &crate::Rows<crate::TypeDecl>,
    types: &mut impl TyRead,
    ty: TyId,
) -> Option<u64> {
    match carried_shape(decls, types, ty)? {
        CarriedShape::Nothing => return Some(0),
        CarriedShape::Scalar(s) => return Some(s.size()),
        CarriedShape::Vector(v) => return Some(v.size()),
        CarriedShape::Pointer => return Some(hirsel_core_layout::POINTER),
        CarriedShape::Address => {}
    }
    let mut shapes = vec![];
    let mut signatures = vec![];
    let mut pointees = vec![];
    let mut pointee_map = PointeeMap::default();
    let mut source_signatures = crate::body::SourceSignatures::default();
    let row = temporary_shapes(
        decls,
        types,
        &mut shapes,
        &mut ShapeNames::default(),
        &mut signatures,
        &mut pointees,
        &mut pointee_map,
        &mut source_signatures,
    )
    .shape(ty)?;
    let recipes = compute(&shapes).ok()?;
    hirsel_core_layout::charge::held(shapes[row.index()].repr, &recipes[row.index()])
}

#[allow(clippy::too_many_arguments)]
fn temporary_shapes<'a, T: TyRead>(
    decls: &'a crate::Rows<crate::TypeDecl>,
    types: &'a mut T,
    shapes: &'a mut Vec<Row>,
    of: &'a mut ShapeNames,
    signatures: &'a mut Vec<Signature>,
    pointees: &'a mut Vec<Pointee>,
    pointee_map: &'a mut PointeeMap,
    source_signatures: &'a mut crate::body::SourceSignatures,
) -> Shapes<'a, T> {
    Shapes {
        decls,
        types,
        shapes,
        of,
        signatures,
        pointees,
        pointee_map,
        source_signatures,
        code_param_sigs: None,
        module: false,
        hooks: vec![],
        kinds: LayoutKinds::default(),
        recipes: None,
        demands: None,
    }
}

pub(crate) fn writer_state_row(
    shapes: &mut Vec<Row>,
    of: &mut ShapeNames,
    _pointees: &mut Vec<Pointee>,
    _pointee_map: &mut PointeeMap,
    words: u64,
) -> TypeId {
    let which = usize::from(words == 6);
    let names = ["$hirsel.writer.state", "$hirsel.writer.destination-state"];
    if let Some(&r) = of.get(names[which]) {
        return TypeId(r.0);
    }
    let mut fields = Vec::with_capacity(words as usize);
    fields.push(hirsel_core_layout::Field {
        name: "w0".into(),
        ty: Blob::Buffer.field(),
    });
    for i in 1..words {
        fields.push(hirsel_core_layout::Field {
            name: format!("w{i}"),
            ty: FieldTy::Scalar(Scalar::U64),
        });
    }
    let (row, _) = intern_shape(
        shapes,
        of,
        Shape {
            presentation: Default::default(),
            name: names[which].into(),
            repr: LRepr::Scoped,
            carried: Carried::Address,
            body: Body::Record(fields),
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

pub(crate) fn recipes(p: &mut Program) {
    let Program { decls, types, .. } = p;
    let (mut shapes, mut of) = (vec![], HashMap::default());
    let (mut signatures, mut source_signatures) =
        (vec![], crate::body::SourceSignatures::default());
    let (mut pointees, mut pointee_map) = (vec![], PointeeMap::default());
    let mut s = temporary_shapes(
        decls,
        types,
        &mut shapes,
        &mut of,
        &mut signatures,
        &mut pointees,
        &mut pointee_map,
        &mut source_signatures,
    );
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
        let sig_mark = s.signatures.len();
        let pt_mark = s.pointees.len();
        let row = if decl.repr == Repr::Region {
            s.shape(ty).and_then(|_| s.compact(ty))
        } else {
            s.shape(ty)
        };
        match row {
            Some(r) => roots.push((d, r)),
            None => s.truncate(mark, sig_mark, pt_mark),
        }
    }
    let result = compute(s.shapes);
    match result {
        Ok(recipes) => {
            p.layout_size_limit(roots.iter().map(|&(d, r)| (d, &recipes[r.index()].layout)));
            for (d, r) in roots {
                p.decls[d].summary.recipe = Some(Recipe::clone(&recipes[r.index()]));
            }
        }
        Err(error) => diagnostics::report_recipe_error(p, &shapes, &of, &roots, error),
    }
}
#[cfg(test)]
mod tests;
