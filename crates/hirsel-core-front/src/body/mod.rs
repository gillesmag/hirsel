use crate::decls::{
    DeclBody, FLOAT, FnDecl, INTEGER, KEY, Kind, ORDERED, Repr, Role, copyable, has_bounds,
    is_core_prelude, is_grant_type, kind,
};
use crate::own::{Act, Avail, Extent, Freeze, Hold, Origin, PStep, Place, breaks, join, overlap};
use crate::types::*;
use crate::{Def, Gap, ItemRef, Program, refusal};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::{
    AddressBase, AddressId, AddressInfo, AllocKind, AllocPlace, AllocSize, Anchor, Arg, ArithMode,
    ArithOp, BinaryOp, Block, BlockId, Body, CallId, CallSite, Callee, CarrierKind, CompareOp,
    ConvertMode, Edge, EdgeId, FuncId, Function, Held, Inst, InstanceId, InstanceKey, ItemId, Kept,
    LayoutQuery, Loan, Module, Param, PlaceTy, Pointee, PoolRange, PtId, ReadMode, Result_,
    SeqWord, SigId, Signature, SimdOp, SimdTernaryOp, SlotId, Step, Terminator,
    TokenKind as IrTokenKind, Transfer, Ty, TypeId, UnaryOp, ValueId, Vector,
};
use hirsel_core_layout::{
    Carried, FieldTy, Layout, Recipe, RecipeRow, Repr as LRepr, Scalar, TypeRef,
};
use hirsel_core_resolve::{CausalRole, Cause, ModuleId, NameScope, Refusal, RefusalDetail, Target};
use hirsel_core_syntax::{Item, NodeId, NodeKind, Span, TokenKind, byte_value, character_value};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use simd::SimdCall;
mod admission;
use admission::held_size;
mod anchors;
mod arm_join;
pub mod authority_dependencies;
mod builtins;
mod bytes;
mod order;
use order::order_instructions;
mod callable_abi;
pub(crate) use callable_abi::{carried_param, lent_param, loan};

pub(crate) fn rt_param(p: hirsel_core_ir::RtParam, actual: Ty) -> Param {
    use hirsel_core_ir::RtParam;
    match (p, actual) {
        (RtParam::Address { place, loan }, _) => Param::Address { place, loan },
        (RtParam::Own(_), Ty::Ptr(pt)) => Param::Own(pt),
        (RtParam::Borrow { loan, .. }, Ty::Ptr(pt)) => Param::Borrow { pt, loan },
        (_, actual) => Param::Value(actual),
    }
}
mod calls;
mod check;
pub(crate) mod region_abi;
pub use check::{CoreCheck, Counts};
mod cleanup;
mod clone_glue;
mod closures;
mod code_describe;
mod codec_glue;
mod columns;
mod columns_grow;
mod compact;
mod compare;
mod constants;
mod control;
mod debug_rows;
mod depth_steps;
mod destinations;
mod finish;
use destinations::{Want, Wrapping, expect};
mod editor;
use editor::EditorType;
mod exits;
pub(crate) mod pack_export;
mod pack_export_ops;
pub(crate) mod pack_witness;
use exits::{Frame, FrameKind};
pub(crate) mod core_ops;
pub(crate) mod flow;
mod frame_lists;
mod frame_strings;
mod growth;
mod interpolation;
mod joins;
pub(crate) mod key_glue;
mod lists;
mod maps;
mod noalloc;
mod numeric_glue;
mod numeric_lower;
mod ops;
pub(crate) mod ordered_codec;
mod patterns;
mod places;
mod prefetch;
pub(crate) mod scalar_abi;
mod sequence_forms;
mod simd;
mod slots;
mod spans;
mod stable;
mod stack_frame;
mod templates;
mod temporaries;
mod type_limits;
mod types;
mod writers;
use templates::{AllocationLayout, CallOperation, CopySize, GenericCall, NameRecipe};
pub use templates::{
    BUILTIN_CODEC_MAKERS, GenericTemplate, NamePart, import_instance, materialize, materialize_glue,
};
mod values;
use types::*;
pub(crate) use types::{
    float_binary_bits, float_negate_bits, float_suffix, int_magnitude, int_suffix, parse_float_bits,
};

mod signature_recipes;
pub(crate) use signature_recipes::SignatureRecipes;

mod source_signatures;
pub(crate) use source_signatures::SourceSignatures;

#[derive(Default)]
pub struct Emitter {
    pub module: Module,
    editor_types: Option<Vec<EditorType>>,
    funcs: hashbrown::HashTable<(u64, FuncId)>,
    callable_adapters: HashMap<(FuncId, SigId), (FuncId, Option<GenericTemplate>)>,
    #[cfg(test)]
    pub(crate) callable_signature_builds: usize,
    source_signatures: SourceSignatures,
    code_param_sigs: std::collections::BTreeMap<SigId, crate::layout::ParamSigKind>,
    pointees: crate::layout::PointeeMap,
    generic_rows: std::collections::BTreeSet<FuncId>,
    items: HashMap<DefPath, ItemId>,
    rows: HashMap<usize, FuncId>,
    types: crate::layout::ShapeNames,
    program_type_rows: HashMap<TyId, TypeId>,
    recycled_body: Option<Body>,
    recycled_cx: Option<CxScratch>,
    recipes: Vec<RecipeRow>,
    recipe_scratch: hirsel_core_layout::RecipeScratch,
    layout_error: Option<hirsel_core_layout::LayoutError>,
    generic_names: std::collections::BTreeMap<TypeId, templates::TypeRecipe>,
    generic_codecs: std::collections::BTreeMap<TypeId, templates::CodecRecipe>,
    generic_key_codecs: std::collections::BTreeMap<TypeId, (DefPath, codec_glue::Rows)>,
    generic_calls: std::collections::BTreeMap<FuncId, GenericCall>,
    allow_codec_recipes: bool,
    allow_key_codec_recipes: bool,
    runs: Vec<[Option<bool>; 2]>,
    statics: HashMap<Vec<u8>, hirsel_core_ir::StaticId>,
    constant_statics: HashMap<crate::ConstValue, hirsel_core_ir::StaticId>,
    computed_statics: HashMap<u32, hirsel_core_ir::StaticId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Rep {
    None,
    Scalar(Ty),
    Place(TypeId),
}
impl Rep {
    fn ty(self, e: &mut Emitter) -> Option<Ty> {
        match self {
            Rep::None => None,
            Rep::Scalar(t) => Some(t),
            Rep::Place(id) => Some(e.decl_ptr(id)),
        }
    }
    fn scalar_ty(self) -> Option<Ty> {
        match self {
            Rep::Scalar(t) => Some(t),
            _ => None,
        }
    }
    fn stored(self) -> Option<PlaceTy> {
        match self {
            Rep::None => None,
            Rep::Scalar(t) => Some(PlaceTy::Value(t)),
            Rep::Place(id) => Some(PlaceTy::Declared(id)),
        }
    }
    fn pointee(self) -> Option<TypeId> {
        match self {
            Rep::Place(id) => Some(id),
            _ => None,
        }
    }
}
fn generic_arg(fd: &crate::decls::FnDecl, i: usize) -> TyKind {
    if fd.generics[i].region {
        TyKind::Region(Root::Generic(i as u32))
    } else {
        TyKind::Param(i as u32)
    }
}
pub(super) fn value_ty(t: &impl TyRead, mut ty: TyId) -> Result<Option<Ty>, &'static str> {
    while let TyKind::Anchored(x, _) = *t.kind(ty) {
        ty = x;
    }
    match *t.kind(ty) {
        TyKind::Scalar(s) => Ok(Some(Ty::Scalar(s))),
        TyKind::Vector(v) => Ok(Some(Ty::Vector(v))),
        _ => Ok(None),
    }
}

impl Emitter {
    pub fn new() -> Self {
        Self::default()
    }
    fn static_bytes(&mut self, bytes: &[u8]) -> hirsel_core_ir::StaticId {
        if let Some(&id) = self.statics.get(bytes) {
            return id;
        }
        let id = hirsel_core_ir::StaticId(self.module.statics.len() as u32);
        self.module.statics.push(hirsel_core_ir::Static::Bytes {
            align: 1,
            bytes: bytes.to_vec(),
        });
        self.statics.insert(bytes.to_vec(), id);
        id
    }
    fn item(&mut self, path: &DefPath) -> ItemId {
        if let Some(&id) = self.items.get(path) {
            return id;
        }
        let id = ItemId(self.module.items.len() as u32);
        self.module.items.push(path.clone());
        self.items.insert(path.clone(), id);
        id
    }
    pub fn function(&mut self, path: &DefPath, sig: Signature) -> FuncId {
        let key = InstanceKey {
            definition: path.clone(),
            arguments: vec![],
            dictionaries: vec![],
        };
        self.add_function(key, sig)
    }
    fn add_function(&mut self, key: InstanceKey, sig: Signature) -> FuncId {
        self.add_function_abi(key, sig, scalar_abi::SignatureAbi::default())
    }
    fn glue(&mut self, ty: TypeId, op: key_glue::KeyOp) -> Result<FuncId, &'static str> {
        key_glue::derivable(&self.module, ty, op)?;
        Ok(self.glue_function(op.instance(ty), |m| op.sealed(m, ty).1))
    }
    fn glue_function(
        &mut self,
        key: InstanceKey,
        sealed: impl FnOnce(&mut Module) -> Signature,
    ) -> FuncId {
        if let Some(f) = self.find_func(&key) {
            return f;
        }
        let sig = sealed(&mut self.module);
        let signature = self.sig(sig);
        let instance = InstanceId(self.module.instances.len() as u32);
        self.module.instances.push(key);
        let f = FuncId(self.module.functions.len() as u32);
        self.module.functions.push(Function {
            instance,
            signature,
            body: None,
            versioned: false,
            cold: false,
            pack_export: false,
        });
        self.source_signatures.remember(f, signature);
        self.insert_func(f);
        f
    }
    fn add_function_abi(
        &mut self,
        key: InstanceKey,
        sig: Signature,
        abi: scalar_abi::SignatureAbi,
    ) -> FuncId {
        crate::cost_scope!("instance row request", format!("{key:?}"));
        if let Some(f) = self.find_func(&key) {
            return f;
        }
        let versioned = sig.has_vectors();
        let signature = self.sig_abi(sig, abi);
        let instance = InstanceId(self.module.instances.len() as u32);
        self.module.instances.push(key);
        let f = FuncId(self.module.functions.len() as u32);
        self.module.functions.push(Function {
            instance,
            signature,
            body: None,
            versioned,
            cold: false,
            pack_export: false,
        });
        self.source_signatures.remember(f, signature);
        self.insert_func(f);
        f
    }
}

