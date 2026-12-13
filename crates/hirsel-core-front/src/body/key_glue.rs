use super::*;
mod packed_array;
mod runtime;
use hirsel_core_ir::RtOp;
use hirsel_core_layout::{Body as ShapeBody, FieldTy};

mod equality;
mod names;
mod walk;
pub use names::{GLUE_OPERATIONS, is_glue};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum KeyOp {
    Hash,
    Fold,
    Equal,
    Order,
    Ordered(CompareOp),
    Clone,
    Encode,
    NeedsDrop,
    Place,
    Strong,
    Class,
    Dims,
    Dim,
    CandidateEqual,
}
impl KeyOp {
    pub(super) fn instance(self, ty: TypeId) -> InstanceKey {
        InstanceKey {
            definition: self.definition(),
            arguments: vec![ty],
            dictionaries: vec![],
        }
    }
    fn definition(self) -> DefPath {
        DefPath::core(match self {
            Self::Hash => "map.$key_hash",
            Self::Place => "map.$key_place",
            Self::Strong => "map.$key_strong",
            Self::Class => "map.$key_class",
            Self::Fold => "map.$key_fold",
            Self::Equal => "map.$key_equal",
            Self::CandidateEqual => "map.$candidate_equal",
            Self::Order => "order.$compare",
            Self::Ordered(CompareOp::Lt) => "order.$lt",
            Self::Ordered(CompareOp::Le) => "order.$le",
            Self::Ordered(CompareOp::Gt) => "order.$gt",
            Self::Ordered(CompareOp::Ge) => "order.$ge",
            Self::Ordered(_) => unreachable!("ordered predicates"),
            Self::Clone => "core.$clone",
            Self::Encode => "span.$encode",
            Self::NeedsDrop => "core.$needs_drop",
            Self::Dims => "telemetry.$dims",
            Self::Dim => "telemetry.$dim",
        })
    }
    fn signature(self, module: &mut Module, ty: TypeId) -> Signature {
        let view = |ty| Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::View,
        };
        let mut params = vec![view(ty)];
        match self {
            Self::NeedsDrop => {
                return Signature::new(
                    vec![],
                    vec![Result_::Value(Ty::Scalar(Scalar::Bool))],
                    None,
                );
            }
            Self::Class => {
                return Signature::new(vec![], vec![Result_::Value(Ty::Scalar(Scalar::U8))], None);
            }
            Self::Dims => {
                return Signature::new(vec![], vec![Result_::Value(Ty::Scalar(Scalar::U64))], None);
            }
            Self::Hash | Self::Place | Self::Strong | Self::Dim => {}
            Self::Fold => {
                let state = hash_state_row(module);
                let Ty::Ptr(pt) = decl_ptr(module, state) else {
                    unreachable!("a declared place pointer")
                };
                params.push(Param::Borrow {
                    pt,
                    loan: Loan::Mut,
                });
            }
            Self::Equal | Self::CandidateEqual | Self::Order | Self::Ordered(_) => {
                params.push(view(ty))
            }
            Self::Clone | Self::Encode => {
                return blob::clone_or_encode_signature(module, self == Self::Clone, params, ty);
            }
        }
        let result = match self {
            Self::Fold => None,
            Self::Equal | Self::CandidateEqual | Self::Ordered(_) => Some(Scalar::Bool),
            Self::Order => Some(Scalar::I8),
            _ => Some(Scalar::U64),
        };
        let results = result.map(|s| Result_::Value(Ty::Scalar(s)));
        Signature::new(params, results.into_iter().collect(), None)
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn key_operation(
        &mut self,
        op: KeyOp,
        ty: TyId,
        values: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        let (id, function, rep) = self.key_function(op, ty, n)?;
        if !self.live() {
            return None;
        }
        self.key_args.clear();
        for (i, &value) in values.iter().enumerate() {
            if matches!(rep, Rep::None) {
                continue;
            }
            let signature = self.e.source_signature(function);
            let param = self.e.module.signatures[signature.index()].params[i];
            if !matches!(param, Param::Address { .. }) {
                let word = param.word(|_| unreachable!("not an address parameter"));
                let value = if let Rep::Place(_) = rep {
                    let at = self.address(AddressBase::Value(value?), &[], PlaceTy::Value(word), n);
                    self.read_bits(at, word, n)
                } else {
                    value?
                };
                self.key_args.push(Arg::Value(value));
                continue;
            }
            let pointer = if matches!(rep, Rep::Place(_)) {
                value?
            } else {
                let at = self.slot(ty, value, n)?;
                self.pointer(at, n)
            };
            let at = self.address(AddressBase::Value(pointer), &[], PlaceTy::Declared(id), n);
            self.key_args.push(Arg::Address(at));
        }
        let signature = self.e.source_signature(function);
        let result = self.value(self.e.module.signatures[signature.index()].results[0].ty());
        let args = PoolRange::push(&mut self.b.pools.args, self.key_args.iter().copied());
        let results = PoolRange::push(&mut self.b.pools.values, [result]);
        let fail = self.key_fail(op, n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Direct(function),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(result)
    }
    pub(super) fn key_function(
        &mut self,
        op: KeyOp,
        ty: TyId,
        n: NodeId,
    ) -> Option<(TypeId, FuncId, Rep)> {
        Some(if let Some(&abi) = self.key_functions.get(&(ty, op)) {
            abi
        } else {
            #[cfg(test)]
            {
                self.key_metadata_builds += 1;
            }
            let rep = match self.rep(ty) {
                Ok(rep) => rep,
                Err(what) => {
                    self.gap(n, what);
                    return None;
                }
            };
            let Some(id) = self.e.type_row(self.p, &mut self.t, ty) else {
                self.gap(n, "key payload layout is not built");
                return None;
            };
            let function = if has_param(&self.t, ty) {
                let sig = op.signature(&mut self.e.module, id);
                let function = self.e.add_function_abi(
                    InstanceKey {
                        definition: op.definition(),
                        arguments: vec![id],
                        dictionaries: vec![],
                    },
                    sig,
                    op.abi(),
                );
                self.e
                    .generic_calls
                    .entry(function)
                    .or_insert_with(|| GenericCall {
                        dictionaries: vec![],
                        operation: Some(super::templates::CallOperation::Key(op, id)),
                    });
                function
            } else {
                match self.e.glue(id, op) {
                    Ok(function) => function,
                    Err(what) => {
                        self.gap(n, what);
                        return None;
                    }
                }
            };
            self.key_functions.insert((ty, op), (id, function, rep));
            (id, function, rep)
        })
    }
}

pub(super) fn ensure(module: &mut Module, ty: TypeId, op: KeyOp) -> Result<FuncId, &'static str> {
    let recipes =
        hirsel_core_layout::compute(&module.types).map_err(|_| "key recipe is not built")?;
    Derive {
        module,
        recipes,
        active: vec![],
        only: None,
    }
    .function(ty, op)
}

pub(super) fn glue_row(module: &mut Module, ty: TypeId, op: KeyOp) -> FuncId {
    Derive::row(module, ty, op)
}

pub(super) fn derivable(module: &Module, ty: TypeId, op: KeyOp) -> Result<(), &'static str> {
    ensure(&mut module.clone(), ty, op).map(drop)
}

pub fn derive_glue(module: &mut Module, ty: TypeId, op: KeyOp) -> Result<FuncId, &'static str> {
    let recipes =
        hirsel_core_layout::compute(&module.types).map_err(|_| "key recipe is not built")?;
    Derive {
        module,
        recipes,
        active: vec![],
        only: Some((ty, op)),
    }
    .function(ty, op)
}

impl KeyOp {
    pub(super) fn abi(self) -> scalar_abi::SignatureAbi {
        let (params, result) = match self {
            Self::Clone => (vec![false; 2], false),
            Self::NeedsDrop | Self::Class | Self::Dims => (vec![], true),
            Self::Encode => (vec![false; 3], false),
            Self::Equal | Self::CandidateEqual | Self::Order | Self::Ordered(_) => {
                (vec![true; 2], true)
            }
            Self::Hash | Self::Place | Self::Strong | Self::Dim => (vec![true], true),
            Self::Fold => (vec![true], false),
        };
        scalar_abi::SignatureAbi {
            params,
            result,
            indirect: false,
        }
    }
    pub(super) fn sealed(self, module: &mut Module, ty: TypeId) -> (Signature, Signature) {
        let place = self.signature(module, ty);
        let mut sealed = place.clone();
        scalar_abi::Plan::signature(module, &mut sealed, &self.abi());
        (place, sealed)
    }
}

pub(super) fn pt(module: &mut Module, pointee: Pointee) -> PtId {
    if let Some(i) = module.pointees.iter().position(|p| *p == pointee) {
        return hirsel_core_layout::PtRef(i as u32);
    }
    let id = hirsel_core_layout::PtRef(module.pointees.len() as u32);
    module.pointees.push(pointee);
    id
}

pub(super) fn ptr_ty(module: &mut Module, pointee: Pointee) -> Ty {
    Ty::Ptr(pt(module, pointee))
}

pub(super) fn decl_ptr(module: &mut Module, row: TypeId) -> Ty {
    ptr_ty(module, Pointee::Place(PlaceTy::Declared(row)))
}

pub(super) fn byte_storage_ptr(module: &mut Module) -> Ty {
    ptr_ty(
        module,
        Pointee::Storage(FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8)))),
    )
}

pub(super) fn storage_ptr(module: &mut Module, field: FieldTy) -> Ty {
    ptr_ty(module, Pointee::Storage(field))
}

pub(super) fn node_ptr(module: &mut Module, field: FieldTy) -> Ty {
    ptr_ty(module, Pointee::Node(field))
}

pub(super) fn field_place_ty(
    module: &mut Module,
    recipes: &mut Vec<RecipeRow>,
    field: &FieldTy,
) -> Result<PlaceTy, &'static str> {
    Ok(match field {
        FieldTy::Inline(t) | FieldTy::RegionRef(t) => PlaceTy::Declared(TypeId(t.0)),
        FieldTy::Scalar(s) => PlaceTy::Value(Ty::Scalar(*s)),
        FieldTy::Descriptor(g) => PlaceTy::Value(ptr_ty(module, Pointee::Descriptor(SigId(g.0)))),
        FieldTy::Vector(v) => PlaceTy::Value(Ty::Vector(*v)),
        FieldTy::Ptr(p) | FieldTy::BorrowMut(p) => PlaceTy::Value(Ty::Ptr(*p)),
        FieldTy::Box(_) | FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_) => {
            PlaceTy::Value(node_ptr(module, field.clone()))
        }
        FieldTy::View(inner) | FieldTy::Mut(inner) => {
            if let FieldTy::Inline(t) = inner.as_ref()
                && module
                    .types
                    .get(t.index())
                    .is_some_and(|r| matches!(r.repr, LRepr::Compact(_)))
            {
                PlaceTy::Declared(TypeId(t.0))
            } else {
                field_place_ty(module, recipes, inner)?
            }
        }
        FieldTy::Fn(g) => PlaceTy::Value(ptr_ty(module, Pointee::Function(SigId(g.0)))),
        FieldTy::Code(g) => PlaceTy::Value(ptr_ty(module, Pointee::Pack(SigId(g.0)))),
        FieldTy::CodeSlot(g) => PlaceTy::Value(ptr_ty(module, Pointee::PackSlot(SigId(g.0)))),
        FieldTy::Dest => PlaceTy::Value(ptr_ty(module, Pointee::Token(IrTokenKind::Dest))),
        FieldTy::Writer => PlaceTy::Value(ptr_ty(module, Pointee::Token(IrTokenKind::Writer))),
        FieldTy::Handle(h) => {
            use hirsel_core_layout::Handle as H;
            if matches!(
                h,
                H::Capability | H::HostFile | H::Socket | H::Secret | H::Media
            ) {
                PlaceTy::Value(Ty::Scalar(Scalar::U64))
            } else {
                PlaceTy::Value(ptr_ty(module, Pointee::Token(IrTokenKind::Handle(*h))))
            }
        }
        FieldTy::Seq(_)
        | FieldTy::Columns(_)
        | FieldTy::Map(..)
        | FieldTy::Array(..)
        | FieldTy::FrozenBytes
        | FieldTy::Locator(_)
        | FieldTy::Text
        | FieldTy::FixedSpan(_)
        | FieldTy::SeqSpan(_)
        | FieldTy::IndexedSpan(_) => PlaceTy::Declared(seq_wrapper_row(module, recipes, field)?),
        _ => PlaceTy::Value(Ty::Scalar(Scalar::U8)),
    })
}