impl Emitter {
    fn type_row(&mut self, p: &Program, t: &mut impl TyRead, ty: TyId) -> Option<TypeId> {
        crate::cost_scope!("query", "type row");
        let program_type = (ty.0 as usize) < p.types.len();
        if program_type && let Some(&row) = self.program_type_rows.get(&ty) {
            return Some(row);
        }
        let row = TypeId(self.shaped(p, t, |s| s.shape(ty))?.0);
        if has_param(t, ty) {
            self.remember_generic_types(p, t, ty);
        }
        if program_type {
            self.program_type_rows.insert(ty, row);
        }
        Some(row)
    }
    fn mut_place(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        ty: TyId,
        rep: Rep,
    ) -> Option<PlaceTy> {
        rep.stored()
            .or_else(|| self.type_row(p, t, ty).map(PlaceTy::Declared))
    }
    fn field_ty(&mut self, p: &Program, t: &mut impl TyRead, ty: TyId) -> Option<FieldTy> {
        let edge = self.shaped(p, t, |s| s.field(ty))?;
        if has_param(t, ty) {
            self.remember_generic_types(p, t, ty);
        }
        Some(edge)
    }
    pub(super) fn pt(&mut self, pt: Pointee) -> PtId {
        crate::layout::intern_pointee(&mut self.module.pointees, &mut self.pointees, pt)
    }
    pub(super) fn ptr(&mut self, pt: Pointee) -> Ty {
        Ty::Ptr(self.pt(pt))
    }
    pub(super) fn place_ptr(&mut self, place: PlaceTy) -> Ty {
        self.ptr(Pointee::Place(place))
    }
    pub(super) fn decl_ptr(&mut self, id: TypeId) -> Ty {
        self.place_ptr(PlaceTy::Declared(id))
    }
    pub(super) fn token_ptr(&mut self, kind: IrTokenKind) -> Ty {
        self.ptr(Pointee::Token(kind))
    }
    pub(super) fn handle_ptr(&mut self, handle: hirsel_core_layout::Handle) -> Ty {
        self.token_ptr(IrTokenKind::Handle(handle))
    }
    pub(super) fn fn_ptr(&mut self, sig: SigId) -> Ty {
        self.ptr(Pointee::Function(sig))
    }
    pub(super) fn desc_ptr(&mut self, sig: SigId) -> Ty {
        self.ptr(Pointee::Descriptor(sig))
    }
    pub(super) fn env_ptr(&mut self, row: TypeId) -> Ty {
        self.ptr(Pointee::Env(row))
    }
    pub(super) fn storage_ptr(&mut self, field: FieldTy) -> Ty {
        self.ptr(Pointee::Storage(field))
    }
    pub(super) fn byte_storage_ptr(&mut self) -> Ty {
        self.storage_ptr(FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))))
    }
    pub(super) fn writer_state_row(&mut self, words: u64) -> TypeId {
        crate::layout::writer_state_row(
            &mut self.module.types,
            &mut self.types,
            &mut self.module.pointees,
            &mut self.pointees,
            words,
        )
    }
    pub(super) fn node_ptr(&mut self, field: FieldTy) -> Ty {
        self.ptr(Pointee::Node(field))
    }
    pub(super) fn alloc_ptr(&mut self, kind: &AllocKind, _row: Option<TypeId>) -> Ty {
        match kind {
            AllocKind::Environment { ty } => self.env_ptr(TypeId(ty.0)),
            AllocKind::Resource { ty, .. } => self.node_ptr(FieldTy::Inline(*ty)),
            AllocKind::Region => self.byte_storage_ptr(),
            AllocKind::Own { edge } => match edge.as_ref() {
                FieldTy::Seq(_) | FieldTy::Map(_, _) | FieldTy::Columns(_) => {
                    self.storage_ptr((**edge).clone())
                }
                other => self.node_ptr(other.clone()),
            },
        }
    }
    pub(super) fn static_ptr(&mut self, data: hirsel_core_ir::StaticId) -> Ty {
        self.ptr(Pointee::Static(data))
    }
    pub(super) fn pack_ptr(&mut self, sig: SigId) -> Ty {
        self.ptr(Pointee::Pack(sig))
    }
    pub(super) fn pack_slot_ptr(&mut self, sig: SigId) -> Ty {
        self.ptr(Pointee::PackSlot(sig))
    }
    pub(super) fn pack_entry_ptr(&mut self, sig: SigId) -> Ty {
        self.ptr(Pointee::PackEntry(sig))
    }
    pub(super) fn pointee_of(&self, ty: Ty) -> Option<&Pointee> {
        match ty {
            Ty::Ptr(pt) => self.module.pointees.get(pt.index()),
            _ => None,
        }
    }
    pub(super) fn holder_field_ty(&mut self, row: TypeId) -> Option<Ty> {
        let field = match &self.module.types.get(row.index())?.body {
            hirsel_core_layout::Body::Record(fields) => fields.first()?.ty.clone(),
            _ => return None,
        };
        match field {
            FieldTy::Handle(h) => Some(self.handle_ptr(h)),
            FieldTy::Box(t) => Some(self.node_ptr(FieldTy::Box(t))),
            FieldTy::Rc(t) => Some(self.node_ptr(FieldTy::Rc(t))),
            FieldTy::Arc(t) => Some(self.node_ptr(FieldTy::Arc(t))),
            FieldTy::Shared(t) => Some(self.node_ptr(FieldTy::Shared(t))),
            FieldTy::Code(g) => Some(self.pack_ptr(SigId(g.0))),
            FieldTy::CodeSlot(g) => Some(self.pack_slot_ptr(SigId(g.0))),
            FieldTy::Descriptor(g) => Some(self.desc_ptr(SigId(g.0))),
            FieldTy::Ptr(p) | FieldTy::BorrowMut(p) => Some(Ty::Ptr(p)),
            FieldTy::Scalar(s) => Some(Ty::Scalar(s)),
            _ => None,
        }
    }
    pub(super) fn rt_call_signature(
        &mut self,
        op: hirsel_core_ir::RtOp,
        arg_tys: &[Option<Ty>],
        ret_pt: Option<PtId>,
        ret_sig: Option<SigId>,
    ) -> SigId {
        use hirsel_core_ir::{RtParam, RtPtr, RtTy};
        let desc = op.descriptor();
        let mut pack_sig = ret_sig;
        let mut params = Vec::with_capacity(desc.params.len());
        for (i, p) in desc.params.iter().enumerate() {
            match *p {
                RtParam::Address { place, loan } => {
                    params.push(Param::Address { place, loan });
                }
                RtParam::Value(RtTy::Scalar(s)) => params.push(Param::Value(Ty::Scalar(s))),
                RtParam::Value(RtTy::Vector(v)) => params.push(Param::Value(Ty::Vector(v))),
                RtParam::Value(RtTy::Ptr(_)) => {
                    unreachable!("a runtime pointer operand states its mode")
                }
                RtParam::Own(rt_ptr) | RtParam::Borrow { ptr: rt_ptr, .. } => {
                    let actual = arg_tys
                        .get(i)
                        .copied()
                        .flatten()
                        .unwrap_or_else(|| self.default_rt_ptr(rt_ptr, pack_sig));
                    if let Ty::Ptr(pt) = actual
                        && let Some(pointee) = self.module.pointees.get(pt.index())
                    {
                        match *pointee {
                            Pointee::Descriptor(g)
                            | Pointee::Pack(g)
                            | Pointee::PackSlot(g)
                            | Pointee::PackEntry(g) => {
                                if pack_sig.is_none() {
                                    pack_sig = Some(g);
                                }
                            }
                            Pointee::Place(PlaceTy::Value(Ty::Ptr(inner))) => {
                                if let Some(Pointee::Pack(g)) =
                                    self.module.pointees.get(inner.index())
                                    && pack_sig.is_none()
                                {
                                    pack_sig = Some(*g);
                                }
                            }
                            _ => {}
                        }
                    }
                    params.push(rt_param(*p, actual));
                }
            }
        }
        let mut results = Vec::with_capacity(desc.results.len());
        for r in &desc.results {
            match *r {
                RtTy::Scalar(s) => results.push(Result_::Value(Ty::Scalar(s))),
                RtTy::Vector(v) => results.push(Result_::Value(Ty::Vector(v))),
                RtTy::Ptr(rt_ptr) => {
                    let ty = match rt_ptr {
                        RtPtr::ByteCarrier
                        | RtPtr::CarrierOfByteCarriers
                        | RtPtr::CarrierOfPlain
                        | RtPtr::CarrierOfSecrets
                        | RtPtr::CauseRow => Ty::Ptr(
                            ret_pt.expect("rt_call_signature requires ret_pt for carrier/CauseRow"),
                        ),
                        _ => self.default_rt_ptr(rt_ptr, pack_sig),
                    };
                    results.push(Result_::carried(ty));
                }
            }
        }
        self.sig(Signature::new(params, results, None))
    }
    fn default_rt_ptr(&mut self, rt_ptr: hirsel_core_ir::RtPtr, pack_sig: Option<SigId>) -> Ty {
        use hirsel_core_ir::RtPtr;
        match rt_ptr {
            RtPtr::Place(place) => self.place_ptr(place),
            RtPtr::SharedNode(item) => {
                self.node_ptr(FieldTy::Shared(hirsel_core_layout::TypeRef(item.0)))
            }
            RtPtr::LatestArcNode(arc_row) => {
                let inner = match &self.module.types[arc_row.index()].body {
                    hirsel_core_layout::Body::Record(fields) => match fields.as_slice() {
                        [f] => match f.ty {
                            FieldTy::Arc(inner) => inner,
                            _ => hirsel_core_layout::TypeRef(arc_row.0),
                        },
                        _ => hirsel_core_layout::TypeRef(arc_row.0),
                    },
                    _ => hirsel_core_layout::TypeRef(arc_row.0),
                };
                self.node_ptr(FieldTy::Arc(inner))
            }
            RtPtr::ResourceNode(item) => {
                self.node_ptr(FieldTy::Inline(hirsel_core_layout::TypeRef(item.0)))
            }
            RtPtr::Token(kind) => self.token_ptr(kind),
            RtPtr::ByteStorage => self.byte_storage_ptr(),
            RtPtr::PackHandle => self.pack_ptr(pack_sig.expect("PackHandle requires pack_sig")),
            RtPtr::PackSlot => self.pack_slot_ptr(pack_sig.expect("PackSlot requires pack_sig")),
            RtPtr::PackEntry => self.pack_entry_ptr(pack_sig.expect("PackEntry requires pack_sig")),
            RtPtr::PackDescriptor => {
                self.desc_ptr(pack_sig.expect("PackDescriptor requires pack_sig"))
            }
            other => {
                panic!("default_rt_ptr cannot synthesize {other:?} without argument or ret_pt")
            }
        }
    }
    pub(super) fn carried_of(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        ty: TyId,
    ) -> Option<Carried> {
        let carried = self.shaped(p, t, |s| s.shape_carried(ty))?;
        if has_param(t, ty) {
            self.remember_generic_types(p, t, ty);
        }
        Some(carried)
    }
    fn shaped<R, T: TyRead>(
        &mut self,
        p: &Program,
        t: &mut T,
        f: impl FnOnce(&mut crate::layout::Shapes<'_, T>) -> Option<R>,
    ) -> Option<R> {
        crate::cost_scope!("phase", "layout/drop recipes");
        let mark = self.module.types.len();
        let sig_mark = self.module.signatures.len();
        let pt_mark = self.module.pointees.len();
        let mut s = crate::layout::Shapes {
            decls: &p.decls,
            types: t,
            shapes: &mut self.module.types,
            of: &mut self.types,
            signatures: &mut self.module.signatures,
            pointees: &mut self.module.pointees,
            pointee_map: &mut self.pointees,
            source_signatures: &mut self.source_signatures,
            code_param_sigs: Some(&mut self.code_param_sigs),
            module: true,
            hooks: vec![],
            kinds: Default::default(),
            recipes: Some((&p.layout_rows, p.types.len())),
            demands: None,
        };
        let r = f(&mut s);
        if r.is_none() {
            s.truncate(mark, sig_mark, pt_mark);
            self.program_type_rows.retain(|_, row| row.index() < mark);
        }
        let hooks = std::mem::take(&mut s.hooks);
        for (row, hook, f, arguments) in hooks {
            let func = if arguments.is_empty() {
                self.hook_row(p, f as usize, TypeId(row.0))
            } else {
                match self.instance(p, t, f as usize, &arguments) {
                    Ok((func, _)) => func,
                    Err(_) => return None,
                }
            };
            let func = Some(hirsel_core_layout::FuncRef(func.0));
            let shape = std::sync::Arc::make_mut(&mut self.module.types[row.index()]);
            match hook {
                crate::layout::Hook::Finalizer => shape.finalizer = func,
                crate::layout::Hook::Clone => shape.clone = func,
            }
        }
        r
    }
    fn hook_row(&mut self, p: &Program, f: usize, row: TypeId) -> FuncId {
        if let Some(func) = self.rows.get(&f) {
            return *func;
        }
        let sig = if p.fns[f].clone_of.is_some() {
            clone_body_signature(row)
        } else {
            finalizer_signature(self, row)
        };
        let func = self.function(&p.fns[f].path, sig);
        self.rows.insert(f, func);
        func
    }
    fn recipe(&mut self, p: &Program, id: TypeId, mark: usize) -> Option<&Recipe> {
        crate::cost_scope!("phase", "layout/drop recipes");
        self.layout_error = None;
        if self.recipes.len() != self.module.types.len() {
            let shapes = &self.module.types;
            let names = &self.types;
            let mut layouts = p.recipe_layouts.lock().unwrap();
            match self
                .recipe_scratch
                .extend_with(shapes, &mut self.recipes, |row, make| {
                    layouts.resolve(shapes, names, row, make)
                }) {
                Ok(()) => {}
                Err(error) => {
                    self.layout_error = Some(error);
                    self.module.types.truncate(mark);
                    self.types.retain(|_, r| (r.0 as usize) < mark);
                    self.program_type_rows.retain(|_, row| row.index() < mark);
                    self.generic_names.retain(|id, _| id.index() < mark);
                    self.runs.truncate(mark);
                    return None;
                }
            }
        }
        self.recipes.get(id.index()).map(|r| &**r)
    }
    fn rep(&mut self, p: &Program, t: &mut impl TyRead, ty: TyId) -> Result<Rep, &'static str> {
        crate::cost_scope!("phase", "layout/drop recipes");
        if let Some(scalar) = scalar_kind(ty) {
            return Ok(Rep::Scalar(Ty::Scalar(scalar)));
        }
        if ty == UNIT || ty == NEVER {
            return Ok(Rep::None);
        }
        match t.kind(ty) {
            TyKind::Anchored(x, _) | TyKind::View(x) => {
                let x = *x;
                return self.rep(p, t, x);
            }
            _ => {}
        }
        match crate::layout::carried_shape(&p.decls, t, ty) {
            Some(crate::layout::CarriedShape::Scalar(s)) => return Ok(Rep::Scalar(Ty::Scalar(s))),
            Some(crate::layout::CarriedShape::Vector(v)) => return Ok(Rep::Scalar(Ty::Vector(v))),
            Some(crate::layout::CarriedShape::Pointer) => {
                let Carried::Value(v) = self
                    .carried_of(p, t, ty)
                    .ok_or("values of this type are not built")?
                else {
                    return Err("values of this type are not built");
                };
                return Ok(Rep::Scalar(v));
            }
            Some(crate::layout::CarriedShape::Nothing) => return Ok(Rep::None),
            Some(crate::layout::CarriedShape::Address) => {}
            None => return Err("values of this type are not built"),
        }
        self.fixed_row(p, t, ty).map(Rep::Place)
    }

    fn fixed_row(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        ty: TyId,
    ) -> Result<TypeId, &'static str> {
        let mark = self.module.types.len();
        let id = self
            .type_row(p, t, ty)
            .ok_or("values of this type are not built")?;
        match self.recipe(p, id, mark) {
            Some(r) if matches!(r.layout, Layout::Fixed(_)) => Ok(id),
            _ => Err("values of this type are not built"),
        }
    }
    fn is_resource(&self, id: TypeId) -> bool {
        self.module.types[id.index()].repr == LRepr::Resource
    }
    fn by_block(&self, id: TypeId) -> bool {
        matches!(
            self.module.types[id.index()].repr,
            LRepr::Resource | LRepr::Region
        )
    }
    fn resource_charge(&self, id: TypeId) -> Option<u64> {
        let storage = self.recipes[id.index()].logical_size?;
        hirsel_core_layout::charge::resource(storage, self.module.types[id.index()].grant)
    }
    fn needs_drop(&self, id: TypeId) -> bool {
        self.recipes[id.index()].drop.is_some()
    }
    fn runs_code(&mut self, id: TypeId) -> bool {
        self.cleanup_code(id, true)
    }
    fn runs_known_code(&mut self, id: TypeId) -> bool {
        self.cleanup_code(id, false)
    }
    fn cleanup_code(&mut self, id: TypeId, rigid_may_run: bool) -> bool {
        let mode = usize::from(rigid_may_run);
        if let Some(r) = self.runs.get(id.index()).and_then(|row| row[mode]) {
            return r;
        }
        let r = self.runs_code_walk(id, rigid_may_run);
        self.runs
            .resize(self.runs.len().max(id.index() + 1), [None; 2]);
        self.runs[id.index()][mode] = Some(r);
        r
    }
    fn runs_code_walk(&self, id: TypeId, rigid_may_run: bool) -> bool {
        let mut seen = HashSet::default();
        seen.insert(id);
        let mut work = vec![id];
        while let Some(id) = work.pop() {
            if rigid_may_run && self.generic_names.contains_key(&id) {
                return true;
            }
            let Some(d) = &self.recipes[id.index()].drop else {
                continue;
            };
            if d.finalizer.is_some() {
                return true;
            }
            for f in d.fields.iter().flatten() {
                if hirsel_core_ir::failure::field_drop_can_fail(&f.ty, &mut |r| {
                    if seen.insert(r) {
                        work.push(r);
                    }
                }) {
                    return true;
                }
            }
        }
        false
    }
    fn size(&self, id: TypeId) -> u64 {
        held_size(
            self.module.types[id.index()].repr,
            &self.recipes[id.index()],
            false,
        )
        .expect("only fixed layouts are carried")
    }
    fn block(&self, id: TypeId) -> (u64, u64) {
        match &self.recipes[id.index()].layout {
            Layout::Fixed(f) => (f.size, f.align),
            Layout::Compact(_) => unreachable!("only fixed layouts are carried"),
        }
    }
}