pub(super) use blob::blob_carrier_row_in;
use blob::blob_row_in;
mod blob;

pub(super) fn is_seq_index_row(row: &hirsel_core_layout::Row) -> bool {
    row.name.contains("SeqIndex[")
        && matches!(
            &row.body,
            ShapeBody::Record(fs) if fs.len() == 2 && fs[0].name == "seq" && fs[1].name == "offsets"
        )
}

pub(super) fn hash_state_row(module: &mut Module) -> TypeId {
    const NAME: &str = "core@1/map/$hash_state";
    if let Some(i) = module.types.iter().position(|shape| shape.name == NAME) {
        return TypeId(i as u32);
    }
    let state = TypeId(module.types.len() as u32);
    module
        .types
        .push(hirsel_core_layout::Row::new(hirsel_core_layout::Shape {
            presentation: Default::default(),
            name: NAME.into(),
            repr: LRepr::Scoped,
            carried: Carried::Address,
            body: ShapeBody::Record(vec![hirsel_core_layout::Field {
                name: "words".into(),
                ty: FieldTy::Array(
                    Box::new(FieldTy::Scalar(Scalar::U64)),
                    hirsel_core_layout::map_hash::STATE_WORDS as u64,
                ),
            }]),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        }));
    state
}

pub(super) fn seq_wrapper_row(
    module: &mut Module,
    recipes: &mut Vec<RecipeRow>,
    field: &FieldTy,
) -> Result<TypeId, &'static str> {
    if let Some(i) = module.types.iter().position(|r| {
        r.repr == LRepr::Scoped
            && r.name.starts_with("$glue_seq_wrap_")
            && matches!(&r.body, ShapeBody::Record(fs) if fs.len() == 1 && fs[0].ty == *field)
    }) {
        return Ok(TypeId(i as u32));
    }
    let id = TypeId(module.types.len() as u32);
    module
        .types
        .push(hirsel_core_layout::Row::new(hirsel_core_layout::Shape {
            presentation: Default::default(),
            name: format!("$glue_seq_wrap_{}", id.0),
            repr: LRepr::Scoped,
            carried: Carried::Address,
            body: ShapeBody::Record(vec![hirsel_core_layout::Field {
                name: "v".into(),
                ty: field.clone(),
            }]),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        }));
    hirsel_core_layout::extend(&module.types, recipes)
        .map_err(|_| "glue sequence wrapper layout is not built")?;
    Ok(id)
}

pub(super) fn signature_id(module: &mut Module, sig: Signature) -> SigId {
    if let Some(i) = module.signatures.iter().position(|s| *s == sig) {
        return SigId(i as u32);
    }
    module.signatures.push(sig);
    SigId(module.signatures.len() as u32 - 1)
}

pub(super) fn scalar_row(module: &Module, ty: TypeId) -> Option<Scalar> {
    let row = &module.types[ty.index()];
    match row.carried {
        hirsel_core_layout::Carried::Value(Ty::Scalar(s))
            if !matches!(s, Scalar::F32 | Scalar::F64)
                && matches!(row.body, hirsel_core_layout::Body::Record(_)) =>
        {
            Some(s)
        }
        _ => None,
    }
}

pub(super) fn inline_scalar(module: &Module, ty: TypeId, op: KeyOp) -> bool {
    scalar_row(module, ty).is_some_and(|scalar| match op {
        KeyOp::Hash | KeyOp::Place | KeyOp::Strong => scalar == Scalar::U64,
        KeyOp::Equal | KeyOp::CandidateEqual | KeyOp::Ordered(_) => true,
        _ => false,
    })
}

fn word_with_field(module: &Module, key: &InstanceKey) -> bool {
    key.arguments.first().is_some_and(|row| {
        matches!(&module.types[row.index()].body,
            ShapeBody::Variant(cases) if cases.iter().any(|c| !c.fields.is_empty()))
    })
}

pub(super) fn inline_ordered(module: &Module, body: &mut Body) -> bool {
    if !body.calls.iter().any(|call| {
        let Callee::Direct(f) = call.callee else { return false; };
        let key = &module.instances[module.functions[f.index()].instance.index()];
        key.definition.0.package.name == "core"
            && matches!(key.definition.0.modules.as_slice(), [module] if module == "map" || module == "order")
            && key.definition.0.name.starts_with('$')
    }) {
        return false;
    }
    let mut changed = false;
    let old = std::mem::take(&mut body.insts);
    let anchors = std::mem::take(&mut body.inst_anchors);
    let capacity = old.len() + body.calls.len() * 10;
    body.insts = Vec::with_capacity(capacity);
    body.inst_anchors = Vec::with_capacity(capacity);
    for block in 0..body.blocks.len() {
        let range = body.blocks[block].insts;
        let start = body.insts.len() as u32;
        for index in range.start as usize..(range.start + range.len) as usize {
            let inst = &old[index];
            let scalar_call = (|| {
                let Inst::Call { call } = inst else {
                    return None;
                };
                let call = &body.calls[call.index()];
                let Callee::Direct(f) = call.callee else {
                    return None;
                };
                let key = &module.instances[module.functions[f.index()].instance.index()];
                if key.definition.0.package.name != "core" {
                    return None;
                }
                let mut hash = RtOp::MapHashWord;
                let op = if key.definition.0.modules == ["map"] {
                    match key.definition.0.name.as_str() {
                        "$key_equal" | "$candidate_equal" => Some(CompareOp::Eq),
                        "$key_hash" => None,
                        "$key_place" => {
                            hash = RtOp::MapPlaceWord;
                            None
                        }
                        "$key_strong" => {
                            hash = RtOp::MapStrongWord;
                            None
                        }
                        _ => return None,
                    }
                } else if key.definition.0.modules == ["order"] {
                    Some(match key.definition.0.name.as_str() {
                        "$lt" => CompareOp::Lt,
                        "$le" => CompareOp::Le,
                        "$gt" => CompareOp::Gt,
                        "$ge" => CompareOp::Ge,
                        _ => return None,
                    })
                } else {
                    return None;
                };
                let scalar = match *module.signatures[call.signature.index()].params.first()? {
                    Param::Value(Ty::Scalar(s))
                        if op == Some(CompareOp::Eq) || !word_with_field(module, key) =>
                    {
                        s
                    }
                    Param::Address {
                        place: PlaceTy::Declared(ty),
                        ..
                    } => scalar_row(module, ty)?,
                    _ => return None,
                };
                let args = call.args.get(&body.pools.args).unwrap();
                let addresses = match (op, args) {
                    (Some(_), [a, b]) => [*a, *b],
                    (None, [a @ Arg::Value(_)]) if scalar == Scalar::U64 => [*a, *a],
                    _ => return None,
                };
                Some((
                    op,
                    hash,
                    scalar,
                    addresses,
                    call.signature,
                    call.results.get(&body.pools.values).unwrap()[0],
                ))
            })();
            if let Some((op, hash, scalar, args, signature, result)) = scalar_call {
                changed = true;
                let mut values = [ValueId(0); 2];
                for (i, arg) in args
                    .into_iter()
                    .take(if op.is_some() { 2 } else { 1 })
                    .enumerate()
                {
                    let arg = match arg {
                        Arg::Value(v) => {
                            values[i] = v;
                            continue;
                        }
                        Arg::Address(a) => a,
                    };
                    let steps = PoolRange::push(&mut body.pools.steps, [Step::Field(0)]);
                    let address = AddressId(body.addresses.len() as u32);
                    body.addresses.push(AddressInfo {
                        base: AddressBase::Address(arg),
                        steps,
                        ty: PlaceTy::Value(Ty::Scalar(scalar)),
                    });
                    let value = ValueId(body.values.len() as u32);
                    body.values.push(Ty::Scalar(scalar));
                    body.insts.extend([
                        Inst::Address {
                            address,
                            fail: None,
                        },
                        Inst::Read {
                            result: value,
                            address,
                            mode: ReadMode::Bits,
                        },
                    ]);
                    body.inst_anchors.extend([anchors[index]; 2]);
                    values[i] = value;
                }
                if let Some(op) = op {
                    body.insts.push(Inst::Compare {
                        result,
                        op,
                        left: values[0],
                        right: values[1],
                    });
                    body.inst_anchors.push(anchors[index]);
                } else {
                    let args = PoolRange::push(&mut body.pools.args, [Arg::Value(values[0])]);
                    let results = PoolRange::push(&mut body.pools.values, [result]);
                    let call = CallId(body.calls.len() as u32);
                    body.calls.push(CallSite {
                        callee: Callee::Runtime(hash),
                        signature,
                        args,
                        results,
                        fail: None,
                        cold: false,
                    });
                    body.insts.push(Inst::Call { call });
                    body.inst_anchors.push(anchors[index]);
                }
            } else {
                body.insts.push(inst.clone());
                body.inst_anchors.push(anchors[index]);
            }
        }
        body.blocks[block].insts = PoolRange::new(start, body.insts.len() as u32 - start);
    }
    changed
}

pub(super) struct Derive<'a> {
    pub(super) module: &'a mut Module,
    pub(super) recipes: Vec<RecipeRow>,
    active: Vec<(TypeId, KeyOp)>,
    only: Option<(TypeId, KeyOp)>,
}
impl Derive<'_> {
    fn row(module: &mut Module, ty: TypeId, op: KeyOp) -> FuncId {
        let key = op.instance(ty);
        if let Some(i) = module
            .functions
            .iter()
            .position(|f| module.instances[f.instance.index()] == key)
        {
            return FuncId(i as u32);
        }
        let (_, sealed) = op.sealed(module, ty);
        let signature = signature_id(module, sealed);
        let instance = InstanceId(module.instances.len() as u32);
        module.instances.push(key);
        let row = FuncId(module.functions.len() as u32);
        module.functions.push(Function {
            versioned: false,
            cold: false,
            pack_export: false,
            instance,
            signature,
            body: None,
        });
        row
    }
    pub(super) fn function(&mut self, ty: TypeId, op: KeyOp) -> Result<FuncId, &'static str> {
        let row = Self::row(self.module, ty, op);
        if self.module.functions[row.index()].body.is_some()
            || self.active.contains(&(ty, op))
            || self.only.is_some_and(|only| only != (ty, op))
        {
            return Ok(row);
        }
        self.active.push((ty, op));
        let (place, sealed) = op.sealed(self.module, ty);
        if self.recipes.len() < self.module.types.len() {
            hirsel_core_layout::extend(&self.module.types, &mut self.recipes)
                .map_err(|_| "key recipe is not built")?;
        }
        let entry_params: Vec<Ty> = place
            .params
            .iter()
            .map(|p| p.word(|place| ptr_ty(self.module, Pointee::Place(place))))
            .collect();
        let old = signature_id(self.module, place);
        self.module.functions[row.index()].signature = old;
        let mut c = Code::new(&entry_params);
        if matches!(op, KeyOp::NeedsDrop | KeyOp::Class | KeyOp::Dims) {
            let value = if op == KeyOp::Dims {
                let cells = match &self.module.types[ty.index()].body {
                    ShapeBody::Variant(cases) => cases.len() as u64,
                    ShapeBody::Record(_) => 1,
                };
                c.constant(cells)
            } else if op == KeyOp::Class {
                let class = hirsel_core_layout::map_index::class(&self.module.types[ty.index()]);
                let bits = match class {
                    hirsel_core_layout::map_index::Class::Composite => 0,
                    hirsel_core_layout::map_index::Class::Word(_) => 1,
                    hirsel_core_layout::map_index::Class::Bytes => 2,
                };
                let result = c.value(Ty::Scalar(Scalar::U8));
                c.inst(Inst::Const { result, bits });
                result
            } else {
                c.boolean(self.recipes[ty.index()].drop.is_some())
            };
            let returns = PoolRange::push(&mut c.body.pools.values, [value]);
            c.end(Terminator::Return(returns));
            order_instructions(&mut c.body);
            self.module.functions[row.index()].body = Some(c.body);
            self.active.pop();
            return Ok(row);
        }
        let ps = c.params(BlockId(0));
        let raw = ps;
        let walks = matches!(
            op,
            KeyOp::Equal | KeyOp::CandidateEqual | KeyOp::Order | KeyOp::Fold | KeyOp::Ordered(_)
        ) && !walk::component(self.module, ty).is_empty();
        if !walks {
            self.depth_step(&mut c, op, ty);
        }
        if op == KeyOp::Clone {
            self.clone_function(&mut c, ty, ps[0], ps[1])?;
            order_instructions(&mut c.body);
            self.module.functions[row.index()].body = Some(c.body);
            self.active.pop();
            return Ok(row);
        }
        if op == KeyOp::Encode {
            let all = c.body.blocks[0]
                .params
                .get(&c.body.pools.values)
                .unwrap()
                .to_vec();
            let blob_row = blob_row_in(self.module, crate::layout::Blob::Buffer);
            if self.recipes.len() < self.module.types.len() {
                hirsel_core_layout::extend(&self.module.types, &mut self.recipes)
                    .map_err(|_| "blob carrier recipe is not built")?;
            }
            let blob = c.address(all[1], PlaceTy::Declared(blob_row));
            self.encode_type(&mut c, ty, all[0], blob, all[2])?;
            let returns = PoolRange::push(&mut c.body.pools.values, []);
            c.end(Terminator::Return(returns));
            order_instructions(&mut c.body);
            self.module.functions[row.index()].body = Some(c.body);
            self.active.pop();
            return Ok(row);
        }
        let result = match op {
            KeyOp::NeedsDrop | KeyOp::Class | KeyOp::Dims => {
                unreachable!("type properties return above")
            }
            KeyOp::Dim => Some(match &self.module.types[ty.index()].body {
                ShapeBody::Variant(_) => {
                    let at = c.payload_addr(self.module, ps[0], ty);
                    let tag = c.value(Ty::Scalar(Scalar::U32));
                    c.inst(Inst::Case {
                        result: tag,
                        address: at,
                    });
                    c.widen(tag)
                }
                ShapeBody::Record(_) => c.constant(0),
            }),
            KeyOp::Equal | KeyOp::CandidateEqual | KeyOp::Order | KeyOp::Fold if walks => {
                self.walk(&mut c, ty, op, raw)?
            }
            KeyOp::Ordered(op) if walks => {
                let f = self.function(ty, KeyOp::Order)?;
                let x = c.address(raw[0], PlaceTy::Declared(ty));
                let y = c.address(raw[1], PlaceTy::Declared(ty));
                let order = self.call(&mut c, f, &[Arg::Address(x), Arg::Address(y)]);
                let zero = c.typed_constant(Scalar::I8, 0);
                Some(c.compare(op, order, zero))
            }
            KeyOp::Hash | KeyOp::Place | KeyOp::Strong => {
                Some(self.hash_type(&mut c, ty, ps[0], op)?)
            }
            KeyOp::Fold => {
                self.fold_type(&mut c, ty, ps[0], ps[1])?;
                None
            }
            KeyOp::Equal | KeyOp::CandidateEqual => {
                let no = c.block(&[]);
                self.equal_type(&mut c, op, ty, ps[0], ps[1], no)?;
                let yes = c.boolean(true);
                let returns = PoolRange::push(&mut c.body.pools.values, [yes]);
                c.end(Terminator::Return(returns));
                c.start(no);
                Some(c.boolean(false))
            }
            KeyOp::Ordered(op) if scalar_row(self.module, ty).is_some() => {
                let scalar = scalar_row(self.module, ty).unwrap();
                let a = c.read(ps[0], Ty::Scalar(scalar));
                let b = c.read(ps[1], Ty::Scalar(scalar));
                Some(c.compare(op, a, b))
            }
            KeyOp::Clone | KeyOp::Encode => {
                unreachable!("clones and encodings return above")
            }
            KeyOp::Order | KeyOp::Ordered(_) => {
                let different = c.block(&[Ty::Scalar(Scalar::I8)]);
                self.order_type(&mut c, ty, ps[0], ps[1], different)?;
                let zero = c.typed_constant(Scalar::I8, 0);
                c.jump(different, &[zero]);
                c.start(different);
                let order = c.params(different)[0];
                if let KeyOp::Ordered(op) = op {
                    let zero = c.typed_constant(Scalar::I8, 0);
                    Some(c.compare(op, order, zero))
                } else {
                    Some(order)
                }
            }
        };
        let returns = PoolRange::push(&mut c.body.pools.values, result);
        c.end(Terminator::Return(returns));
        order_instructions(&mut c.body);
        let mut sig = self.module.signatures[old.index()].clone();
        let plan = scalar_abi::Plan::signature(self.module, &mut sig, &op.abi());
        debug_assert_eq!(sig, sealed);
        let signature = signature_id(self.module, sig);
        let old_calls = c
            .body
            .calls
            .iter()
            .map(|call| scalar_abi::CallPlan::fixed(self.module, call.signature))
            .collect::<Vec<_>>();
        scalar_abi::rewrite(
            self.module,
            &self.recipes,
            &mut c.body,
            old,
            &plan,
            &old_calls,
            &[],
        )?;
        self.module.functions[row.index()].signature = signature;
        self.module.functions[row.index()].body = Some(c.body);
        self.active.pop();
        Ok(row)
    }
    pub(super) fn call(&self, c: &mut Code, f: FuncId, args: &[Arg]) -> ValueId {
        self.emit_call(c, f, args).unwrap()
    }

    fn emit_call(&self, c: &mut Code, f: FuncId, args: &[Arg]) -> Option<ValueId> {
        let signature = self.module.functions[f.index()].signature;
        let result = self.module.signatures[signature.index()]
            .results
            .first()
            .map(|r| c.value(r.ty()));
        let mut passed = [Arg::Value(ValueId(0)); 2];
        let mut count = 0;
        for &arg in args {
            let arg = if let Arg::Address(address) = arg {
                match c.body.addresses[address.index()].ty {
                    PlaceTy::Declared(row) => match self.module.types[row.index()].carried {
                        Carried::Nothing => continue,
                        Carried::Value(t) => Arg::Value(c.read_at(address, t)),
                        Carried::Address => arg,
                    },
                    PlaceTy::Value(_) => arg,
                }
            } else {
                arg
            };
            passed[count] = arg;
            count += 1;
        }
        let args = PoolRange::push(&mut c.body.pools.args, passed[..count].iter().copied());
        let results = PoolRange::push(&mut c.body.pools.values, result);
        let call = CallId(c.body.calls.len() as u32);
        c.body.calls.push(CallSite {
            callee: Callee::Direct(f),
            signature,
            args,
            results,
            fail: c.unwind,
            cold: false,
        });
        c.inst(Inst::Call { call });
        result
    }
    fn order_type(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        a: ValueId,
        b: ValueId,
        different: BlockId,
    ) -> Result<(), &'static str> {
        if matches!(self.recipes[ty.index()].layout, Layout::Compact(_)) {
            let xa = c.address(a, PlaceTy::Declared(ty));
            let xb = c.address(b, PlaceTy::Declared(ty));
            return self.order_located(c, &FieldTy::Inline(TypeRef(ty.0)), xa, xb, different);
        }
        let (a, b) = if super::ordered_codec::is_desc_row(&self.module.types[ty.index()].name) {
            (b, a)
        } else {
            (a, b)
        };
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => {
                let count = if is_seq_index_row(&self.module.types[ty.index()]) {
                    1
                } else {
                    fs.len()
                };
                for (i, f) in fs.iter().take(count).enumerate() {
                    let x =
                        c.field_addr(self.module, &mut self.recipes, a, ty, None, i as u32, &f.ty)?;
                    let y =
                        c.field_addr(self.module, &mut self.recipes, b, ty, None, i as u32, &f.ty)?;
                    self.order_field(c, &f.ty, x, y, different)?;
                }
            }
            ShapeBody::Variant(cs) => {
                let mut tags = [ValueId(0); 2];
                for (i, p) in [a, b].into_iter().enumerate() {
                    let at = c.payload_addr(self.module, p, ty);
                    let tag = c.value(Ty::Scalar(Scalar::U32));
                    c.inst(Inst::Case {
                        result: tag,
                        address: at,
                    });
                    tags[i] = tag;
                }
                self.order_scalars(c, tags[0], tags[1], different);
                let done = c.block(&[]);
                let mut arms = vec![];
                for i in 0..cs.len() {
                    let block = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(block, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tags[0],
                    arms: range,
                    otherwise,
                });
                for (i, case) in cs.iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    let mut pairs = Vec::with_capacity(case.fields.len());
                    for (j, f) in case.fields.iter().enumerate() {
                        let x = c.field_addr(
                            self.module,
                            &mut self.recipes,
                            a,
                            ty,
                            Some(i as u32),
                            j as u32,
                            &f.ty,
                        )?;
                        let y = c.field_addr(
                            self.module,
                            &mut self.recipes,
                            b,
                            ty,
                            Some(i as u32),
                            j as u32,
                            &f.ty,
                        )?;
                        pairs.push((&f.ty, x, y));
                    }
                    for (fty, x, y) in pairs {
                        self.order_field(c, fty, x, y, different)?;
                    }
                    c.jump(done, &[]);
                }
                c.start(done);
            }
        }
        Ok(())
    }
    pub(super) fn order_located(
        &mut self,
        c: &mut Code,
        target: &FieldTy,
        a: AddressId,
        b: AddressId,
        different: BlockId,
    ) -> Result<(), &'static str> {
        let (left, left_at, left_width) = self.locator_window(c, a)?;
        let (right, right_at, right_width) = self.locator_window(c, b)?;
        let blobs = [left, right];
        let ats = [left_at, right_at];
        let widths = [left_width, right_width];
        self.order_packed(c, target, blobs, ats, widths, different)?;
        Ok(())
    }
    fn packed_word(c: &mut Code, blob: AddressId, at: ValueId, scalar: Scalar) -> ValueId {
        let u64t = Ty::Scalar(Scalar::U64);
        let blob_len = c.read_seq_word(blob, SeqWord::Len, u64t);
        let size = c.constant(scalar.size());
        let (end, ovf) = c.checked_add(at, size);
        let check = c.block(&[]);
        let ok = c.block(&[]);
        let trap = c.block(&[]);
        c.branch(ovf, trap, check);
        c.start(check);
        let in_bounds = c.compare(CompareOp::Le, end, blob_len);
        c.branch(in_bounds, ok, trap);
        c.start(trap);
        c.end(Terminator::Unreachable);
        c.start(ok);
        let ty = Ty::Scalar(scalar);
        let address = c.sub_addr(blob, &[Step::Deref, Step::Byte(at)], PlaceTy::Value(ty));
        let result = c.value(ty);
        c.inst(Inst::Read {
            result,
            address,
            mode: ReadMode::Bits,
        });
        result
    }
    pub(super) fn packed_count(
        c: &mut Code,
        blob: AddressId,
        at: ValueId,
        width: ValueId,
    ) -> ValueId {
        let done = c.block(&[Ty::Scalar(Scalar::U64)]);
        for (bytes, scalar) in [(2, Scalar::U16), (4, Scalar::U32), (8, Scalar::U64)] {
            if bytes != 8 {
                let k = c.constant(bytes);
                let on = c.compare(CompareOp::Eq, width, k);
                let load = c.block(&[]);
                let next = c.block(&[]);
                c.branch(on, load, next);
                c.start(load);
                let v = Self::packed_word(c, blob, at, scalar);
                let v = c.widen(v);
                c.jump(done, &[v]);
                c.start(next);
            } else {
                let v = Self::packed_word(c, blob, at, scalar);
                c.jump(done, &[v]);
            }
        }
        c.start(done);
        c.params(done)[0]
    }
    fn order_packed(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        mut blobs: [AddressId; 2],
        mut ats: [ValueId; 2],
        mut widths: [ValueId; 2],
        different: BlockId,
    ) -> Result<[ValueId; 2], &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let a = Self::packed_word(c, blobs[0], ats[0], *s);
                let b = Self::packed_word(c, blobs[1], ats[1], *s);
                self.order_scalars(c, a, b, different);
                let size = c.constant(s.size());
                for at in &mut ats {
                    *at = c.binary(BinaryOp::Add, *at, size);
                }
            }
            FieldTy::Text => {
                let mut lengths = [ValueId(0); 2];
                let mut ps = [ValueId(0); 2];
                for i in 0..2 {
                    lengths[i] = Self::packed_count(c, blobs[i], ats[i], widths[i]);
                    ats[i] = c.binary(BinaryOp::Add, ats[i], widths[i]);
                    ps[i] = c.offset_value_ty(self.module, blobs[i], ats[i], lengths[i]);
                    ats[i] = c.binary(BinaryOp::Add, ats[i], lengths[i]);
                }
                let result = self
                    .runtime(
                        c,
                        hirsel_core_ir::RtOp::CompareBytes,
                        &[ps[0], lengths[0], ps[1], lengths[1]],
                    )
                    .unwrap();
                self.order_result(c, result, different);
            }
            FieldTy::Array(item, count) => {
                ats = self.order_packed_array(c, item, blobs, ats, widths, *count, different)?;
            }
            FieldTy::FixedSpan(item) | FieldTy::SeqSpan(item) | FieldTy::IndexedSpan(item) => {
                let mut lengths = [ValueId(0); 2];
                for i in 0..2 {
                    lengths[i] = Self::packed_count(c, blobs[i], ats[i], widths[i]);
                    ats[i] = c.binary(BinaryOp::Add, ats[i], widths[i]);
                    if !matches!(field, FieldTy::FixedSpan(_)) {
                        ats[i] = c.binary(BinaryOp::Add, ats[i], widths[i]);
                    }
                }
                ats =
                    self.order_packed_sequence(c, item, blobs, ats, widths, lengths, different)?;
                if matches!(field, FieldTy::IndexedSpan(_)) {
                    for i in 0..2 {
                        let trailer = c.mul(lengths[i], widths[i]);
                        ats[i] = c.binary(BinaryOp::Add, ats[i], trailer);
                    }
                }
            }
            FieldTy::Inline(ty) => {
                let compact = match &self.recipes[ty.index()].layout {
                    Layout::Compact(set)
                        if set.at.iter().any(|k| {
                            k.tag
                                .is_some_and(|t| t.encoding != hirsel_core_layout::Encoding::Direct)
                        }) =>
                    {
                        return Err("an optional link is not a key");
                    }
                    Layout::Compact(_) => true,
                    _ => false,
                };
                match self.module.types[ty.index()].body.clone() {
                    ShapeBody::Record(fields) => {
                        let inverted =
                            super::ordered_codec::is_desc_row(&self.module.types[ty.index()].name);
                        if inverted {
                            blobs.swap(0, 1);
                            ats.swap(0, 1);
                            widths.swap(0, 1);
                        }
                        for f in &fields {
                            ats = self.order_packed(c, &f.ty, blobs, ats, widths, different)?;
                        }
                        if inverted {
                            ats.swap(0, 1);
                        }
                    }
                    ShapeBody::Variant(cases) => {
                        let tag_width = if compact {
                            hirsel_core_layout::tag_width(cases.len())
                        } else {
                            8
                        };
                        let scalar = match tag_width {
                            1 => Scalar::U8,
                            2 => Scalar::U16,
                            4 => Scalar::U32,
                            _ => Scalar::U64,
                        };
                        let a = Self::packed_word(c, blobs[0], ats[0], scalar);
                        let b = Self::packed_word(c, blobs[1], ats[1], scalar);
                        self.order_scalars(c, a, b, different);
                        let tag_size = c.constant(tag_width);
                        let starts = ats.map(|at| c.binary(BinaryOp::Add, at, tag_size));
                        let done = c.block(&[Ty::Scalar(Scalar::U64); 2]);
                        let mut arms = vec![];
                        for i in 0..cases.len() {
                            let block = c.block(&[]);
                            arms.push(hirsel_core_ir::SwitchArm {
                                value: i as u64,
                                edge: c.edge(block, &[]),
                            });
                        }
                        let otherwise = arms.last().unwrap().edge;
                        let range = PoolRange::push(
                            &mut c.body.pools.arms,
                            arms[..arms.len() - 1].iter().copied(),
                        );
                        c.end(Terminator::Switch {
                            value: a,
                            arms: range,
                            otherwise,
                        });
                        for (i, case) in cases.iter().enumerate() {
                            c.start(c.body.edges[arms[i].edge.index()].target);
                            let mut ends = starts;
                            for f in &case.fields {
                                ends =
                                    self.order_packed(c, &f.ty, blobs, ends, widths, different)?;
                            }
                            if !compact {
                                let stride = c.constant(
                                    self.recipes[ty.index()]
                                        .logical_size
                                        .ok_or("plain variant logical size is not built")?,
                                );
                                ends = ats.map(|at| c.binary(BinaryOp::Add, at, stride));
                            }
                            c.jump(done, &ends);
                        }
                        c.start(done);
                        ats = c.params(done);
                    }
                }
            }
            _ => return Err("ordering this packed recipe field is not built"),
        }
        Ok(ats)
    }
    fn order_packed_sequence(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        blobs: [AddressId; 2],
        ats: [ValueId; 2],
        widths: [ValueId; 2],
        lengths: [ValueId; 2],
        different: BlockId,
    ) -> Result<[ValueId; 2], &'static str> {
        let head = c.block(&[Ty::Scalar(Scalar::U64); 3]);
        let check = c.block(&[]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        let zero = c.constant(0);
        c.jump(head, &[zero, ats[0], ats[1]]);
        c.start(head);
        let params = c.body.blocks[head.index()]
            .params
            .get(&c.body.pools.values)
            .unwrap();
        let (i, cursors) = (params[0], [params[1], params[2]]);
        let on = c.compare(CompareOp::Lt, i, lengths[0]);
        c.branch(on, check, done);
        c.start(check);
        let on = c.compare(CompareOp::Lt, i, lengths[1]);
        c.branch(on, body, done);
        c.start(body);
        let next = self.order_packed(c, item, blobs, cursors, widths, different)?;
        let one = c.constant(1);
        let i = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[i, next[0], next[1]]);
        c.start(done);
        self.order_scalars(c, lengths[0], lengths[1], different);
        Ok(cursors)
    }
    fn order_scalars(&mut self, c: &mut Code, a: ValueId, b: ValueId, different: BlockId) {
        for (op, bits) in [(CompareOp::Lt, 255), (CompareOp::Gt, 1)] {
            let value = c.typed_constant(Scalar::I8, bits);
            let on = c.compare(op, a, b);
            let same = c.block(&[]);
            let yes = c.edge(different, &[value]);
            let no = c.edge(same, &[]);
            c.end(Terminator::Branch {
                condition: on,
                yes,
                no,
            });
            c.start(same);
        }
    }
    fn order_result(&mut self, c: &mut Code, result: ValueId, different: BlockId) {
        let zero = c.typed_constant(Scalar::I8, 0);
        let on = c.compare(CompareOp::Ne, result, zero);
        let same = c.block(&[]);
        let yes = c.edge(different, &[result]);
        let no = c.edge(same, &[]);
        c.end(Terminator::Branch {
            condition: on,
            yes,
            no,
        });
        c.start(same);
    }
    pub(super) fn order_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        a: AddressId,
        b: AddressId,
        different: BlockId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let x = c.read_at(a, Ty::Scalar(*s));
                let y = c.read_at(b, Ty::Scalar(*s));
                self.order_scalars(c, x, y, different);
            }
            FieldTy::Descriptor(g) => {
                let ty = ptr_ty(self.module, Pointee::Descriptor(SigId(g.0)));
                let xp = c.read_at(a, ty);
                let yp = c.read_at(b, ty);
                let x = c.value(Ty::Scalar(Scalar::U64));
                c.inst(Inst::Convert {
                    result: x,
                    flag: None,
                    operand: xp,
                    mode: ConvertMode::PtrToInt,
                });
                let y = c.value(Ty::Scalar(Scalar::U64));
                c.inst(Inst::Convert {
                    result: y,
                    flag: None,
                    operand: yp,
                    mode: ConvertMode::PtrToInt,
                });
                self.order_scalars(c, x, y, different);
            }
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Order)?;
                let order = self.call(c, f, &[Arg::Address(a), Arg::Address(b)]);
                self.order_result(c, order, different);
            }
            FieldTy::View(inner) | FieldTy::Mut(inner) => {
                self.order_field(c, inner, a, b, different)?
            }
            FieldTy::Locator(target) => self.order_located(c, target, a, b, different)?,
            FieldTy::RegionRef(t) => {
                let x = c.pointer_of(self.module, a);
                let y = c.pointer_of(self.module, b);
                self.order_type(c, TypeId(t.0), x, y, different)?;
            }
            FieldTy::Seq(item) if **item == FieldTy::Scalar(Scalar::U8) => {
                let data_ty = byte_storage_ptr(self.module);
                let mut args = [ValueId(0); 4];
                for (i, p) in [a, b].into_iter().enumerate() {
                    args[2 * i] = c.read_seq_word(p, SeqWord::Data, data_ty);
                    args[2 * i + 1] = c.read_seq_word(p, SeqWord::Len, Ty::Scalar(Scalar::U64));
                }
                let order = self.runtime(c, RtOp::CompareBytes, &args).unwrap();
                self.order_result(c, order, different);
            }
            FieldTy::Seq(item) => {
                self.order_sequence(c, item, [a, b], true, None, different)?;
            }
            FieldTy::Array(item, len) => {
                self.order_sequence(c, item, [a, b], false, Some(*len), different)?;
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let nx = c.read_at(a, nty);
                let ny = c.read_at(b, nty);
                let x = c.node_payload(nx, field, TypeId(t.0));
                let y = c.node_payload(ny, field, TypeId(t.0));
                let f = self.function(TypeId(t.0), KeyOp::Order)?;
                let order = self.call(c, f, &[Arg::Address(x), Arg::Address(y)]);
                self.order_result(c, order, different);
            }
            _ => return Err("ordering this recipe field is not built"),
        }
        Ok(())
    }
    fn order_sequence(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        seqs: [AddressId; 2],
        is_seq: bool,
        fixed_len: Option<u64>,
        different: BlockId,
    ) -> Result<(), &'static str> {
        let u = Ty::Scalar(Scalar::U64);
        let zero = c.constant(0);
        let head = c.block(&[u]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let (a, b, final_lens) = if is_seq {
            let len0 = c.read_seq_word(seqs[0], SeqWord::Len, u);
            let len1 = c.read_seq_word(seqs[1], SeqWord::Len, u);
            let check = c.block(&[]);
            let more = c.compare(CompareOp::Lt, i, len0);
            c.branch(more, check, done);
            c.start(check);
            let more = c.compare(CompareOp::Lt, i, len1);
            c.branch(more, body, done);
            c.start(body);
            let place = field_place_ty(self.module, &mut self.recipes, item)?;
            (
                c.sub_addr(seqs[0], &[Step::Deref, Step::Index(i)], place),
                c.sub_addr(seqs[1], &[Step::Deref, Step::Index(i)], place),
                Some((len0, len1)),
            )
        } else {
            let n = c.constant(fixed_len.unwrap());
            let more = c.compare(CompareOp::Lt, i, n);
            c.branch(more, body, done);
            c.start(body);
            let place = field_place_ty(self.module, &mut self.recipes, item)?;
            (
                c.sub_addr(seqs[0], &[Step::Index(i)], place),
                c.sub_addr(seqs[1], &[Step::Index(i)], place),
                None,
            )
        };
        self.order_field(c, item, a, b, different)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(done);
        if let Some((len0, len1)) = final_lens {
            self.order_scalars(c, len0, len1, different);
        }
        Ok(())
    }
    fn hash_type(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        place: ValueId,
        op: KeyOp,
    ) -> Result<ValueId, &'static str> {
        use hirsel_core_layout::map_index::{Class, class};
        let class = class(&self.module.types[ty.index()]);
        if let Class::Word(scalar) = class {
            let at = c.address(place, PlaceTy::Value(Ty::Scalar(scalar)));
            let word = c.scalar_word_at(at, scalar);
            let runtime = match op {
                KeyOp::Place => RtOp::MapPlaceWord,
                KeyOp::Strong => RtOp::MapStrongWord,
                _ => RtOp::MapHashWord,
            };
            return Ok(self.runtime(c, runtime, &[word]).unwrap());
        }
        if class == Class::Bytes {
            let data_ty = byte_storage_ptr(self.module);
            let base = c.address(place, PlaceTy::Declared(ty));
            let f0 = c.sub_addr(
                base,
                &[Step::Field(0)],
                PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            );
            let data = c.read_seq_word(f0, SeqWord::Data, data_ty);
            let len = c.read_seq_word(f0, SeqWord::Len, Ty::Scalar(Scalar::U64));
            let runtime = match op {
                KeyOp::Place => RtOp::MapPlaceBytes,
                KeyOp::Strong => RtOp::MapStrongBytes,
                _ => RtOp::MapHashBytes,
            };
            return Ok(self.runtime(c, runtime, &[data, len]).unwrap());
        }
        if op == KeyOp::Place {
            return Ok(c.constant(0));
        }
        let state_ty = self.hash_state_type()?;
        let slot = SlotId(c.body.slots.len() as u32);
        let ty_of_slot = PlaceTy::Declared(state_ty);
        c.body.slots.push(ty_of_slot);
        c.inst(Inst::StorageLive { slot });
        let address = AddressId(c.body.addresses.len() as u32);
        c.body.addresses.push(AddressInfo {
            base: AddressBase::Slot(slot),
            steps: PoolRange::EMPTY,
            ty: ty_of_slot,
        });
        c.inst(Inst::Address {
            address,
            fail: None,
        });
        let state = c.value(decl_ptr(self.module, state_ty));
        c.inst(Inst::Pointer {
            result: state,
            address,
        });
        let start = if op == KeyOp::Strong {
            RtOp::MapStrongStart
        } else {
            RtOp::MapHashStart
        };
        self.runtime(c, start, &[state]);
        let fold = self.function(ty, KeyOp::Fold)?;
        let at = c.address(place, PlaceTy::Declared(ty));
        self.emit_call(c, fold, &[Arg::Address(at), Arg::Value(state)]);
        let hash = self.runtime(c, RtOp::MapHashFinish, &[state]).unwrap();
        c.inst(Inst::StorageDead { slot });
        Ok(hash)
    }

    fn hash_state_type(&mut self) -> Result<TypeId, &'static str> {
        let state = hash_state_row(self.module);
        if self.recipes.len() < self.module.types.len() {
            hirsel_core_layout::extend(&self.module.types, &mut self.recipes)
                .map_err(|_| "map hash scratch layout is not built")?;
        }
        Ok(state)
    }
    fn fold_type(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        p: ValueId,
        state: ValueId,
    ) -> Result<(), &'static str> {
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => {
                let count = if is_seq_index_row(&self.module.types[ty.index()]) {
                    1
                } else {
                    fs.len()
                };
                for (i, f) in fs.into_iter().take(count).enumerate() {
                    let at =
                        c.field_addr(self.module, &mut self.recipes, p, ty, None, i as u32, &f.ty)?;
                    self.fold_field(c, &f.ty, at, state)?;
                }
            }
            ShapeBody::Variant(cs) => {
                let at = c.payload_addr(self.module, p, ty);
                let tag = c.value(Ty::Scalar(Scalar::U32));
                c.inst(Inst::Case {
                    result: tag,
                    address: at,
                });
                let done = c.block(&[]);
                let mut arms = vec![];
                for (i, _) in cs.iter().enumerate() {
                    let b = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(b, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let arms_range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tag,
                    arms: arms_range,
                    otherwise,
                });
                for (i, case) in cs.into_iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    let mut field_addrs = Vec::with_capacity(case.fields.len());
                    for (j, f) in case.fields.into_iter().enumerate() {
                        let at = c.field_addr(
                            self.module,
                            &mut self.recipes,
                            p,
                            ty,
                            Some(i as u32),
                            j as u32,
                            &f.ty,
                        )?;
                        field_addrs.push((f.ty, at));
                    }
                    let word = c.constant(i as u64);
                    self.runtime(c, RtOp::MapHashAddWord, &[state, word]);
                    for (fty, at) in field_addrs {
                        self.fold_field(c, &fty, at, state)?;
                    }
                    c.jump(done, &[]);
                }
                c.start(done);
            }
        }
        Ok(())
    }
    pub(super) fn fold_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        p: AddressId,
        state: ValueId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let word = c.scalar_word_at(p, *s);
                self.runtime(c, RtOp::MapHashAddWord, &[state, word]);
            }
            FieldTy::Descriptor(g) => {
                let ty = ptr_ty(self.module, Pointee::Descriptor(SigId(g.0)));
                let ptr = c.read_at(p, ty);
                let word = c.value(Ty::Scalar(Scalar::U64));
                c.inst(Inst::Convert {
                    result: word,
                    flag: None,
                    operand: ptr,
                    mode: ConvertMode::PtrToInt,
                });
                self.runtime(c, RtOp::MapHashAddWord, &[state, word]);
            }
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Fold)?;
                self.emit_call(c, f, &[Arg::Address(p), Arg::Value(state)]);
            }
            FieldTy::Seq(item) if **item == FieldTy::Scalar(Scalar::U8) => {
                let data_ty = byte_storage_ptr(self.module);
                let data = c.read_seq_word(p, SeqWord::Data, data_ty);
                let len = c.read_seq_word(p, SeqWord::Len, Ty::Scalar(Scalar::U64));
                self.runtime(c, RtOp::MapHashAddBytes, &[state, data, len]);
            }
            FieldTy::Seq(item) => self.fold_sequence(c, item, p, true, None, state)?,
            FieldTy::Array(item, len) => {
                self.fold_sequence(c, item, p, false, Some(*len), state)?
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.read_at(p, nty);
                let at = c.node_payload(node, field, TypeId(t.0));
                let f = self.function(TypeId(t.0), KeyOp::Fold)?;
                self.emit_call(c, f, &[Arg::Address(at), Arg::Value(state)]);
            }
            FieldTy::RegionRef(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Fold)?;
                self.emit_call(c, f, &[Arg::Address(p), Arg::Value(state)]);
            }
            FieldTy::View(inner) | FieldTy::Mut(inner) => self.fold_field(c, inner, p, state)?,
            FieldTy::Locator(target) => {
                let (blob, at, width) = self.locator_window(c, p)?;
                self.fold_packed(c, target, blob, at, width, state)?;
            }
            _ => return Err("hashing this key recipe is not built"),
        }
        Ok(())
    }
    fn fold_packed(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        blob: AddressId,
        mut at: ValueId,
        width: ValueId,
        state: ValueId,
    ) -> Result<ValueId, &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let bits = match s.size() {
                    1 => Scalar::U8,
                    2 => Scalar::U16,
                    4 => Scalar::U32,
                    _ => Scalar::U64,
                };
                let word = Self::packed_word(c, blob, at, bits);
                let word = c.widen(word);
                self.runtime(c, RtOp::MapHashAddWord, &[state, word]);
                let size = c.constant(s.size());
                at = c.binary(BinaryOp::Add, at, size);
            }
            FieldTy::Text => {
                let len = Self::packed_count(c, blob, at, width);
                at = c.binary(BinaryOp::Add, at, width);
                let bytes = c.offset_value_ty(self.module, blob, at, len);
                at = c.binary(BinaryOp::Add, at, len);
                self.runtime(c, RtOp::MapHashAddBytes, &[state, bytes, len]);
            }
            FieldTy::Array(item, count) => {
                let len = c.constant(*count);
                at = self.fold_packed_sequence(c, item, blob, at, width, len, state)?;
            }
            FieldTy::FixedSpan(item) | FieldTy::SeqSpan(item) | FieldTy::IndexedSpan(item) => {
                let len = Self::packed_count(c, blob, at, width);
                at = c.binary(BinaryOp::Add, at, width);
                if !matches!(field, FieldTy::FixedSpan(_)) {
                    at = c.binary(BinaryOp::Add, at, width);
                }
                if **item == FieldTy::Scalar(Scalar::U8) {
                    let bytes = c.offset_value_ty(self.module, blob, at, len);
                    self.runtime(c, RtOp::MapHashAddBytes, &[state, bytes, len]);
                    at = c.binary(BinaryOp::Add, at, len);
                } else {
                    at = self.fold_packed_sequence(c, item, blob, at, width, len, state)?;
                }
                if matches!(field, FieldTy::IndexedSpan(_)) {
                    let trailer = c.mul(len, width);
                    at = c.binary(BinaryOp::Add, at, trailer);
                }
            }
            FieldTy::Inline(ty) => {
                let compact = match &self.recipes[ty.index()].layout {
                    Layout::Compact(set)
                        if set.at.iter().any(|k| {
                            k.tag
                                .is_some_and(|t| t.encoding != hirsel_core_layout::Encoding::Direct)
                        }) =>
                    {
                        return Err("an optional link is not a key");
                    }
                    Layout::Compact(_) => true,
                    _ => false,
                };
                match self.module.types[ty.index()].body.clone() {
                    ShapeBody::Record(fields) => {
                        for f in &fields {
                            at = self.fold_packed(c, &f.ty, blob, at, width, state)?;
                        }
                    }
                    ShapeBody::Variant(cases) => {
                        let tag_width = if compact {
                            hirsel_core_layout::tag_width(cases.len())
                        } else {
                            8
                        };
                        let scalar = match tag_width {
                            1 => Scalar::U8,
                            2 => Scalar::U16,
                            4 => Scalar::U32,
                            _ => Scalar::U64,
                        };
                        let tag = Self::packed_word(c, blob, at, scalar);
                        let word = c.widen(tag);
                        self.runtime(c, RtOp::MapHashAddWord, &[state, word]);
                        let tag_size = c.constant(tag_width);
                        let start = c.binary(BinaryOp::Add, at, tag_size);
                        let done = c.block(&[Ty::Scalar(Scalar::U64)]);
                        let mut arms = vec![];
                        for i in 0..cases.len() {
                            let block = c.block(&[]);
                            arms.push(hirsel_core_ir::SwitchArm {
                                value: i as u64,
                                edge: c.edge(block, &[]),
                            });
                        }
                        let otherwise = arms.last().unwrap().edge;
                        let range = PoolRange::push(
                            &mut c.body.pools.arms,
                            arms[..arms.len() - 1].iter().copied(),
                        );
                        c.end(Terminator::Switch {
                            value: tag,
                            arms: range,
                            otherwise,
                        });
                        for (i, case) in cases.iter().enumerate() {
                            c.start(c.body.edges[arms[i].edge.index()].target);
                            let mut end = start;
                            for f in &case.fields {
                                end = self.fold_packed(c, &f.ty, blob, end, width, state)?;
                            }
                            if !compact {
                                let stride = c.constant(
                                    self.recipes[ty.index()]
                                        .logical_size
                                        .ok_or("plain variant logical size is not built")?,
                                );
                                end = c.binary(BinaryOp::Add, at, stride);
                            }
                            c.jump(done, &[end]);
                        }
                        c.start(done);
                        at = c.params(done)[0];
                    }
                }
            }
            _ => return Err("hashing this packed recipe field is not built"),
        }
        Ok(at)
    }
    #[allow(clippy::too_many_arguments)]
    fn fold_packed_sequence(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        blob: AddressId,
        at: ValueId,
        width: ValueId,
        len: ValueId,
        state: ValueId,
    ) -> Result<ValueId, &'static str> {
        self.runtime(c, RtOp::MapHashAddWord, &[state, len]);
        let head = c.block(&[Ty::Scalar(Scalar::U64); 2]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        let zero = c.constant(0);
        c.jump(head, &[zero, at]);
        c.start(head);
        let [i, cursor] = c.params(head);
        let on = c.compare(CompareOp::Lt, i, len);
        c.branch(on, body, done);
        c.start(body);
        let next = self.fold_packed(c, item, blob, cursor, width, state)?;
        let one = c.constant(1);
        let i = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[i, next]);
        c.start(done);
        Ok(cursor)
    }
    fn fold_sequence(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        seq: AddressId,
        is_seq: bool,
        fixed_len: Option<u64>,
        state: ValueId,
    ) -> Result<(), &'static str> {
        let u = Ty::Scalar(Scalar::U64);
        let init_len = match fixed_len {
            Some(n) => c.constant(n),
            None => c.read_seq_word(seq, SeqWord::Len, u),
        };
        self.runtime(c, RtOp::MapHashAddWord, &[state, init_len]);
        let zero = c.constant(0);
        let head = c.block(&[u]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let cur_len = if is_seq {
            c.read_seq_word(seq, SeqWord::Len, u)
        } else {
            init_len
        };
        let on = c.compare(CompareOp::Lt, i, cur_len);
        c.branch(on, body, done);
        c.start(body);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let p = if is_seq {
            c.sub_addr(seq, &[Step::Deref, Step::Index(i)], place)
        } else {
            c.sub_addr(seq, &[Step::Index(i)], place)
        };
        self.fold_field(c, item, p, state)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(done);
        Ok(())
    }
    fn encode_type(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        p: ValueId,
        blob: AddressId,
        at: ValueId,
    ) -> Result<(), &'static str> {
        if matches!(self.recipes[ty.index()].layout, Layout::Compact(_)) {
            return Err("the packed encoding of this span element is not built");
        }
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => {
                let mut off = 0;
                for (i, f) in fs.iter().enumerate() {
                    let x =
                        c.field_addr(self.module, &mut self.recipes, p, ty, None, i as u32, &f.ty)?;
                    let k = c.constant(off);
                    let to = c.binary(BinaryOp::Add, at, k);
                    self.encode_field(c, &f.ty, x, blob, to)?;
                    off +=
                        hirsel_core_layout::field_size(&self.module.types, &self.recipes, &f.ty).2;
                }
            }
            ShapeBody::Variant(cs) => {
                let stride = self.recipes[ty.index()]
                    .logical_size
                    .ok_or("plain variant logical size is not built")?;
                let whole = c.address(p, PlaceTy::Declared(ty));
                let tag = c.value(Ty::Scalar(Scalar::U32));
                c.inst(Inst::Case {
                    result: tag,
                    address: whole,
                });
                let done = c.block(&[]);
                let mut arms = vec![];
                for i in 0..cs.len() {
                    let target = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(target, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tag,
                    arms: range,
                    otherwise,
                });
                for (i, case) in cs.iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    let mut field_addrs = Vec::with_capacity(case.fields.len());
                    for (j, f) in case.fields.iter().enumerate() {
                        let x = c.field_addr(
                            self.module,
                            &mut self.recipes,
                            p,
                            ty,
                            Some(i as u32),
                            j as u32,
                            &f.ty,
                        )?;
                        field_addrs.push((&f.ty, x));
                    }
                    let k = c.constant(i as u64);
                    Self::store_packed(c, blob, at, k, Scalar::U64);
                    let mut off = 8;
                    for (fty, x) in field_addrs {
                        let k = c.constant(off);
                        let to = c.binary(BinaryOp::Add, at, k);
                        self.encode_field(c, fty, x, blob, to)?;
                        off +=
                            hirsel_core_layout::field_size(&self.module.types, &self.recipes, fty)
                                .2;
                    }
                    if off < stride {
                        let zero = c.typed_constant(Scalar::U8, 0);
                        let k = c.constant(off);
                        let start = c.binary(BinaryOp::Add, at, k);
                        let k = c.constant(stride);
                        let end = c.binary(BinaryOp::Add, at, k);
                        let head = c.block(&[Ty::Scalar(Scalar::U64)]);
                        let body = c.block(&[]);
                        c.jump(head, &[start]);
                        c.start(head);
                        let to = c.params(head)[0];
                        let more = c.compare(CompareOp::Lt, to, end);
                        c.branch(more, body, done);
                        c.start(body);
                        Self::store_packed(c, blob, to, zero, Scalar::U8);
                        let one = c.constant(1);
                        let next = c.binary(BinaryOp::Add, to, one);
                        c.jump(head, &[next]);
                    } else {
                        c.jump(done, &[]);
                    }
                }
                c.start(done);
            }
        }
        Ok(())
    }
    fn encode_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        x: AddressId,
        blob: AddressId,
        at: ValueId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) => {
                let v = c.read_at(x, Ty::Scalar(*s));
                Self::store_packed(c, blob, at, v, *s);
            }
            FieldTy::Inline(t) => {
                let xp = c.pointer_of(self.module, x);
                self.encode_type(c, TypeId(t.0), xp, blob, at)?
            }
            FieldTy::Array(item, len) => {
                let (_, _, logical) =
                    hirsel_core_layout::field_size(&self.module.types, &self.recipes, item);
                let zero = c.constant(0);
                let head = c.block(&[Ty::Scalar(Scalar::U64)]);
                let body = c.block(&[]);
                let done = c.block(&[]);
                c.jump(head, &[zero]);
                c.start(head);
                let i = c.params(head)[0];
                let limit = c.constant(*len);
                let on = c.compare(CompareOp::Lt, i, limit);
                c.branch(on, body, done);
                c.start(body);
                let place = field_place_ty(self.module, &mut self.recipes, item)?;
                let from = c.addr_at(AddressBase::Address(x), &[Step::Index(i)], place);
                let l = c.constant(logical);
                let l = c.mul(i, l);
                let to = c.binary(BinaryOp::Add, at, l);
                self.encode_field(c, item, from, blob, to)?;
                let one = c.constant(1);
                let next = c.binary(BinaryOp::Add, i, one);
                c.jump(head, &[next]);
                c.start(done);
            }
            _ => return Err("the packed encoding of this span element is not built"),
        }
        Ok(())
    }
    fn store_packed(c: &mut Code, blob: AddressId, at: ValueId, value: ValueId, s: Scalar) {
        let u64t = Ty::Scalar(Scalar::U64);
        let blob_cap = c.read_seq_word(blob, SeqWord::Cap, u64t);
        let size = c.constant(s.size());
        let (end, ovf) = c.checked_add(at, size);
        let check = c.block(&[]);
        let ok = c.block(&[]);
        let trap = c.block(&[]);
        c.branch(ovf, trap, check);
        c.start(check);
        let in_bounds = c.compare(CompareOp::Le, end, blob_cap);
        c.branch(in_bounds, ok, trap);
        c.start(trap);
        c.end(Terminator::Unreachable);
        c.start(ok);
        let address = c.sub_addr(
            blob,
            &[Step::Deref, Step::Byte(at)],
            PlaceTy::Value(Ty::Scalar(s)),
        );
        c.inst(Inst::Store { address, value });
    }
}