fn clone_body_signature(row: TypeId) -> Signature {
    let place = PlaceTy::Declared(row);
    let [from, to] = [Loan::View, Loan::Mut].map(|loan| Param::Address { place, loan });
    Signature::new(vec![from, to], vec![], None)
}

fn finalizer_signature(e: &mut Emitter, row: TypeId) -> Signature {
    let param = if e.module.types[row.index()].repr == LRepr::Resource {
        let Ty::Ptr(pt) = e.node_ptr(FieldTy::Inline(TypeRef(row.0))) else {
            unreachable!("a node pointer")
        };
        Param::Borrow {
            pt,
            loan: Loan::Mut,
        }
    } else {
        Param::Address {
            place: PlaceTy::Declared(row),
            loan: Loan::Mut,
        }
    };
    Signature::new(vec![param], vec![], None)
}

fn int_of(ty: TyId) -> Option<(bool, u32)> {
    Ty::Scalar(scalar_kind(ty)?).int()
}

fn is_float(ty: TyId) -> bool {
    matches!(scalar_kind(ty), Some(Scalar::F32 | Scalar::F64))
}

pub(crate) fn closed(path: &DefPath) -> Option<u8> {
    if !path.package_is("core", "1") {
        return None;
    }
    hirsel_core_ir::CLOSED
        .iter()
        .position(|entry| path.is_core(entry))
        .map(|i| i as u8)
}