pub(super) struct Code {
    pub(super) body: Body,
    current: BlockId,
    open: Vec<Inst>,
    pub(super) unwind: Option<BlockId>,
}
impl Code {
    pub(super) fn new(params: &[Ty]) -> Self {
        let mut c = Self {
            body: Body::default(),
            current: BlockId(0),
            open: vec![],
            unwind: None,
        };
        c.block(params);
        c
    }
    pub(super) fn value(&mut self, ty: Ty) -> ValueId {
        let id = ValueId(self.body.values.len() as u32);
        self.body.values.push(ty);
        id
    }
    pub(super) fn inst(&mut self, inst: Inst) {
        self.open.push(inst);
    }
    pub(super) fn block(&mut self, tys: &[Ty]) -> BlockId {
        let start = self.body.pools.values.len();
        for &ty in tys {
            let value = self.value(ty);
            self.body.pools.values.push(value);
        }
        let params = PoolRange::new(start as u32, tys.len() as u32);
        let id = BlockId(self.body.blocks.len() as u32);
        self.body.blocks.push(Block {
            params,
            insts: PoolRange::EMPTY,
            anchor: None,
            decision: false,
        });
        self.body.terminators.push(Terminator::Unreachable);
        id
    }
    pub(super) fn params(&self, b: BlockId) -> [ValueId; 2] {
        let ps = self.body.blocks[b.index()]
            .params
            .get(&self.body.pools.values)
            .unwrap();
        [ps[0], ps.get(1).copied().unwrap_or(ps[0])]
    }
    pub(super) fn start(&mut self, b: BlockId) {
        self.current = b;
    }
    pub(super) fn current(&self) -> BlockId {
        self.current
    }
    pub(super) fn end(&mut self, t: Terminator) {
        self.body.blocks[self.current.index()].insts =
            PoolRange::push(&mut self.body.insts, self.open.drain(..));
        self.body.inst_anchors.resize(self.body.insts.len(), None);
        self.body.terminators[self.current.index()] = t;
    }
    pub(super) fn edge(&mut self, target: BlockId, args: &[ValueId]) -> EdgeId {
        let args = PoolRange::push(&mut self.body.pools.values, args.iter().copied());
        let id = EdgeId(self.body.edges.len() as u32);
        self.body.edges.push(Edge {
            target,
            args,
            cold: false,
        });
        id
    }
    pub(super) fn jump(&mut self, target: BlockId, args: &[ValueId]) {
        let edge = self.edge(target, args);
        self.end(Terminator::Jump(edge));
    }
    pub(super) fn branch(&mut self, on: ValueId, yes: BlockId, no: BlockId) {
        let yes = self.edge(yes, &[]);
        let no = self.edge(no, &[]);
        self.end(Terminator::Branch {
            condition: on,
            yes,
            no,
        });
    }
    pub(super) fn require(&mut self, on: ValueId, no: BlockId) {
        let yes = self.block(&[]);
        self.branch(on, yes, no);
        self.start(yes);
    }
    pub(super) fn typed_constant(&mut self, ty: Scalar, bits: u64) -> ValueId {
        let result = self.value(Ty::Scalar(ty));
        self.inst(Inst::Const { result, bits });
        result
    }
    pub(super) fn constant(&mut self, bits: u64) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(Inst::Const { result, bits });
        result
    }
    pub(super) fn field_size(&mut self, field: &FieldTy) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(Inst::LayoutConst {
            result,
            query: LayoutQuery::FieldSize(field.clone()),
        });
        result
    }
    pub(super) fn boolean(&mut self, value: bool) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(Inst::Const {
            result,
            bits: u64::from(value),
        });
        result
    }
    pub(super) fn binary(&mut self, op: BinaryOp, left: ValueId, right: ValueId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(Inst::Binary {
            result,
            op,
            left,
            right,
            fail: None,
        });
        result
    }
    pub(super) fn mul(&mut self, left: ValueId, right: ValueId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(Inst::IntArith {
            result,
            flag: None,
            op: ArithOp::Mul,
            mode: ArithMode::Wrapping,
            left,
            right,
        });
        result
    }
    pub(super) fn compare(&mut self, op: CompareOp, left: ValueId, right: ValueId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(Inst::Compare {
            result,
            op,
            left,
            right,
        });
        result
    }
    pub(super) fn address(&mut self, p: ValueId, ty: PlaceTy) -> AddressId {
        self.addr_at(AddressBase::Value(p), &[], ty)
    }
    pub(super) fn addr_at(&mut self, base: AddressBase, steps: &[Step], ty: PlaceTy) -> AddressId {
        let steps = PoolRange::push(&mut self.body.pools.steps, steps.iter().copied());
        let id = AddressId(self.body.addresses.len() as u32);
        self.body.addresses.push(AddressInfo { base, steps, ty });
        self.inst(Inst::Address {
            address: id,
            fail: None,
        });
        id
    }
    pub(super) fn sub_addr(&mut self, base: AddressId, steps: &[Step], ty: PlaceTy) -> AddressId {
        self.addr_at(AddressBase::Address(base), steps, ty)
    }
    pub(super) fn byte_addr(
        &mut self,
        base: AddressBase,
        offset: ValueId,
        ty: PlaceTy,
    ) -> AddressId {
        self.addr_at(base, &[Step::Byte(offset)], ty)
    }
    pub(super) fn word_field_addr(
        &mut self,
        base: AddressId,
        field: u32,
        ty: PlaceTy,
    ) -> AddressId {
        self.sub_addr(base, &[Step::Field(field)], ty)
    }
    pub(super) fn const_byte_addr(
        &mut self,
        base: AddressBase,
        offset: u64,
        ty: PlaceTy,
    ) -> AddressId {
        let off = self.constant(offset);
        self.byte_addr(base, off, ty)
    }
    pub(super) fn pointer_of(&mut self, module: &mut Module, address: AddressId) -> ValueId {
        let ty = ptr_ty(
            module,
            Pointee::Place(self.body.addresses[address.index()].ty),
        );
        let result = self.value(ty);
        self.inst(Inst::Pointer { result, address });
        result
    }
    pub(super) fn checked_add(&mut self, left: ValueId, right: ValueId) -> (ValueId, ValueId) {
        let result = self.value(Ty::Scalar(Scalar::U64));
        let flag = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(Inst::IntArith {
            result,
            flag: Some(flag),
            op: ArithOp::Add,
            mode: ArithMode::Checked,
            left,
            right,
        });
        (result, flag)
    }
    pub(super) fn payload_addr(&mut self, module: &Module, p: ValueId, ty: TypeId) -> AddressId {
        if module.types[ty.index()].repr == LRepr::Region {
            self.addr_at(AddressBase::Value(p), &[Step::Deref], PlaceTy::Declared(ty))
        } else {
            self.address(p, PlaceTy::Declared(ty))
        }
    }
    pub(super) fn field_addr(
        &mut self,
        module: &mut Module,
        recipes: &mut Vec<RecipeRow>,
        p: ValueId,
        ty: TypeId,
        case: Option<u32>,
        field: u32,
        field_ty: &FieldTy,
    ) -> Result<AddressId, &'static str> {
        if case.is_none()
            && field == 0
            && let Some(s) = scalar_row(module, ty)
        {
            return Ok(self.address(p, PlaceTy::Value(Ty::Scalar(s))));
        }
        let base = self.payload_addr(module, p, ty);
        self.project_field_addr(module, recipes, base, case, field, field_ty)
    }
    pub(super) fn project_field_addr(
        &mut self,
        module: &mut Module,
        recipes: &mut Vec<RecipeRow>,
        base: AddressId,
        case: Option<u32>,
        field: u32,
        field_ty: &FieldTy,
    ) -> Result<AddressId, &'static str> {
        let step = match case {
            None => Step::Field(field),
            Some(case) => Step::CaseField { case, field },
        };
        let place = field_place_ty(module, recipes, field_ty)?;
        Ok(self.sub_addr(base, &[step], place))
    }
    pub(super) fn seq_word(&mut self, base: AddressId, word: SeqWord, ty: Ty) -> AddressId {
        self.sub_addr(base, &[Step::Seq(word)], PlaceTy::Value(ty))
    }
    pub(super) fn read_seq_word(&mut self, base: AddressId, word: SeqWord, ty: Ty) -> ValueId {
        let at = self.seq_word(base, word, ty);
        self.read_at(at, ty)
    }
    pub(super) fn node_payload(
        &mut self,
        node: ValueId,
        field: &FieldTy,
        target: TypeId,
    ) -> AddressId {
        if matches!(field, FieldTy::Box(_)) {
            self.address(node, PlaceTy::Declared(target))
        } else {
            self.addr_at(
                AddressBase::Value(node),
                &[Step::Field(1)],
                PlaceTy::Declared(target),
            )
        }
    }
    pub(super) fn offset_value_ty(
        &mut self,
        module: &mut Module,
        blob: AddressId,
        offset: ValueId,
        len: ValueId,
    ) -> ValueId {
        let u8t = Ty::Scalar(Scalar::U8);
        let u64t = Ty::Scalar(Scalar::U64);
        let pty = ptr_ty(module, Pointee::Place(PlaceTy::Value(u8t)));
        let zero = self.constant(0);
        let empty = self.compare(CompareOp::Eq, len, zero);
        let is_empty = self.block(&[]);
        let nonempty = self.block(&[]);
        let check = self.block(&[]);
        let ok = self.block(&[]);
        let trap = self.block(&[]);
        let done = self.block(&[pty]);
        self.branch(empty, is_empty, nonempty);
        self.start(is_empty);
        let null = self.value(pty);
        self.inst(Inst::Const {
            result: null,
            bits: 0,
        });
        self.jump(done, &[null]);
        self.start(nonempty);
        let blob_len = self.read_seq_word(blob, SeqWord::Len, u64t);
        let one = self.constant(1);
        let (end, ovf) = self.checked_add(offset, one);
        self.branch(ovf, trap, check);
        self.start(check);
        let in_bounds = self.compare(CompareOp::Le, end, blob_len);
        self.branch(in_bounds, ok, trap);
        self.start(trap);
        self.end(Terminator::Unreachable);
        self.start(ok);
        let id = self.sub_addr(
            blob,
            &[Step::Deref, Step::Byte(offset)],
            PlaceTy::Value(u8t),
        );
        let p = self.pointer_of(module, id);
        self.jump(done, &[p]);
        self.start(done);
        self.params(done)[0]
    }
    pub(super) fn store_at(&mut self, address: AddressId, value: ValueId) {
        let ty = self.body.values[value.index()];
        let address = if self.body.addresses[address.index()].ty == PlaceTy::Value(ty) {
            address
        } else {
            self.sub_addr(address, &[], PlaceTy::Value(ty))
        };
        self.inst(Inst::Store { address, value });
    }
    pub(super) fn read_at(&mut self, address: AddressId, ty: Ty) -> ValueId {
        self.read_mode(address, ty, ReadMode::Bits)
    }
    pub(super) fn take_at(&mut self, address: AddressId, ty: Ty) -> ValueId {
        self.read_mode(address, ty, ReadMode::Take)
    }
    fn read_mode(&mut self, address: AddressId, ty: Ty, mode: ReadMode) -> ValueId {
        let address = if self.body.addresses[address.index()].ty == PlaceTy::Value(ty) {
            address
        } else {
            self.sub_addr(address, &[], PlaceTy::Value(ty))
        };
        let result = self.value(ty);
        self.inst(Inst::Read {
            result,
            address,
            mode,
        });
        result
    }
    pub(super) fn read(&mut self, p: ValueId, ty: Ty) -> ValueId {
        let address = self.address(p, PlaceTy::Value(ty));
        let result = self.value(ty);
        self.inst(Inst::Read {
            result,
            address,
            mode: ReadMode::Bits,
        });
        result
    }
    pub(super) fn widen(&mut self, operand: ValueId) -> ValueId {
        if self.body.values[operand.index()] == Ty::Scalar(Scalar::U64) {
            operand
        } else {
            let result = self.value(Ty::Scalar(Scalar::U64));
            self.inst(Inst::Convert {
                result,
                flag: None,
                operand,
                mode: ConvertMode::Widen,
            });
            result
        }
    }
    fn scalar_word_at(&mut self, a: AddressId, s: Scalar) -> ValueId {
        let mut value = self.read_at(a, Ty::Scalar(s));
        if s == Scalar::Bool {
            let yes = self.block(&[]);
            let no = self.block(&[]);
            let done = self.block(&[Ty::Scalar(Scalar::U64)]);
            self.branch(value, yes, no);
            self.start(yes);
            let one = self.constant(1);
            self.jump(done, &[one]);
            self.start(no);
            let zero = self.constant(0);
            self.jump(done, &[zero]);
            self.start(done);
            return self.params(done)[0];
        }
        let unsigned = match s {
            Scalar::I8 => Some(Scalar::U8),
            Scalar::I16 => Some(Scalar::U16),
            Scalar::I32 | Scalar::Char => Some(Scalar::U32),
            Scalar::I64 => Some(Scalar::U64),
            _ => None,
        };
        if let Some(t) = unsigned {
            let result = self.value(Ty::Scalar(t));
            self.inst(Inst::Convert {
                result,
                flag: None,
                operand: value,
                mode: if s == Scalar::Char {
                    ConvertMode::Widen
                } else {
                    ConvertMode::Truncate
                },
            });
            value = result;
        }
        self.widen(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_eval as eval;
    use hirsel_core_ir::{text, wf};

    #[test]
    fn scalar_carriers_hash_their_logical_bits() {
        for (name, ty, bits, want) in [
            ("signed8", "i8", 255, 0xfdac8a698572a86du64),
            ("signed16", "i16", 65535, 0x31f9a4fb3b59a544),
            ("signed64", "i64", u64::MAX, 0x2f205be2fec8e38d),
            ("codepoint", "char", 955, 0xd05f312899da5ec7),
            ("truth", "bool", 1, 0x1e9f734161d62dd9),
            ("falsehood", "bool", 0, 0xbd60acb658c79e45),
        ] {
            let mut m = text::parse(&format!(
                "core v1\ntype t0 = own \"{name}\" value {ty} {{ n:{ty} }}\n"
            ))
            .unwrap();
            let f = ensure(&mut m, TypeId(0), KeyOp::Hash).unwrap();
            wf::module(&m).unwrap();
            let outcome = eval::run_map_hash(&m, f, &[bits], u64::MAX, [0; 16])
                .0
                .outcome;
            assert_eq!(outcome, eval::Outcome::Returned(vec![want]), "{name}");
            assert!(
                m.functions[f.index()]
                    .body
                    .as_ref()
                    .unwrap()
                    .slots
                    .is_empty(),
                "{name}: scalar key spill"
            );
        }
    }

    #[test]
    fn metadata_is_built_once_per_key_type() {
        let mut source = String::from("fn repeated[T:key,U:key](a:T,b:T,c:U,d:U)->bool {\n");
        source.push_str(&"let _ = a == b; let _ = c == d;\n".repeat(256));
        source.push_str("true }");
        let (index, inputs) = crate::tests::program_inputs(&source);
        let p = Program::declare(&index, &inputs);
        let f = p
            .fns
            .iter()
            .position(|f| f.path.0.name == "repeated")
            .unwrap();
        let mut emitter = Emitter::new();
        let mut cx = Cx::new(&p, f, &mut emitter);
        cx.run(f, p.fns[f].body.unwrap());
        let out = (&cx.out.refusals, &cx.out.gaps);
        assert!(out.0.is_empty() && out.1.is_empty(), "{out:?}");
        assert_eq!(cx.key_metadata_builds, 2);
        let glue: Vec<_> = cx.key_functions.values().map(|(_, f, _)| *f).collect();
        assert_eq!(glue.len(), 2);
        let key = |c: &CallSite| matches!(c.callee, Callee::Direct(f) if glue.contains(&f));
        let key_calls = cx.b.calls.iter().filter(|c| key(*c)).count();
        assert_eq!(key_calls, 512);
        assert!(cx.finish().function.is_some());
    }

    #[test]
    fn siphash_structural_encoding_oracles() {
        let vectors = [
            (
                "type t0 = own \"word\" { n:u64 }",
                "",
                vec![(0, "u64", "const 7")],
                None,
                0x6634b0bda4fe8a7b,
            ),
            (
                "type t0 = own \"signed\" { n:i8 }",
                "",
                vec![(0, "u8", "const 255")],
                None,
                0xfdac8a698572a86d,
            ),
            (
                "type t0 = own \"outer\" { a:t1, b:u8 }\ntype t1 = own \"inner\" { a:u64 }",
                "",
                vec![(0, "u64", "const 7"), (8, "u8", "const 9")],
                None,
                0x2a14c8b24e26fd21,
            ),
            (
                "type t0 = own \"variant\" | Empty { } | Value { n:u64 }",
                "",
                vec![(8, "u64", "const 7")],
                Some(1),
                0x957b376efb4ab749,
            ),
            (
                "type t0 = own \"String\" { bytes:seq u8 }",
                "static d0 = align 1 hex 616263",
                vec![
                    (0, "ptr(static d0)", "static d0"),
                    (8, "u64", "const 3"),
                    (16, "u64", "const 0"),
                ],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"String\" { bytes:seq u8 }",
                "",
                vec![
                    (0, "ptr(storage seq u8)", "const 0x0"),
                    (8, "u64", "const 0"),
                    (16, "u64", "const 0"),
                ],
                None,
                0xbd60acb658c79e45,
            ),
            (
                "type t0 = own \"List\" { items:seq u64 }",
                "static d0 = align 8 hex 07000000000000000900000000000000",
                vec![
                    (0, "ptr(static d0)", "static d0"),
                    (8, "u64", "const 2"),
                    (16, "u64", "const 2"),
                ],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator text }",
                "static d0 = align 8 hex 050000000000000002000000000000000300616263",
                vec![],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u64 }",
                "static d0 = align 8 hex 12000000000000000200000000000000020007000000000000000900000000000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u64 }",
                "static d0 = align 8 hex 140000000000000002000000000000000200100007000000000000000900000000000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u64 }",
                "static d0 = align 8 hex 18000000000000000200000000000000020010000700000000000000090000000000000000000800",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Native\" { a:indexed u64, tail:i8 }",
                "static d0 = align 8 hex 19000000000000000200000000000000020010000700000000000000090000000000000000000800ff",
                vec![],
                None,
                0x26ae89defe6d5bf4,
            ),
            (
                "type t0 = own \"located\" { at:locator text }",
                "static d0 = align 8 hex 0700000000000000040000000000000003000000616263",
                vec![],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u64 }",
                "static d0 = align 8 hex 140000000000000004000000000000000200000007000000000000000900000000000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u64 }",
                "static d0 = align 8 hex 18000000000000000400000000000000020000001000000007000000000000000900000000000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u64 }",
                "static d0 = align 8 hex 200000000000000004000000000000000200000010000000070000000000000009000000000000000000000008000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Native\" { a:indexed u64, tail:i8 }",
                "static d0 = align 8 hex 210000000000000004000000000000000200000010000000070000000000000009000000000000000000000008000000ff",
                vec![],
                None,
                0x26ae89defe6d5bf4,
            ),
            (
                "type t0 = own \"located\" { at:locator text }",
                "static d0 = align 8 hex 0b0000000000000008000000000000000300000000000000616263",
                vec![],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u64 }",
                "static d0 = align 8 hex 18000000000000000800000000000000020000000000000007000000000000000900000000000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u64 }",
                "static d0 = align 8 hex 200000000000000008000000000000000200000000000000100000000000000007000000000000000900000000000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u64 }",
                "static d0 = align 8 hex 30000000000000000800000000000000020000000000000010000000000000000700000000000000090000000000000000000000000000000800000000000000",
                vec![],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Native\" { a:indexed u64, tail:i8 }",
                "static d0 = align 8 hex 31000000000000000800000000000000020000000000000010000000000000000700000000000000090000000000000000000000000000000800000000000000ff",
                vec![],
                None,
                0x26ae89defe6d5bf4,
            ),
            (
                "type t0 = own \"reference\" { at:region_ref t1 }\ntype t1 = region \"Native\" { a:u64, b:u64 }",
                "static d0 = align 8 hex 07000000000000000900000000000000",
                vec![(0, "ptr(static d0)", "static d0")],
                None,
                0x2a14c8b24e26fd21,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u8 }",
                "static d0 = align 8 hex 050000000000000002000000000000000300616263",
                vec![],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u8 }",
                "static d0 = align 8 hex 0700000000000000020000000000000003000300616263",
                vec![],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u8 }",
                "static d0 = align 8 hex 0d00000000000000020000000000000003000300616263000001000200",
                vec![],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Tag\" | Empty { } | Value { n:u64 }",
                "static d0 = align 8 hex 09000000000000000200000000000000010700000000000000",
                vec![],
                None,
                0x957b376efb4ab749,
            ),
            (
                "type t0 = own \"chain\" | End { m:u64 } | Link { n:u64, next:box t0 }",
                "static d0 = align 8 hex 05000000000000000000000000000000",
                vec![(0, "u64", "const 7"), (8, "ptr(static d0)", "static d0")],
                Some(1),
                0x1b75674e896b8286,
            ),
            (
                "type t0 = own \"head\" | Stop { m:u64 } | Node { next:box t0, n:u64 }",
                "static d0 = align 8 hex 00000000000000000500000000000000",
                vec![(0, "ptr(static d0)", "static d0"), (8, "u64", "const 9")],
                Some(1),
                0x3937cf5c1e896bd3,
            ),
        ];
        for (types, statics, fields, case, want) in vectors {
            let mut m = text::parse(&format!("core v1\n{types}\n{statics}\n")).unwrap();
            let hash = ensure(&mut m, TypeId(0), KeyOp::Hash).unwrap();
            wf::module(&m).unwrap();
            let sig = m.functions[hash.index()].signature;
            assert_eq!(ensure(&mut m, TypeId(0), KeyOp::Hash), Ok(hash));
            let mut addresses = String::new();
            let mut stores = String::new();
            for (i, (offset, ty, init)) in fields.iter().enumerate() {
                let a = i + 1;
                let v = 2 * i;
                addresses.push_str(&format!("addr a{a} = a0 byte v{v} : {ty}\n"));
                stores.push_str(&format!(
                    "v{v}: u64 = const {offset}\nv{}: {ty} = {init}\naddress a{a}\nstore a{a}, v{}\n",
                    v + 1,
                    v + 1
                ));
            }
            let located = matches!(&m.types[0].body, ShapeBody::Record(fs) if matches!(fs[0].ty, FieldTy::Locator(_)));
            if located {
                assert!(fields.is_empty());
                stores.push_str("carrier a0 static_locator d0 offset 0\n");
            }
            let result = fields.len() * 2;
            let u64_ = Ty::Scalar(Scalar::U64);
            let g = signature_id(
                &mut m,
                Signature::new(vec![], vec![Result_::Value(u64_)], None),
            );
            let (n, f) = (m.instances.len(), m.functions.len());
            let set = case.map_or_else(String::new, |k| format!("set_case a0, {k}\n"));
            let fixture = format!(
                "{}\ninst n{n} = app@1/hash/check [] []\nfn f{f} = n{n} g{} {{\nslot s0 = t0\naddr a0 = s0 : t0\n{addresses}b0:\nlive s0\naddress a0\n{set}{stores}v{result}: u64 = call f{} g{} (&a0)\nreturn v{result}\n}}\n",
                text::print(&m),
                g.0,
                hash.0,
                sig.0
            );
            let m = text::parse(&fixture).unwrap();
            if located {
                wf::module(&m).unwrap();
            }
            let run = eval::run_map_hash(&m, FuncId(f as u32), &[], 0, [0; 16]).0;
            assert_eq!(run.outcome, eval::Outcome::Returned(vec![want]), "{types}");
            assert_eq!(run.used, 0);
        }
    }
}