impl Program<'_> {
    fn check_entry(&self, fd: &FnDecl, refusals: &mut Vec<crate::Refusal>) {
        let core = |t: TyId, names: &[&str]| match self.types.kind(t) {
            TyKind::Adt(d, args) => {
                is_grant_type(&self.decls[d.0 as usize].path, names).then_some(args.as_slice())
            }
            _ => None,
        };
        let grants = crate::test_functions::entry_grants(self, fd);
        for param in &fd.params {
            if param.ty != ERROR
                && (param.mode != Mode::View
                    || (core(param.ty, &["Args"]).is_none() && core(param.ty, grants).is_none()))
            {
                refusals.push(refusal(
                    "PROG-3",
                    param.site,
                    "an entry parameter is an unmarked capability or `Args`",
                ));
            }
        }
        if fd.result != ERROR && core(fd.result, &["Result"]).is_none_or(|a| a[0] != UNIT) {
            refusals.push(refusal(
                "PROG-3",
                fd.result_site,
                "the entry returns `Result[(), E]`",
            ));
        }
    }
}

#[derive(Clone, Copy)]
enum Binding {
    Value(Option<ValueId>),
    Slot(Option<AddressId>),
}
#[derive(Clone, Copy)]
struct Var {
    ty: TyId,
    binding: Binding,
    origin: Origin,
    avail: Avail,
    at: NodeId,
    born: u32,
    depth: u32,
    frame_level: u32,
    flagged: bool,
    holds: u32,
    own: Option<cleanup::Own>,
    anchors: anchors::Fact,
    mut_anchor: bool,
    lent: PoolRange<(Place, anchors::Fact)>,
}

#[derive(Clone, Copy)]
struct At {
    place: Place,
    ty: TyId,
    shared: bool,
}

#[derive(Clone, Copy)]
enum Use {
    Value,
    Take,
    View(Hold),
    Mut(Hold),
}

#[derive(Clone, Copy)]
struct Acc {
    avail: Avail,
    at: Option<NodeId>,
    count: u32,
    merge: u32,
    edge: u32,
    descriptor: Option<u32>,
    anchors: u32,
}

#[derive(Default)]
struct Join {
    block: Option<BlockId>,
    descriptor: Option<u32>,
    anchors: u32,
    drop: Option<TypeId>,
    destination: Option<AddressId>,
}

struct BodyInstance {
    definition: usize,
    arguments: PoolRange<TyId>,
    hash: u64,
    row: (FuncId, SigId),
}

#[derive(Default)]
pub(crate) struct ClosedTypeFacts {
    kind: std::sync::OnceLock<Option<Kind>>,
    scoped_copies: std::sync::OnceLock<bool>,
    pub(super) admitted: std::sync::atomic::AtomicU8,
    pub(super) columns_none: std::sync::atomic::AtomicU8,
}

impl ClosedTypeFacts {
    #[inline]
    fn kind(&self, p: &Program<'_>, ty: TyId) -> Option<Kind> {
        *self
            .kind
            .get_or_init(|| (!has_param(&p.types, ty)).then(|| kind(&p.decls, &p.types, ty, &[])))
    }
}

#[derive(Clone, Copy)]
enum GeneratedKind {
    Closure,
    TaskEntry,
    FlowTransform,
}

struct Cx<'c, 'a, 'e> {
    p: &'c Program<'a>,
    at: ItemRef,
    item: Item<'a>,
    resolution: &'c hirsel_core_resolve::Resolution,
    uses: &'c [u32],
    node_start: u32,
    fd: std::borrow::Cow<'c, FnDecl>,
    definition: usize,
    header: NodeId,
    params: Vec<u16>,
    t: Local<'c>,
    type_limits: type_limits::TypeLimits<'c>,
    e: &'e mut Emitter,
    b: Body,
    versioned: bool,
    steps_in_source: bool,
    func: Option<FuncId>,
    static_fns: HashMap<ValueId, (FuncId, hirsel_core_ir::StaticId, Option<u64>)>,
    descriptor_recipes: templates::IdentityRecipes,
    flow_literals: HashSet<ValueId>,
    shared_flow_holds: &'c [std::sync::OnceLock<(u8, crate::ParamSet)>],
    local_flow_holds: Vec<Option<(u8, crate::ParamSet)>>,
    drop_types: HashMap<TypeId, TyId>,
    growth: growth::Growth,
    emitted: Option<SigId>,
    ir_item: ItemId,
    generated: bool,
    cur: Option<BlockId>,
    open: Vec<Inst>,
    open_anchors: Vec<Option<Anchor>>,
    side_buffers: (Vec<Inst>, Vec<Option<Anchor>>),
    broken: bool,
    node: NodeId,
    halted: Option<NodeId>,
    vars: Vec<Option<Var>>,
    log: Vec<(u32, Avail, NodeId, Option<u32>, u32)>,
    diffs: Vec<(u32, Avail, NodeId, Option<u32>, u32)>,
    exits: Vec<(usize, u32, u32)>,
    edge_buf: Vec<(u32, u32)>,
    acc: Vec<Acc>,
    touched: Vec<u32>,
    merges: u32,
    edges_seen: u32,
    born: u32,
    dead: bool,
    freezes: Vec<Freeze>,
    steps: Vec<PStep>,
    resolved_operand: Option<(NodeId, At)>,
    stepped_temporary: Option<NodeId>,
    mapped_error: Option<(NodeId, TyId, Option<ValueId>)>,
    depth: u32,
    synth_ty: TyId,
    tail_ty: TyId,
    scope_slots: Vec<u32>,
    writer_sites: Option<HashSet<NodeId>>,
    step_scopes: Vec<(u32, u32)>,
    copies: Vec<CopySize>,
    allocations: Vec<AllocationLayout>,
    has_work_code: bool,
    numeric_sites: Vec<scalar_abi::NumericSite>,
    nested: std::collections::BTreeMap<FuncId, GenericTemplate>,
    generated_ordinals: [HashMap<NodeId, usize>; 3],
    call_seq: u32,
    column_mut: bool,
    direct_call: Option<(u32, Option<SlotId>)>,
    direct_args: Vec<(usize, TypeId, NodeId)>,
    scalar_calls: Vec<u32>,
    callable_signatures: HashMap<TyId, callable_abi::CallableAbi>,
    callable_reps: Vec<Rep>,
    callable_regions: Vec<u32>,
    closure_header_params: Vec<(u32, u32, u32, TyId)>,
    callable_type_depth: u32,
    map_entries: HashMap<(TyId, TyId), maps::MapEntry>,
    key_functions: HashMap<(TyId, key_glue::KeyOp), (TypeId, FuncId, Rep)>,
    key_args: Vec<Arg>,
    #[cfg(test)]
    key_metadata_builds: usize,
    patterns: patterns::Patterns,
    call_scratch: Vec<calls::CallScratch>,
    diagnostic_callee: Option<calls::DiagnosticCallee>,
    discovery: calls::inference::DiscoveryState,
    open_result: Option<Box<types::OpenResult>>,
    joining: Option<arm_join::Joining>,
    array_parts: Vec<ValueId>,
    instance_rows: hashbrown::HashTable<BodyInstance>,
    instance_args: Vec<TyId>,
    binder_at: HashMap<(u32, u32), u32>,
    frames: Vec<Frame>,
    joins: Vec<Join>,
    synth: Vec<u8>,
    entry: bool,
    dest: Option<(ValueId, TypeId)>,
    return_place: Option<AddressId>,
    returned_local: Option<(u32, AddressId)>,
    destination: Option<(NodeId, AddressId, bool)>,
    wrapping: Option<Wrapping>,
    clone_to: Option<ValueId>,
    reps: HashMap<TyId, Result<Rep, &'static str>>,
    kind_cache: HashMap<TyId, (Kind, std::cell::Cell<Option<bool>>)>,
    closed_type_facts: &'c [ClosedTypeFacts],
    owners: Vec<cleanup::Owner>,
    owner_buf: Vec<cleanup::Owner>,
    retained_owners: Vec<usize>,
    reached_temps: Vec<temporaries::Reached>,
    entry_setup: Vec<Inst>,
    epoch: u64,
    fail_cache: Option<((u64, usize, usize), BlockId)>,
    failing: bool,
    edge: Option<cleanup::Edge>,
    pending: Option<(AddressBase, TypeId)>,
    out: CoreCheck,
    capture_frame: Option<closures::CaptureFrame>,
    adapter_regions: Vec<(TyId, ValueId)>,
    enclosing_frame: Option<&'e closures::EnclosingFrame<'e>>,
    inherited_refusal: bool,
    has_callback_parameters: bool,
    frame_level: u32,
    descriptors: closures::Descriptors,
    anchors: anchors::Anchors,
    anchor_path: Vec<anchors::Component>,
    frame_binders: Option<HashMap<u32, bool>>,
    frame_slots: HashMap<SlotId, frame_lists::FrameList>,
    frame_string_copies: Vec<(NodeId, u64)>,
    asserts: builtins::AssertCapture,
}

mod scratch;
use scratch::CxScratch;

pub(crate) const SILENT_HALT: &str = "emission halted without a reported reason";
impl<'c, 'a, 'e> Cx<'c, 'a, 'e> {
    fn generated_name(&mut self, kind: GeneratedKind, site: NodeId) -> String {
        let ordinals = &mut self.generated_ordinals[kind as usize];
        let next = ordinals.len();
        let ordinal = ordinals.entry(site).or_insert(next);
        let suffix = match kind {
            GeneratedKind::Closure => "$closure",
            GeneratedKind::TaskEntry => "$task_entry",
            GeneratedKind::FlowTransform => "$flow_transform",
        };
        format!("{}{suffix}{ordinal}", self.fd.path.0.name)
    }

    #[inline(always)]
    fn kind(&self, n: NodeId) -> NodeKind {
        self.item.tree.node(n).kind
    }
    #[inline(always)]
    fn kids(&self, n: NodeId) -> &'a [NodeId] {
        let item = self.item;
        item.tree.children(n)
    }
    #[inline(always)]
    fn token_text(&self, n: NodeId) -> &'a str {
        let item = self.item;
        match item.tree.node(n).token {
            Some(t) => item.tree.token_text(item.text, t),
            None => "",
        }
    }
    #[inline(always)]
    fn token_kind(&self, n: NodeId) -> Option<TokenKind> {
        let t = self.item.tree.node(n).token?;
        Some(self.item.tree.tokens[t.0 as usize].kind)
    }
    fn shown(&self, ty: TyId) -> String {
        self.shown_in(ty, &self.fd)
    }

    fn shown_in(&self, ty: TyId, function: &FnDecl) -> String {
        let symbols = &self.p.index.symbols;
        let binders = &self.p.items[self.at.module as usize][self.at.item as usize]
            .resolution
            .binders;
        let root = |r: &Root, s: &mut String| {
            let name = match *r {
                Root::Parameter(i) => function.params.get(i as usize).map(|q| q.name),
                Root::Generic(i) => function.generics.get(i as usize).map(|g| g.name),
                Root::Local(b) => binders.get(b as usize).map(|b| b.name),
                Root::CallableParameter { index, .. } => {
                    s.push_str(&format!("in callable parameter {}", index + 1));
                    return;
                }
                Root::Enclosing => None,
            };
            s.push_str("in ");
            s.push_str(name.map_or("r", |n| symbols.text(n)));
        };
        crate::decls::shown(&self.p.decls, &self.t, ty, &root)
    }

    fn refuse(&mut self, rule: &str, n: NodeId, message: impl Into<String>) {
        self.refuse_at(rule, self.span(n), message);
    }
    fn refuse_at(&mut self, rule: &str, span: Span, message: impl Into<String>) {
        self.refuse_from(rule, span, vec![], message);
    }
    fn refuse_from(
        &mut self,
        rule: &str,
        span: Span,
        causal: Vec<Cause>,
        message: impl Into<String>,
    ) {
        let mut r = refusal(rule, self.p.site_span(self.at, span), message);
        r.causal = causal;
        self.push_refusal(r);
    }
    fn refuse_compared(
        &mut self,
        rule: &str,
        n: NodeId,
        declared: impl Into<String>,
        required: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.refuse_compared_at(rule, self.span(n), declared, required, message);
    }
    fn refuse_compared_at(
        &mut self,
        rule: &str,
        span: Span,
        declared: impl Into<String>,
        required: impl Into<String>,
        message: impl Into<String>,
    ) {
        let site = self.p.site_span(self.at, span);
        self.push_refusal(refusal(rule, site, message).with_comparison(declared, required));
    }
    fn refuse_literal(&mut self, n: NodeId, negate: bool, ty: String, message: String) {
        self.refuse_literal_as("LANG-3", n, negate, ty, message);
    }
    fn refuse_literal_as(
        &mut self,
        rule: &str,
        n: NodeId,
        negate: bool,
        ty: String,
        message: String,
    ) {
        let written = format!("{}{}", if negate { "-" } else { "" }, self.token_text(n));
        self.refuse_compared(rule, n, written, ty, message);
    }
    fn written_mode(&self, a: NodeId) -> &'static str {
        match self.kind(a) {
            NodeKind::BytesArgument => "bytes",
            NodeKind::StepsArgument => "steps",
            NodeKind::Unary => match self.token_text(a) {
                "mut" => "mut",
                "view" => "view",
                "take" => "take",
                _ => "unmarked",
            },
            _ => "unmarked",
        }
    }
    fn refuse_label(&mut self, a: NodeId, field: Option<&str>, message: String) {
        let written = if self.kind(a) == NodeKind::LabelledArgument {
            format!("{}:", self.token_text(a))
        } else {
            "positional".to_owned()
        };
        let required = field.map_or("positional".to_owned(), |f| format!("{f}:"));
        self.refuse_compared("LANG-9", a, written, required, message);
    }
    fn push_refusal(&mut self, mut r: Refusal) {
        crate::cost_scope!("phase", "diagnostics/gaps");
        self.attach_callee_refusal(&mut r);
        let resolved = &self.p.items[self.at.module as usize][self.at.item as usize].resolution;
        let restated = resolved.diagnostics.iter().any(|d| {
            d.rule == r.rule
                && (d.primary.module, d.primary.item, d.primary.span.start)
                    == (r.primary.module, r.primary.item, r.primary.span.start)
        });
        if !restated {
            self.out.refusals.push(r);
        }
        self.halt();
    }
    fn cause(&self, n: NodeId) -> hirsel_core_resolve::Site {
        self.p.site_span(self.at, self.span(n))
    }
    fn declared_at(&self, s: u32) -> hirsel_core_resolve::Site {
        self.p.items[self.at.module as usize][self.at.item as usize]
            .resolution
            .binders[s as usize]
            .site
    }
    fn span(&self, n: NodeId) -> Span {
        self.item.tree.node(n).origin.span
    }
    fn op_span(&self, n: NodeId) -> Span {
        match self.item.tree.node(n).token {
            Some(t) => self.item.token_span(t),
            None => self.span(n),
        }
    }
    fn close_brace(&self, n: NodeId) -> Span {
        let s = self.span(n);
        Span {
            start: s.end.saturating_sub(1),
            end: s.end,
        }
    }
    fn gap(&mut self, n: NodeId, what: &'static str) {
        crate::cost_scope!("phase", "diagnostics/gaps");
        if !self.out.gaps.iter().any(|g| g.what == what) {
            let site = self.p.site(self.at, n);
            self.out.gaps.push(Gap::new(site, what));
        }
        self.halt();
    }
    fn halt(&mut self) {
        self.halted.get_or_insert(self.node);
        self.broken = true;
        self.cur = None;
    }
    fn payload_argument(&self, mut result: TyId, argument: TyId, mut want: Want) -> Option<Want> {
        for depth in 0..want.payload {
            if result == argument && matches!(self.t.kind(result), TyKind::Param(_)) {
                want.payload -= depth;
                return Some(want);
            }
            result = self.result_parts(result)?.1;
        }
        None
    }
    fn coerce(&mut self, t: TyId, mut w: Want, n: NodeId) {
        let Some(t) = self.expected_part(t, w) else {
            return;
        };
        w.payload = 0;
        self.out.counts.types += 1;
        if t == w.ty {
            return;
        }
        match self.region_fit(t, w.ty) {
            Some(true) => return,
            Some(false) => {
                let (a, b) = (self.shown(w.ty), self.shown(t));
                let message =
                    format!("expected `{a}`, found `{b}`, whose region does not outlive it");
                self.refuse_compared("MEM-6", n, b, a, message);
                return;
            }
            None => {}
        }
        let plain_view = self.plain_view(t, w.ty);
        let viewed = w.view
            && (matches!(self.t.kind(t), TyKind::View(x) if *x == w.ty)
                || crate::decls::stable_parameter(&self.p.decls, &self.t, t, w.ty));
        let scoped_callable = self.scoped_callable_view(t, w.ty);
        let callable = matches!((self.t.kind(t), self.t.kind(w.ty)),
            (TyKind::Fn(a, ar, aw, ak), TyKind::Fn(b, br, bw, bk))
                if a == b && ar == br && (ak == bk || matches!((ak,bk), (Callable::OwnSend, Callable::Own) | (Callable::ScopedView, Callable::Scoped))) && aw.fits(*bw))
            || scoped_callable
            || self.plain_callable_fit(t, w.ty);
        if !callable
            && matches!(
                (self.t.kind(t), self.t.kind(w.ty)),
                (TyKind::Fn(..), TyKind::Fn(..))
            )
        {
            self.refuse_callable_fit(n, t, w.ty);
            return;
        }
        let sequence = matches!((self.t.kind(w.ty), self.t.kind(t)),
            (TyKind::Adt(d, a), TyKind::Adt(e, b))
                if a == b && is_core_prelude(&self.p.decls[d.index()].path, &["SeqSpan"])
                    && is_core_prelude(&self.p.decls[e.index()].path, &["IndexedSpan"]));
        let stable = matches!(self.t.kind(w.ty), TyKind::View(x)
            if crate::decls::stable_parameter(&self.p.decls, &self.t, t, *x));
        if t != w.ty
            && !viewed
            && !plain_view
            && !sequence
            && !callable
            && !stable
            && t != NEVER
            && !mentions_error(&self.t, t)
            && !mentions_error(&self.t, w.ty)
        {
            let (a, b) = (self.shown(w.ty), self.shown(t));
            let message = self.spelled(n, format!("expected `{a}`, found `{b}`"), t, w.ty);
            let previous = self.diagnostic_callee;
            if previous.is_none()
                && self.kind(n) == NodeKind::Call
                && let Some(callee) = self.named_callee(self.kids(n)[0])
            {
                self.diagnostic_callee = Some(calls::DiagnosticCallee::Named(callee, n, None));
            }
            let mut row = refusal("LANG-11", self.cause(n), message).with_comparison(b, a);
            if self.diagnostic_callee.is_some() {
                self.explain_fit(&mut row, n, self.fixed_failure(t, w.ty));
            }
            self.push_refusal(row);
            self.diagnostic_callee = previous;
        }
    }

    fn outlives_root(&self, a: Root, b: Root, a_ty: TyId, b_ty: TyId) -> bool {
        if a == b {
            return true;
        }
        let signature = |r: Root| matches!(r, Root::Generic(_) | Root::Parameter(_));
        match (a, b) {
            (Root::Local(x), Root::Local(y)) => {
                let (Some(x), Some(y)) = (self.vars[x as usize], self.vars[y as usize]) else {
                    return false;
                };
                (x.frame_level, x.depth) < (y.frame_level, y.depth)
            }
            (a, Root::Local(_)) => signature(a),
            _ if signature(a) && signature(b) => {
                let mut seen = vec![a_ty];
                let mut i = 0;
                while i < seen.len() {
                    if seen[i] == b_ty {
                        return true;
                    }
                    for &(p, q) in &self.fd.outlives {
                        if p == seen[i] && !seen.contains(&q) {
                            seen.push(q);
                        }
                    }
                    i += 1;
                }
                false
            }
            _ => false,
        }
    }

    fn diverge_if_never(&mut self, t: TyId, n: NodeId) {
        if t == NEVER && self.live() {
            self.end(Terminator::Unreachable, Some(n));
        }
    }
    fn live(&self) -> bool {
        self.cur.is_some()
    }
    fn anchor(&self, n: NodeId) -> Option<Anchor> {
        let s = self.item.tree.node(n).origin.span;
        (!self.generated).then_some(Anchor {
            item: self.ir_item,
            start: s.start,
            end: s.end,
        })
    }
    fn value(&mut self, t: Ty) -> ValueId {
        self.b.values.push(t);
        ValueId(self.b.values.len() as u32 - 1)
    }
    #[inline(always)]
    fn inst(&mut self, i: Inst, n: NodeId) {
        crate::cost_scope!("phase", "CoreIR emission");
        if self.live() && self.emits_within_noalloc(&i, n) {
            if let Inst::Call { call } = i
                && self.growth.cold
            {
                self.b.calls[call.index()].cold = true;
            }
            self.open.push(i);
            self.open_anchors.push(self.anchor(n));
        }
    }
    pub(super) fn callback_step_to(&mut self, n: NodeId, fail: Option<BlockId>) {
        self.inst(Inst::Step { fail }, n);
    }
    fn rep_at(&mut self, ty: TyId, n: NodeId) -> Option<Rep> {
        self.rep(ty).map_err(|what| self.gap(n, what)).ok()
    }
    fn place_row(&mut self, ty: TyId, what: &'static str, n: NodeId) -> Option<TypeId> {
        match self.rep_at(ty, n)? {
            Rep::Place(id) => Some(id),
            _ => {
                self.gap(n, what);
                None
            }
        }
    }
    fn named<T>(&mut self, found: Option<T>, what: &'static str, n: NodeId) -> Option<T> {
        if found.is_none() {
            self.gap(n, what);
        }
        found
    }
    fn prelude(&mut self, name: &str, n: NodeId) -> Option<crate::types::DeclId> {
        let found = self.p.core_decl(name);
        self.named(found, "a built-in without the core prelude is not built", n)
    }
    fn stored_at(&mut self, ty: TyId, what: &'static str, n: NodeId) -> Option<PlaceTy> {
        let stored = self.rep_at(ty, n)?.stored();
        if stored.is_none() {
            self.gap(n, what);
        }
        stored
    }
    fn ir_ty(&mut self, ty: TyId) -> Option<Ty> {
        self.rep(ty).ok().and_then(|r| r.ty(self.e))
    }
    fn address(&mut self, base: AddressBase, steps: &[Step], ty: PlaceTy, n: NodeId) -> AddressId {
        crate::cost_scope!("phase", "CoreIR emission");
        if steps.is_empty()
            && let AddressBase::Value(v) = base
            && let Some(Inst::Pointer { result, address }) = self.open.last()
            && *result == v
            && self.open_anchors.last() == Some(&self.anchor(n))
        {
            let from = &self.b.addresses[address.index()];
            if matches!(from.base, AddressBase::Value(_)) && from.steps.len == 0 && from.ty == ty {
                return *address;
            }
        }
        let fail = if steps.iter().any(|s| matches!(s, Step::Element(_))) {
            self.fail_to(n)
        } else {
            None
        };
        let steps = PoolRange::push(&mut self.b.pools.steps, steps.iter().copied());
        self.b.addresses.push(AddressInfo { base, steps, ty });
        let address = AddressId(self.b.addresses.len() as u32 - 1);
        self.inst(Inst::Address { address, fail }, n);
        address
    }
    fn fields_of(&mut self, base: AddressBase, id: TypeId, n: NodeId) -> AddressId {
        if !self.e.by_block(id) {
            return self.address(base, &[], PlaceTy::Declared(id), n);
        }
        if let AddressBase::Value(v) = base
            && let Ty::Ptr(pt) = self.b.values[v.index()]
            && self.e.module.pointees[pt.index()] == Pointee::Node(FieldTy::Inline(TypeRef(id.0)))
        {
            return self.address(base, &[], PlaceTy::Declared(id), n);
        }
        self.address(base, &[Step::Deref], PlaceTy::Declared(id), n)
    }
    pub(super) fn carrier_storage_ptr(&mut self, header: ValueId) -> Ty {
        let header_ty = self.b.values[header.index()];
        let Some(Pointee::Place(place)) = self.e.pointee_of(header_ty).cloned() else {
            panic!("carrier_storage_ptr expected place pointer, got {header_ty:?}");
        };
        let edge = hirsel_core_ir::carrier_edge(&self.e.module.types, place)
            .expect("carrier_storage_ptr expected carrier row")
            .clone();
        self.e.storage_ptr(edge)
    }
    fn pointer(&mut self, address: AddressId, n: NodeId) -> ValueId {
        let ty = self.e.place_ptr(self.b.addresses[address.index()].ty);
        let result = self.value(ty);
        self.inst(Inst::Pointer { result, address }, n);
        self.note_pointer(result, address);
        result
    }
    fn copy_to(&mut self, to: AddressId, from: ValueId, id: TypeId, n: NodeId) {
        let transfer = if !self.e.recipes[id.index()].plain {
            self.consume(Some(from), n);
            Transfer::Move
        } else if let Some(Pointee::Place(PlaceTy::Declared(source))) =
            self.e.pointee_of(self.b.values[from.index()])
            && !self.e.recipes[source.index()].plain
        {
            Transfer::Lend
        } else {
            Transfer::Plain
        };
        self.copy_bytes_to(to, from, id, transfer, n);
    }
    pub(super) fn copy_lent(&mut self, to: AddressId, from: ValueId, id: TypeId, n: NodeId) {
        let transfer = if !self.e.recipes[id.index()].plain && !self.e.needs_drop(id) {
            self.consume(Some(from), n);
            Transfer::Move
        } else if self.e.needs_drop(id) {
            Transfer::Lend
        } else {
            Transfer::Plain
        };
        self.copy_bytes_to(to, from, id, transfer, n);
    }
    pub(super) fn install_view(
        &mut self,
        to: AddressId,
        elem: TyId,
        pointer: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let r = match self.rep(elem) {
            Ok(r) => r,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        match r {
            Rep::Scalar(t) => {
                let at = self.address(AddressBase::Value(pointer), &[], PlaceTy::Value(t), n);
                let value = self.read_bits(at, t, n);
                self.inst(Inst::Store { address: to, value }, n);
            }
            Rep::Place(id) if self.live() => self.copy_bytes_to(to, pointer, id, Transfer::Lend, n),
            Rep::None | Rep::Place(_) => {}
        }
        Some(())
    }
    fn ret(&mut self, v: Option<ValueId>, n: NodeId) {
        if !self.live() {
            return;
        }
        if self.return_descriptor(v) {
            return;
        }
        self.return_place_anchors();
        if !self.live() {
            return;
        }
        let v = match (self.dest, v) {
            (Some((dest, id)), Some(v)) => {
                if let Ok(Rep::Scalar(t)) = self.rep(self.fd.result) {
                    let to = self.address(AddressBase::Value(dest), &[], PlaceTy::Value(t), n);
                    self.inst(
                        Inst::Store {
                            address: to,
                            value: v,
                        },
                        n,
                    );
                } else {
                    let to = self.return_place.unwrap_or_else(|| {
                        self.address(AddressBase::Value(dest), &[], PlaceTy::Declared(id), n)
                    });
                    if self.lends(self.fd.result, id) {
                        self.copy_lent(to, v, id, n);
                    } else {
                        self.copy_to(to, v, id, n);
                    }
                    if self.e.runs_code(id) && self.drop_id(self.fd.result).is_some() {
                        self.pending = Some((AddressBase::Address(to), id));
                    }
                }
                None
            }
            _ => v,
        };
        self.unwind(0, 0, n);
        if let Some(to) = self.clone_to {
            self.clone_return(to, n);
            return;
        }
        let r = PoolRange::push(&mut self.b.pools.values, v);
        self.end(Terminator::Return(r), Some(n));
    }
    fn clone_return(&mut self, to: ValueId, n: NodeId) {
        let Some((dest, rid)) = self.dest else {
            return self.gap(n, "this clone body's result is not built");
        };
        let copy = self.address(AddressBase::Value(dest), &[], PlaceTy::Declared(rid), n);
        let copy = self.pointer(copy, n);
        let target = self.address(AddressBase::Value(to), &[], PlaceTy::Declared(rid), n);
        self.copy_to(target, copy, rid, n);
        let r = PoolRange::push(&mut self.b.pools.values, []);
        self.end(Terminator::Return(r), Some(n));
    }

    fn edge(&mut self, target: BlockId, args: &[ValueId]) -> EdgeId {
        let args = PoolRange::push(&mut self.b.pools.values, args.iter().copied());
        self.b.edges.push(Edge {
            target,
            args,
            cold: false,
        });
        EdgeId(self.b.edges.len() as u32 - 1)
    }
    fn jump(&mut self, target: BlockId, args: &[ValueId], n: NodeId) {
        if self.live() {
            let e = self.edge(target, args);
            self.end(Terminator::Jump(e), Some(n));
        }
    }
    fn block_params(&self, blk: BlockId) -> Vec<ValueId> {
        let r = self.b.blocks[blk.index()].params;
        r.get(&self.b.pools.values).unwrap_or_default().to_vec()
    }
    fn run_row(&mut self, row: Result<(FuncId, SigId), &'static str>, body: NodeId) {
        self.node = body;
        match row {
            Ok((func, sig)) => {
                self.func = Some(func);
                self.emitted = Some(sig);
                let dest = self.e.module.signatures[sig.index()].dest;
                let sig_params = self.e.module.signatures[sig.index()].params.clone();
                let mut tys = Vec::with_capacity(usize::from(dest.is_some()) + sig_params.len());
                if let Some(id) = dest {
                    tys.push(self.e.decl_ptr(id));
                }
                for p in sig_params {
                    tys.push(p.word(|place| self.e.place_ptr(place)));
                }
                let entry = self.new_block(&tys);
                self.start(entry);
                if let Some(id) = dest {
                    let params = self.b.blocks[entry.index()].params;
                    self.dest = Some((self.b.pools.values[params.start as usize], id));
                }
                if let Some(i) = closed(&self.fd.path) {
                    self.runtime_row(hirsel_core_ir::RtOp::Closed(i), &[], body);
                }
            }
            Err(what) => {
                let site = self.fd.site;
                self.out.gaps.push(Gap::new(site, what));
                self.halt();
            }
        }
        let entry_params = if self.func.is_some() {
            self.block_params(BlockId(0))
        } else {
            vec![]
        };
        let mut k = usize::from(self.dest.is_some());
        if let Some(frame) = &mut self.capture_frame {
            frame.environment = entry_params.get(k).copied();
            k += 1;
        }
        let p: &'c Program<'a> = self.p;
        let fd = self.fd.clone();
        let mut written_parameters = vec![];
        for (parameter_index, pd) in fd.params.iter().enumerate() {
            let carried = self.ir_ty(pd.ty).is_some() || pd.mode == Mode::Mut;
            let sig_param = (carried && k < entry_params.len()).then(|| {
                let idx = k - usize::from(self.dest.is_some());
                k += 1;
                (entry_params[k - 1], idx)
            });
            let v = sig_param.map(|(raw, idx)| {
                if pd.mode != Mode::Mut
                    && self.live()
                    && let Some(sig) = self.emitted
                    && let Some(Param::Address {
                        place: place @ PlaceTy::Value(t),
                        ..
                    }) = self.e.module.signatures[sig.index()]
                        .params
                        .get(idx)
                        .copied()
                {
                    let at = self.address(AddressBase::Value(raw), &[], place, body);
                    self.read_bits(at, t, body)
                } else {
                    raw
                }
            });
            let mut callable_ty = pd.ty;
            while let TyKind::Anchored(inner, _) | TyKind::View(inner) = self.t.kind(callable_ty) {
                callable_ty = *inner;
            }
            if pd.mode != Mode::Mut && matches!(self.t.kind(callable_ty), TyKind::Fn(..)) {
                self.b.callable_parameters.extend(v);
            }
            if let Some(&slot) = self.binder_at.get(&(pd.site.span.start, pd.site.span.end)) {
                let origin = match pd.mode {
                    Mode::View | Mode::Bytes | Mode::Steps => Origin::ViewParam,
                    Mode::Mut => Origin::MutParam,
                    Mode::Take => Origin::TakeParam,
                };
                let binding = match (pd.mode, v) {
                    (_, Some(raw))
                        if matches!(
                            self.e.pointee_of(self.b.values[raw.index()]),
                            Some(Pointee::Writer(_))
                        ) =>
                    {
                        Binding::Value(Some(raw))
                    }
                    // A finalizer borrows its resource's block: `t` is bound to the
                    // block pointer and its fields are where it points. No holder slot
                    // is made, as storing a borrowed pointer into one would forge an owner.
                    (Mode::Mut, Some(v))
                        if self.live()
                            && self
                                .fd
                                .drop_of
                                .is_some_and(|d| p.decls[d.index()].repr == Repr::Resource) =>
                    {
                        match self.rep(pd.ty) {
                            Ok(Rep::Place(_)) => Binding::Value(Some(v)),
                            _ => Binding::Slot(None),
                        }
                    }
                    (Mode::Mut, Some(v)) if self.live() => {
                        let ty = match self.rep(pd.ty) {
                            Ok(Rep::None) => self
                                .e
                                .type_row(p, &mut self.t, pd.ty)
                                .map(PlaceTy::Declared),
                            Ok(r) => r.stored(),
                            Err(_) => None,
                        };
                        Binding::Slot(
                            ty.map(|ty| self.address(AddressBase::Value(v), &[], ty, body)),
                        )
                    }
                    (Mode::Take, _) => Binding::Slot(self.slot(pd.ty, v, body)),
                    _ => Binding::Value(v),
                };
                self.declare(slot, pd.ty, binding, origin, body);
                self.has_callback_parameters |= self.contains_callback(pd.ty);
                self.parameter_anchors(slot, pd.ty, pd.mode, parameter_index as u32);
                self.own(slot, body);
                written_parameters.push((parameter_index, slot, pd.ty, pd.mode));
            }
        }
        for (index, slot, ty, mode) in written_parameters {
            self.written_parameter_anchors(index, slot, ty, mode);
        }
        if mentions_error(&self.t, self.fd.callable) {
            self.inherited_refusal = true;
            self.halt();
        }
        if self.fd.clone_of.is_some() && self.live() {
            self.clone_to = entry_params.get(k).copied();
            if let Ok(Rep::Place(id)) = self.rep(self.fd.result) {
                let slot = self.new_slot(PlaceTy::Declared(id), body);
                let at = self.pointer(slot, body);
                self.dest = Some((at, id));
            }
        }
        if self.steps_in_source && self.live() {
            let fail = self.fail_to(body);
            self.inst(Inst::StackCheck { fail }, body);
        }
        if self.fd.drop_of.is_some() || self.fd.clone_of.is_some() {
            self.source_step(body);
        }
        if let Some((dest, id)) = self.dest
            && !self.is_view(self.fd.result)
            && !matches!(self.rep(self.fd.result), Ok(Rep::Scalar(_)))
            && !matches!(*self.t.kind(self.fd.result), TyKind::Param(i)
                if self.params[i as usize] & (INTEGER | FLOAT) != 0)
        {
            self.return_place =
                Some(self.address(AddressBase::Value(dest), &[], PlaceTy::Declared(id), body));
        }
        let v = self.return_operand(body);
        self.ret(v, body);
        self.debug_bindings();
        self.frame_ceiling();
    }
    fn can_construct(&self, n: NodeId) -> bool {
        match self.kind(n) {
            NodeKind::Call | NodeKind::Tuple | NodeKind::Array | NodeKind::RepeatArray => true,
            NodeKind::Group | NodeKind::Ascription => self.can_construct(self.kids(n)[0]),
            NodeKind::Block => self
                .block_tail(n)
                .is_some_and(|tail| self.can_construct(tail)),
            NodeKind::If => self.kids(n)[1..].iter().any(|&arm| self.can_construct(arm)),
            NodeKind::Match => self.kids(n)[1..]
                .iter()
                .any(|&arm| self.can_construct(*self.kids(arm).last().unwrap())),
            NodeKind::Path => matches!(
                self.p.target(self.at, n),
                Some(Target::ContextualConstructor { .. })
            ),
            _ => false,
        }
    }

    fn may_return(&self, n: NodeId) -> bool {
        match self.kind(n) {
            NodeKind::Return | NodeKind::Try => true,
            NodeKind::Closure | NodeKind::ScopedClosure => false,
            _ => self.kids(n).iter().any(|&child| self.may_return(child)),
        }
    }

    fn returned_local(&self, body: NodeId) -> Option<u32> {
        let tail = self.block_tail(body)?;
        let local = self.returned_binding(tail)?;
        let stmts = self.kids(body);
        let start = stmts.iter().position(|&stmt| {
            matches!(self.kind(stmt), NodeKind::Let | NodeKind::LetMut)
                && self.binder(self.kids(stmt)[0]) == Some(local)
        })?;
        stmts[start..]
            .iter()
            .all(|&stmt| self.returns_only(stmt, local))
            .then_some(local)
    }

    fn block_tail(&self, n: NodeId) -> Option<NodeId> {
        let &tail = self.kids(n).last()?;
        (self.kind(tail) == NodeKind::ExpressionStatement).then(|| self.kids(tail)[0])
    }

    fn returned_binding(&self, n: NodeId) -> Option<u32> {
        match self.kind(n) {
            NodeKind::Return | NodeKind::Group => self.returned_binding(*self.kids(n).first()?),
            NodeKind::Unary if self.token_text(n) == "take" => {
                self.returned_binding(self.kids(n)[0])
            }
            NodeKind::Block => self.returned_binding(self.block_tail(n)?),
            NodeKind::If if self.kids(n).len() == 3 => {
                let local = self.returned_binding(self.kids(n)[1])?;
                (self.returned_binding(self.kids(n)[2]) == Some(local)).then_some(local)
            }
            NodeKind::Match => {
                let mut arms = self.kids(n)[1..].iter();
                let arm_result = |&arm| self.returned_binding(*self.kids(arm).last()?);
                let local = arm_result(arms.next()?)?;
                arms.all(|arm| arm_result(arm) == Some(local))
                    .then_some(local)
            }
            NodeKind::Path => match self.resolved(n)? {
                use_ if !use_.projections.is_empty() => None,
                use_ => match use_.target {
                    Target::Binder(id) => Some(id),
                    _ => None,
                },
            },
            _ => None,
        }
    }

    fn returns_only(&self, n: NodeId, local: u32) -> bool {
        match self.kind(n) {
            NodeKind::Return => {
                self.returned_binding(n) == Some(local)
                    && self
                        .kids(n)
                        .iter()
                        .all(|&child| self.returns_only(child, local))
            }
            NodeKind::Try => false,
            NodeKind::Closure | NodeKind::ScopedClosure => true,
            _ => self
                .kids(n)
                .iter()
                .all(|&child| self.returns_only(child, local)),
        }
    }

    fn return_operand(&mut self, n: NodeId) -> Option<ValueId> {
        self.expr_into(n, expect(self.fd.result), self.return_place)
            .1
    }

    fn fixed_want(&self, want: Want) -> bool {
        want.payload == 0 && !has_hole(&self.t, want.ty)
    }

    fn expr(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        self.out.counts.nodes += 1;
        let want = want.filter(|w| w.ty != HOLE);
        let (mut t, mut v) = self.checked(n, want);
        if self.out.resource_refusal.is_some() {
            return (ERROR, None);
        }
        let want = want.filter(|w| !has_hole(&self.t, w.ty));
        if let Some(w) = want
            && w.payload == 0
            && t == w.ty
            && t != NEVER
            && !matches!(self.t.kind(t), TyKind::View(_) | TyKind::Anchored(..))
        {
            self.out.counts.types += 1;
            return (t, v);
        }
        if let Some(w) = want.filter(|w| w.payload == 0)
            && let Some((payload, value)) = self.payload_view_value(t, v, w.ty, n)
        {
            t = payload;
            v = value;
            if !self.is_view(t)
                && self.copies(t)
                && let Some(from) = v
                && let Ok(Rep::Place(id)) = self.rep(t)
            {
                v = Some(self.snapshot(from, id, n));
            }
            self.anchor_payload(n, t, v);
        }
        if let Some(w) = want.filter(|w| w.payload == 0)
            && t != w.ty
            && self.plain_callable_fit(t, w.ty)
        {
            v = self.fit_plain_callable(v, w.ty, n);
            t = w.ty;
            self.synth_ty = t;
        }
        if let Some(w) = want.filter(|w| w.payload == 0)
            && self.scoped_callable_view(t, w.ty)
        {
            self.fit_scoped_descriptor(t, v, n);
            self.anchor_payload(n, w.ty, v);
            if let Some(from) = v {
                match self.rep(w.ty) {
                    Ok(Rep::Place(id)) => {
                        let borrowed = self.snapshot(from, id, n);
                        self.anchor_payload(n, w.ty, Some(borrowed));
                        v = Some(borrowed);
                    }
                    Err(what) => self.gap(n, what),
                    _ => unreachable!("a scoped callable has a carrier"),
                }
            }
            t = w.ty;
            self.synth_ty = t;
        }
        match want {
            Some(w) if t != NEVER && w.payload != 0 => {
                self.coerce(t, w, n);
                (t, v)
            }
            Some(w) if t != NEVER => {
                self.coerce(t, w, n);
                if self.plain_view(t, w.ty) {
                    return (w.ty, self.read_plain_view(w.ty, v, n));
                }
                let kept = w.view && matches!(self.t.kind(t), TyKind::View(x) if *x == w.ty);
                (if kept { t } else { w.ty }, v)
            }
            _ => (t, v),
        }
    }

    fn expr_hinted(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        self.out.counts.nodes += 1;
        self.checked(n, want)
    }

    fn checked(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        if self.out.resource_refusal.is_some() || want.is_some_and(|w| !self.admit_type(w.ty, n)) {
            return (ERROR, None);
        }
        if let Some((node, ty, value)) = self.mapped_error
            && node == n
        {
            self.mapped_error = None;
            self.temp(ty, value);
            return (ty, value);
        }
        let outer = std::mem::replace(&mut self.node, n);
        let (t, v) = self.expr_inner(n, want);
        if self.out.resource_refusal.is_some() || !self.admit_type(t, n) {
            self.node = outer;
            self.synth_ty = ERROR;
            return (ERROR, None);
        }
        if self.e.editor_types.is_some() {
            self.editor_type(self.span(n), t);
        }
        if !self.versioned && t > HOLE && matches!(self.t.kind(t), TyKind::Vector(_)) {
            self.versioned = true;
        }
        self.flow_expression(n, t);
        if matches!(self.kind(n), NodeKind::Closure | NodeKind::ScopedClosure)
            && let Some(v) = v
        {
            self.flow_literals.insert(v);
        }
        if t.0 > HOLE.0 && self.anchor_tracked(t) {
            self.finish_anchors(n, t, v);
        } else {
            self.anchors.last = 0;
        }
        self.node = outer;
        self.synth_ty = t;
        self.diverge_if_never(t, n);
        if v.is_none()
            && self.halted.is_none()
            && self.live()
            && matches!(self.rep(t), Ok(Rep::Scalar(_) | Rep::Place(_)))
        {
            self.halted = Some(n);
        }
        (t, v)
    }

    fn expr_inner(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        crate::cost_scope!("construct", format!("{:?}", self.kind(n)));
        crate::cost_scope!(
            "construct-state",
            format!(
                "{:?}/{}",
                self.kind(n),
                if self.broken { "gap" } else { "live" }
            )
        );
        let c = self.kids(n);
        let want = want.filter(|w| {
            w.payload == 0
                || matches!(
                    self.kind(n),
                    NodeKind::Group
                        | NodeKind::Path
                        | NodeKind::Block
                        | NodeKind::If
                        | NodeKind::Loop
                        | NodeKind::Labelled
                        | NodeKind::Call
                        | NodeKind::Try
                        | NodeKind::Match
                        | NodeKind::Region
                        | NodeKind::Bound
                )
        });
        match self.kind(n) {
            NodeKind::Group => self.result_expr(c[0], want),
            NodeKind::Ascription => {
                let ty = self.ty(c[1]);
                if ty == ERROR {
                    return (ERROR, None);
                }
                let to = self.destination.filter(|&(node, to, _)| {
                    node == n
                        && matches!(self.rep(ty), Ok(Rep::Place(id))
                            if self.b.addresses[to.index()].ty == PlaceTy::Declared(id))
                });
                let (address, fresh) = to.map_or((None, false), |(_, to, fresh)| (Some(to), fresh));
                let hint = Want::new(ty).borrowing_bytes(want.is_some_and(|w| w.borrow_bytes));
                self.expr_into_field(c[0], Some(hint), address, fresh)
            }
            NodeKind::Literal | NodeKind::Unary | NodeKind::Binary
                if let Some(w) = want
                    && let Some(family) = self.numeric_family(w.ty)
                    && !self.synthesises(n) =>
            {
                self.rigid_literal(n, w.ty, family)
            }
            NodeKind::Literal => self.literal(n, want, false),
            NodeKind::Interpolation => self.interpolation(n),
            NodeKind::BytesOf => self.bytes_of(n, c[0]),
            NodeKind::Unit => (UNIT, None),
            NodeKind::Path => self.path(n, want),
            NodeKind::Block => self.block(n, want),
            NodeKind::If => self.join(n, want),
            NodeKind::Loop => self.loop_(n, want, None),
            NodeKind::While => self.while_(n, None),
            NodeKind::Labelled => self.labelled(n, want),
            NodeKind::Return => self.return_(n),
            NodeKind::Break => self.break_(n),
            NodeKind::Continue => self.continue_(n),
            NodeKind::Unary | NodeKind::Binary
                if let Some(sc) = want.and_then(|w| match self.t.kind(w.ty) {
                    TyKind::Scalar(sc) if numeric(*sc) => Some(*sc),
                    _ => None,
                }) && !self.synthesises(n) =>
            {
                self.literal_operand(n, sc)
            }
            NodeKind::Unary => self.unary(n, want),
            NodeKind::RecordMoveUpdate => self.record_move_update(n),
            NodeKind::Binary => self.binary(n, want),
            NodeKind::Call => self.call(n, want),
            NodeKind::Error => {
                self.halt();
                (ERROR, None)
            }
            NodeKind::Array | NodeKind::RepeatArray => self.sequence_literal(n, want),
            NodeKind::Tuple => self.tuple(n, want),
            NodeKind::Index | NodeKind::Projection => self.place_value(n, want),
            NodeKind::Try => self.try_(n, want),
            NodeKind::Match => self.join(n, want),
            NodeKind::For | NodeKind::ForTake => self.for_(n, None),
            NodeKind::Region => self.region_(n, want),
            NodeKind::Bound => self.bound_(n, want),
            NodeKind::Closure | NodeKind::ScopedClosure => self.closure(n, want),
            _ => self.gap_ty(n, "expression form is not built"),
        }
    }
    fn place_value(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        match self.value_place(n, want) {
            Ok(Some(at)) => {
                if self.var(at.place.slot).origin == Origin::MutParam
                    && matches!(
                        self.t.kind(at.ty),
                        TyKind::Fn(_, _, _, Callable::Scoped | Callable::ScopedView)
                    )
                    && want.is_some_and(|w| w.payload == 0 && w.ty == at.ty)
                    && self
                        .freezes
                        .iter()
                        .any(|f| f.hold == Hold::Assign && f.place.slot == at.place.slot)
                {
                    self.use_place(at, Use::View(Hold::View(Extent::Temp)), n);
                    let value = self
                        .place_ptr(at, n)
                        .and_then(|value| match self.rep(at.ty) {
                            Ok(Rep::Place(id)) => Some(self.snapshot(value, id, n)),
                            Err(what) => {
                                self.gap(n, what);
                                None
                            }
                            _ => unreachable!("a scoped callable has a carrier"),
                        });
                    return (at.ty, value);
                }
                if let Some(w) = want.filter(|w| w.payload == 0)
                    && self.scoped_callable_view(at.ty, w.ty)
                {
                    self.use_place(at, Use::View(Hold::View(Extent::Temp)), n);
                    let value = self.place_ptr(at, n);
                    self.fit_scoped_descriptor(at.ty, value, n);
                    let value = value.and_then(|from| match self.rep(w.ty) {
                        Ok(Rep::Place(id)) => Some(self.snapshot(from, id, n)),
                        Err(what) => {
                            self.gap(n, what);
                            None
                        }
                        _ => unreachable!("a scoped callable has a carrier"),
                    });
                    return (w.ty, value);
                }
                if let Some(w) = want.filter(|w| w.payload == 0)
                    && let Some(payload) = self.payload_view_at(at, w.ty)
                {
                    let copies = self.copies(payload.ty) && !self.is_view(w.ty);
                    self.use_place(
                        payload,
                        if copies {
                            Use::Value
                        } else {
                            Use::View(Hold::View(Extent::Temp))
                        },
                        n,
                    );
                    let value = if copies
                        || matches!(self.rep(payload.ty), Ok(Rep::Scalar(_) | Rep::None))
                    {
                        self.emit_place(payload, n)
                    } else {
                        self.place_ptr(payload, n)
                    };
                    let ty = if copies || self.is_view(payload.ty) {
                        payload.ty
                    } else {
                        self.t.mk(TyKind::View(payload.ty))
                    };
                    return (ty, value);
                }
                if at.place.len > 0
                    && self.is_view(at.ty)
                    && kind(
                        &self.p.decls,
                        &self.t,
                        self.var(at.place.slot).ty,
                        &self.params,
                    ) != Kind::Scoped
                {
                    self.use_place(at, Use::View(Hold::View(Extent::Temp)), n);
                    let value = if matches!(self.rep(at.ty), Ok(Rep::Place(_))) {
                        self.place_ptr(at, n)
                    } else {
                        self.emit_place(at, n)
                    };
                    return (at.ty, value);
                }
                if self.borrowed_index(at) {
                    self.use_place(at, Use::View(Hold::View(Extent::Temp)), n);
                    let ty = self.t.mk(TyKind::View(at.ty));
                    return (ty, self.place_ptr(at, n));
                }
                self.use_place(at, Use::Value, n);
                let v = self.emit_place(at, n);
                if at.place.len == 0 && !self.copies(at.ty) {
                    self.temp(at.ty, v);
                }
                (at.ty, v)
            }
            Ok(None) if self.kind(n) == NodeKind::Index => self.temporary_index(n),
            Ok(None) if self.kind(n) == NodeKind::Projection => self.temporary_field(n),
            Ok(None) => self.gap_ty(n, "field and index places are not built"),
            Err(()) => (ERROR, None),
        }
    }
    fn gap_ty(&mut self, n: NodeId, what: &'static str) -> (TyId, Option<ValueId>) {
        self.gap(n, what);
        (ERROR, None)
    }
}

#[cfg(test)]
mod row_cache_tests;

mod instances;
use instances::hub_codec_body;