#[cfg(test)]
mod located_order_tests {
    use super::*;
    use hirsel_core_eval as eval;
    use hirsel_core_ir::{text, wf};
    fn word(bytes: &mut Vec<u8>, value: u64, width: usize) {
        bytes.extend_from_slice(&value.to_le_bytes()[..width]);
    }
    fn text_bytes(width: usize, value: &str) -> Vec<u8> {
        let mut out = vec![];
        word(&mut out, value.len() as u64, width);
        out.extend_from_slice(value.as_bytes());
        out
    }
    fn seq(width: usize, values: &[&str], indexed: bool) -> Vec<u8> {
        let mut data = vec![];
        let mut offsets = vec![];
        for value in values {
            offsets.push(data.len() as u64);
            data.extend(text_bytes(width, value));
        }
        let mut out = vec![];
        word(&mut out, values.len() as u64, width);
        word(&mut out, data.len() as u64, width);
        out.extend(data);
        if indexed {
            for offset in offsets {
                word(&mut out, offset, width);
            }
        }
        out
    }
    fn blob(width: usize, value: &[u8]) -> String {
        let mut bytes = vec![];
        word(&mut bytes, value.len() as u64, 8);
        word(&mut bytes, width as u64, 8);
        bytes.extend(value);
        hirsel_core_ids::hex::encode(&bytes)
    }
    #[test]
    fn typed_locator_order_uses_values_across_widths_and_advances_private_encodings() {
        let mut vectors = vec![
            (
                "locator text".to_owned(),
                "".to_owned(),
                2,
                text_bytes(2, "abc"),
                4,
                text_bytes(4, "abc"),
                0,
            ),
            (
                "locator text".to_owned(),
                "".to_owned(),
                8,
                text_bytes(8, "ab"),
                2,
                text_bytes(2, "abc"),
                255,
            ),
            (
                "locator seqspan text".to_owned(),
                "".to_owned(),
                2,
                seq(2, &["ab", "c"], false),
                8,
                seq(8, &["ab", "d"], false),
                255,
            ),
            (
                "locator indexed text".to_owned(),
                "".to_owned(),
                4,
                seq(4, &["ab", "c"], true),
                2,
                seq(2, &["ab"], true),
                1,
            ),
        ];
        let mut a = vec![];
        word(&mut a, 2, 2);
        word(&mut a, 1, 8);
        word(&mut a, 9, 8);
        let mut b = vec![];
        word(&mut b, 2, 4);
        word(&mut b, 1, 8);
        word(&mut b, 10, 8);
        vectors.push(("locator fixed u64".into(), "".into(), 2, a, 4, b, 255));
        let mut a = vec![0u8; 16];
        a[0] = 128;
        a[8..16].copy_from_slice(&9u64.to_le_bytes());
        let mut b = vec![0u8; 16];
        b[0] = 127;
        b[8..16].copy_from_slice(&1u64.to_le_bytes());
        vectors.push((
            "region_ref t1".into(),
            r#"type t1 = region "NativeStable" { first:i8, next:u64 }"#.into(),
            2,
            a,
            8,
            b,
            255,
        ));
        let types =
            "type t1 = compact u16 \"OpaqueRecord\" { label:text, rows:indexed text, tail:i8 }";
        let mut a = text_bytes(2, "same");
        a.extend(seq(2, &["a", "b"], true));
        a.push(128);
        let mut b = text_bytes(8, "same");
        b.extend(seq(8, &["a", "b"], true));
        b.push(127);
        vectors.push(("locator t1".into(), types.into(), 2, a, 8, b, 255));
        let types = "type t1 = compact u16 \"OpaqueVariant\" | First { rows:seqspan text } | Second { value:text }";
        let mut a = vec![0];
        a.extend(seq(2, &["z"], false));
        let mut b = vec![1];
        b.extend(text_bytes(4, "a"));
        vectors.push(("locator t1".into(), types.into(), 2, a, 4, b, 255));
        let types = "type t1 = own \"Private\" | Small { n:i8 } | Large { n:u64 }";
        let mut a = vec![];
        word(&mut a, 1, 2);
        a.extend([0u8; 32]);
        a[2 + 8] = 255;
        a[2 + 16 + 8] = 128;
        let mut b = vec![];
        word(&mut b, 1, 8);
        b.extend([0u8; 32]);
        b[8 + 8] = 255;
        b[8 + 16 + 8] = 127;
        vectors.push((
            "locator fixed array 2 t1".into(),
            types.into(),
            2,
            a,
            8,
            b,
            255,
        ));
        let types =
            "type t1 = compact u16 \"OpaqueRecord\" { label:text, rows:indexed text, tail:i8 }";
        let mut a = text_bytes(2, "same");
        a.extend(seq(2, &["a", "bc"], true));
        a.push(7);
        let mut b = text_bytes(8, "same");
        b.extend(seq(8, &["a", "bc"], true));
        b.push(7);
        vectors.push(("locator t1".into(), types.into(), 2, a, 8, b, 0));
        let types = "type t1 = compact u16 \"OpaqueVariant\" | First { rows:seqspan text } | Second { value:text }";
        let mut a = vec![1];
        a.extend(text_bytes(4, "v"));
        let mut b = vec![1];
        b.extend(text_bytes(2, "v"));
        vectors.push(("locator t1".into(), types.into(), 4, a, 2, b, 0));
        let native = [7u64.to_le_bytes(), 9u64.to_le_bytes()].concat();
        vectors.push((
            "region_ref t1".into(),
            "type t1 = region \"NativeStable\" { first:u64, next:u64 }".into(),
            2,
            native.clone(),
            8,
            native,
            0,
        ));
        for (field, types, aw, a, bw, b, want) in vectors {
            let native_reference = field == "region_ref t1";
            let hex = |width, value: &[u8]| {
                if native_reference {
                    hirsel_core_ids::hex::encode(value)
                } else {
                    blob(width, value)
                }
            };
            let check = |op: KeyOp, result: &str, call: &str| {
                let mut m=text::parse(&format!("core v1\ntype t0 = own \"OpaqueCarrier\" {{ at:{field} }}\n{types}\nstatic d0 = align 8 hex {}\nstatic d1 = align 8 hex {}\n",hex(aw,&a),hex(bw,&b))).unwrap();
                let f = ensure(&mut m, TypeId(0), op).unwrap();
                wf::module(&m).unwrap();
                let g = m.functions[f.index()].signature.0;
                let n = m.instances.len();
                let row = m.functions.len();
                let sig = m.signatures.len();
                let source = if native_reference {
                    format!(
                        "{}\nsig g{sig} = () -> ({result})\ninst n{n} = app@1/located/check [] []\nfn f{row} = n{n} g{sig} {{\nslot s0=t0\nslot s1=t0\naddr a0=s0:t0\naddr a1=s1:t0\naddr a2=a0 byte v0:ptr(static d0)\naddr a3=a1 byte v0:ptr(static d1)\nb0:\nlive s0\nlive s1\naddress a0\naddress a1\nv0:u64=const 0\nv1:ptr(static d0)=static d0\nv2:ptr(static d1)=static d1\naddress a2\nstore a2,v1\naddress a3\nstore a3,v2\nv3:{result}=call f{} g{g} ({call})\nreturn v3\n}}\n",
                        text::print(&m),
                        f.0
                    )
                } else {
                    format!(
                        "{}\nsig g{sig} = () -> ({result})\ninst n{n} = app@1/located/check [] []\nfn f{row} = n{n} g{sig} {{\nslot s0=t0\nslot s1=t0\naddr a0=s0:t0\naddr a1=s1:t0\nb0:\nlive s0\nlive s1\naddress a0\naddress a1\ncarrier a0 static_locator d0 offset 0\ncarrier a1 static_locator d1 offset 0\nv0:{result}=call f{} g{g} ({call})\nreturn v0\n}}\n",
                        text::print(&m),
                        f.0
                    )
                };
                let mut m = text::parse(&source).unwrap();
                m.intern();
                if !native_reference {
                    wf::module(&m).unwrap();
                }
                let run = eval::run_map_hash(&m, FuncId(row as u32), &[], 0, [0; 16]).0;
                assert_eq!(run.used, 0);
                match run.outcome {
                    eval::Outcome::Returned(v) => v[0],
                    other => panic!("{field}: {types}: {other:?}"),
                }
            };
            assert_eq!(
                check(KeyOp::Order, "i8", "&a0,&a1"),
                want,
                "{field}: {types}"
            );
            let equal = check(KeyOp::Equal, "bool", "&a0,&a1");
            assert_eq!(equal, u64::from(want == 0), "equal {field}: {types}");
            let hashes = (
                check(KeyOp::Hash, "u64", "&a0"),
                check(KeyOp::Hash, "u64", "&a1"),
            );
            assert_eq!(hashes.0 == hashes.1, want == 0, "hash {field}: {types}");
        }
    }
}
