//! Mechanical `key` glue. Generic calls retain a type recipe until the ordinary
//! instance materializer substitutes it; no source body is checked again.
use super::*;
mod packed_array;
mod runtime;
use hirsel_core_ir::RtOp;
use hirsel_core_layout::{Body as ShapeBody, FieldTy};

mod walk;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum KeyOp {
    Hash,
    Fold,
    Equal,
    Order,
    Ordered(CompareOp),
    /// `$clone[T](from, to)`: MEM-17's own copy; a refusal raises `Capacity`.
    Clone,
    /// `$encode[T](from, blob, at)`: MEM-9's packed encoding of a plain `T` written at
    /// byte `at` of `blob` (a span builder's push in a rigid body, MEM-12).
    Encode,
    /// Core-private closed cleanup property; no value is inspected at runtime.
    NeedsDrop,
    Place,
    Strong,
    Class,
}
impl KeyOp {
    /// The operation's instance at closed row `ty`.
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
            Self::Order => "order.$compare",
            Self::Ordered(CompareOp::Lt) => "order.$lt",
            Self::Ordered(CompareOp::Le) => "order.$le",
            Self::Ordered(CompareOp::Gt) => "order.$gt",
            Self::Ordered(CompareOp::Ge) => "order.$ge",
            Self::Ordered(_) => unreachable!("ordered predicates"),
            Self::Clone => "core.$clone",
            Self::Encode => "span.$encode",
            Self::NeedsDrop => "core.$needs_drop",
        })
    }
    fn signature(self, types: &[hirsel_core_layout::Row], ty: TypeId) -> Signature {
        // The value read is lent as a view; a clone's target is written, through
        // the place a `mut` parameter of its row lends.
        let view = |ty| Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::View,
        };
        let out = |ty| Param::Address {
            place: scalar_abi::mut_place(types, ty),
            loan: Loan::Mut,
        };
        let mut params = vec![view(ty)];
        match self {
            Self::NeedsDrop => {
                return Signature::new(vec![], vec![Ty::Scalar(Scalar::Bool)], None);
            }
            Self::Class => {
                return Signature::new(vec![], vec![Ty::Scalar(Scalar::U8)], None);
            }
            Self::Hash | Self::Place | Self::Strong => {}
            Self::Fold => params.push(Param::Value(Ty::Ptr)),
            Self::Equal | Self::Order | Self::Ordered(_) => params.push(view(ty)),
            Self::Clone | Self::Encode => {
                if self == Self::Clone {
                    params.push(out(ty));
                } else {
                    params.extend([Param::Value(Ty::Ptr), Param::Value(Ty::Scalar(Scalar::U64))]);
                }
                return Signature::new(params, vec![], None);
            }
        }
        let results = match self {
            Self::Fold => vec![],
            Self::Equal | Self::Ordered(_) => vec![Ty::Scalar(Scalar::Bool)],
            Self::Order => vec![Ty::Scalar(Scalar::I8)],
            _ => vec![Ty::Scalar(Scalar::U64)],
        };
        Signature::new(params, results, None)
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
            if let Param::Value(word) = self.e.module.signatures[signature.index()].params[i] {
                // A place-held value carried as its word (FORM #78) is loaded whole.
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
        let result = self.value(self.e.module.signatures[signature.index()].results[0]);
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
    /// The glue function of `op` at `ty`, its row and `ty`'s representation; a generic
    /// `ty` gets an instance the materializer derives once it is closed.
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
                let function = self.e.add_function_abi(
                    InstanceKey {
                        definition: op.definition(),
                        arguments: vec![id],
                        dictionaries: vec![],
                    },
                    op.signature(&self.e.module.types, id),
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

/// `op` at `ty` with every operation it reaches derived into `module` (test assembly,
/// where one module is the whole program).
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

/// `op`'s glue at `ty` as a signature-only row of `module`: the glue is an instance of its own,
/// materialised from `ty`'s closure ([`derive_glue`]), never a body copied into its callers.
pub(super) fn glue_row(module: &mut Module, ty: TypeId, op: KeyOp) -> FuncId {
    Derive::row(module, ty, op)
}

/// Whether `op` at `ty` derives, so that a closed caller is refused where it is
/// checked rather than where it is built.
pub(super) fn derivable(module: &Module, ty: TypeId, op: KeyOp) -> Result<(), &'static str> {
    ensure(&mut module.clone(), ty, op).map(drop)
}

/// `op`'s body at `ty`, alone: every other operation it calls is a signature-only row,
/// an instance of its own.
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
    /// Which of the operation's address parameters, and whether its result, follow the argument
    /// rows' carriage. A clone writes through `to`, so both its places stay addresses.
    pub(super) fn abi(self) -> scalar_abi::SignatureAbi {
        let (params, result) = match self {
            Self::Clone => (vec![false; 2], false),
            Self::NeedsDrop | Self::Class => (vec![], true),
            Self::Encode => (vec![false; 3], false),
            Self::Equal | Self::Order | Self::Ordered(_) => (vec![true; 2], true),
            Self::Hash | Self::Place | Self::Strong => (vec![true], true),
            Self::Fold => (vec![true], false),
        };
        scalar_abi::SignatureAbi { params, result }
    }
    /// The operation's address signature at `ty`, and the signature of its row: the
    /// address one sealed by [`Self::abi`]. Every row of a glue instance, in its own
    /// module and in a caller's, has the sealed one.
    pub(super) fn sealed(self, module: &Module, ty: TypeId) -> (Signature, Signature) {
        let place = self.signature(&module.types, ty);
        let mut sealed = place.clone();
        scalar_abi::Plan::signature(module, &mut sealed, &self.abi());
        (place, sealed)
    }
}

pub(super) fn signature_id(module: &mut Module, sig: Signature) -> SigId {
    if let Some(i) = module.signatures.iter().position(|s| *s == sig) {
        return SigId(i as u32);
    }
    module.signatures.push(sig);
    SigId(module.signatures.len() as u32 - 1)
}

/// The core path (module, name) of every glue operation [`KeyOp::named`] reads:
/// the core operations a body reaches without a declaration (W5's inventory).
pub const GLUE_OPERATIONS: [(&str, &str); 14] = [
    ("map", "$key_hash"),
    ("map", "$key_place"),
    ("map", "$key_strong"),
    ("map", "$key_class"),
    ("map", "$key_fold"),
    ("map", "$key_equal"),
    ("order", "$compare"),
    ("order", "$lt"),
    ("order", "$le"),
    ("order", "$gt"),
    ("order", "$ge"),
    ("core", "$clone"),
    ("span", "$encode"),
    ("core", "$needs_drop"),
];

impl KeyOp {
    /// The glue operation instance row `key` names, if it is glue: its argument rows
    /// name the operation's type.
    pub fn of(key: &InstanceKey) -> Option<(Self, TypeId)> {
        let op = Self::named(&key.definition)?;
        Some((op, *key.arguments.first()?))
    }
    /// The operation `definition` names,.
    fn named(definition: &DefPath) -> Option<Self> {
        let d = &definition.0;
        if d.package.name != "core" || !d.name.starts_with('$') {
            return None;
        }
        Some(match (d.modules.as_slice(), d.name.as_str()) {
            ([m], "$key_hash") if m == "map" => Self::Hash,
            ([m], "$key_place") if m == "map" => Self::Place,
            ([m], "$key_strong") if m == "map" => Self::Strong,
            ([m], "$key_class") if m == "map" => Self::Class,
            ([m], "$key_fold") if m == "map" => Self::Fold,
            ([m], "$key_equal") if m == "map" => Self::Equal,
            ([m], "$compare") if m == "order" => Self::Order,
            ([m], "$lt") if m == "order" => Self::Ordered(CompareOp::Lt),
            ([m], "$le") if m == "order" => Self::Ordered(CompareOp::Le),
            ([m], "$gt") if m == "order" => Self::Ordered(CompareOp::Gt),
            ([m], "$ge") if m == "order" => Self::Ordered(CompareOp::Ge),
            ([m], "$clone") if m == "core" => Self::Clone,
            ([m], "$encode") if m == "span" => Self::Encode,
            ([m], "$needs_drop") if m == "core" => Self::NeedsDrop,
            _ => return None,
        })
    }
}

/// Whether `definition` is a glue operation: an instance materialised from its
/// arguments' closures alone ([`super::templates::materialize_glue`]), with no
/// published definition.
pub fn is_glue(definition: &DefPath) -> bool {
    KeyOp::named(definition).is_some() || super::codec_glue::is_glue(definition)
}

pub(super) fn scalar_row(module: &Module, ty: TypeId) -> Option<Scalar> {
    // The row's published carriage (FORM #64), never its field structure: a one-field
    // record or tuple of a scalar is carried by address. A variant carried as its word
    // (FORM #78) is no scalar: `Option[char]`'s `None` is 0x110000, above every `Some`.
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

/// These typed recipes expand in the caller and need no intermediate helper body.
pub(super) fn inline_scalar(module: &Module, ty: TypeId, op: KeyOp) -> bool {
    scalar_row(module, ty).is_some_and(|scalar| match op {
        KeyOp::Hash | KeyOp::Place | KeyOp::Strong => scalar == Scalar::U64,
        KeyOp::Equal | KeyOp::Ordered(_) => true,
        _ => false,
    })
}

/// Whether the key operation `key` works on a variant row with a field: its word does
/// not order as its value does.
fn word_with_field(module: &Module, key: &InstanceKey) -> bool {
    key.arguments.first().is_some_and(|row| {
        matches!(&module.types[row.index()].body,
            ShapeBody::Variant(cases) if cases.iter().any(|c| !c.fields.is_empty()))
    })
}

/// Scalar key operations need no generated call after substitution. Predicates
/// retain their typed loads and Compare. A u64 hash keeps its keyed runtime operation.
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
                        "$key_equal" => Some(CompareOp::Eq),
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
                    // A variant carried as its word (FORM #78) is equal exactly when its
                    // words are, and a fieldless one orders by its tag; one holding a field
                    // does not (`Option[char]`'s `None` is 0x110000).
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
    /// The one operation whose body is derived; None derives every one reached.
    only: Option<(TypeId, KeyOp)>,
}
impl Derive<'_> {
    /// The row of `op` at `ty` in `module`, added signature-only when it is missing.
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
        // The body is built at the operation's address signature and sealed to the
        // row's (`KeyOp::sealed`), whatever the row carries now.
        let (place, sealed) = op.sealed(self.module, ty);
        let old = signature_id(self.module, place);
        self.module.functions[row.index()].signature = old;
        let mut c = Code::new(if matches!(op, KeyOp::NeedsDrop | KeyOp::Class) {
            &[]
        } else if matches!(op, KeyOp::Hash | KeyOp::Place | KeyOp::Strong) {
            &[Ty::Ptr]
        } else if op == KeyOp::Fold {
            &[Ty::Ptr, Ty::Ptr]
        } else if op == KeyOp::Encode {
            &[Ty::Ptr, Ty::Ptr, Ty::Scalar(Scalar::U64)]
        } else {
            &[Ty::Ptr, Ty::Ptr]
        });
        if matches!(op, KeyOp::NeedsDrop | KeyOp::Class) {
            let value = if op == KeyOp::Class {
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
        let mut ps = c.params(BlockId(0));
        let raw = ps;
        // A recursive type's predicates and fold walk its component in one body on the
        // glue worklist (FAIL-17); `walk` reads region places itself.
        let walks = matches!(
            op,
            KeyOp::Equal | KeyOp::Order | KeyOp::Fold | KeyOp::Ordered(_)
        ) && !walk::component(self.module, ty).is_empty();
        // A key operation's value parameter is the place of the value as held (FORM
        // #115): a region value's place holds its block pointer, and its fields are in
        // the block (MEM-5). Reading it here, not at the caller, makes a generic body's
        // rigid `T` and a concrete caller pass the same thing.
        if self.module.types[ty.index()].repr == LRepr::Region && !walks {
            let values = match op {
                KeyOp::Fold => 1,
                KeyOp::Equal | KeyOp::Order | KeyOp::Ordered(_) => 2,
                _ => 0,
            };
            for p in ps.iter_mut().take(values) {
                *p = c.read(*p, Ty::Ptr);
            }
        }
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
            self.encode_type(&mut c, ty, all[0], all[1], all[2])?;
            let returns = PoolRange::push(&mut c.body.pools.values, []);
            c.end(Terminator::Return(returns));
            order_instructions(&mut c.body);
            self.module.functions[row.index()].body = Some(c.body);
            self.active.pop();
            return Ok(row);
        }
        let result = match op {
            KeyOp::NeedsDrop | KeyOp::Class => unreachable!("type properties return above"),
            KeyOp::Equal | KeyOp::Order | KeyOp::Fold if walks => self.walk(&mut c, ty, op, raw)?,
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
            KeyOp::Equal => {
                let no = c.block(&[]);
                self.equal_type(&mut c, ty, ps[0], ps[1], no)?;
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
            .map(|&ty| c.value(ty));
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
            return self.order_located(c, &FieldTy::Inline(TypeRef(ty.0)), a, b, different);
        }
        let (a, b) = if super::ordered_codec::is_desc_row(&self.module.types[ty.index()].name) {
            (b, a)
        } else {
            (a, b)
        };
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => {
                for (i, f) in fs.iter().enumerate() {
                    let x = c.field_pointer(self.module, a, ty, None, i as u32);
                    let y = c.field_pointer(self.module, b, ty, None, i as u32);
                    self.order_field(c, &f.ty, x, y, different)?;
                }
            }
            ShapeBody::Variant(cs) => {
                let mut tags = [ValueId(0); 2];
                for (i, p) in [a, b].into_iter().enumerate() {
                    let at = c.address(p, PlaceTy::Declared(ty));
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
                    for (j, f) in case.fields.iter().enumerate() {
                        let x = c.field_pointer(self.module, a, ty, Some(i as u32), j as u32);
                        let y = c.field_pointer(self.module, b, ty, Some(i as u32), j as u32);
                        self.order_field(c, &f.ty, x, y, different)?;
                    }
                    c.jump(done, &[]);
                }
                c.start(done);
            }
        }
        Ok(())
    }
    fn order_located(
        &mut self,
        c: &mut Code,
        target: &FieldTy,
        a: ValueId,
        b: ValueId,
        different: BlockId,
    ) -> Result<(), &'static str> {
        let mut blobs = [ValueId(0); 2];
        let mut ats = [ValueId(0); 2];
        let mut widths = [ValueId(0); 2];
        for (i, p) in [a, b].into_iter().enumerate() {
            blobs[i] = c.read(p, Ty::Ptr);
            let at = c.offset(p, 8);
            ats[i] = c.read(at, Ty::Scalar(Scalar::U64));
            let at = c.offset(blobs[i], 8);
            widths[i] = c.read(at, Ty::Scalar(Scalar::U64));
        }
        self.order_packed(c, target, blobs, ats, widths, different)?;
        Ok(())
    }
    /// All addresses into a blob retain a byte step, so scalar reads are unaligned.
    fn packed_word(c: &mut Code, blob: ValueId, at: ValueId, scalar: Scalar) -> ValueId {
        let steps = PoolRange::push(&mut c.body.pools.steps, [Step::Byte(at)]);
        let address = AddressId(c.body.addresses.len() as u32);
        let ty = Ty::Scalar(scalar);
        c.body.addresses.push(AddressInfo {
            base: AddressBase::Value(blob),
            steps,
            ty: PlaceTy::Value(ty),
        });
        c.inst(Inst::Address {
            address,
            fail: None,
        });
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
        blob: ValueId,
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
    /// Return both cursors after the equal value. A difference leaves immediately.
    fn order_packed(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        mut blobs: [ValueId; 2],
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
                    ps[i] = c.offset_value(blobs[i], ats[i]);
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
                    // A compact niche variant is MEM-10's optional link, never a key.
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
                        // Compact tags use the recipe's ordinal width. The private plain
                        // encoding has a u64 ordinal and pads to its logical stride (#58).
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
        blobs: [ValueId; 2],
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
    fn order_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        a: ValueId,
        b: ValueId,
        different: BlockId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let x = c.read(a, Ty::Scalar(*s));
                let y = c.read(b, Ty::Scalar(*s));
                self.order_scalars(c, x, y, different);
            }
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Order)?;
                let x = c.address(a, PlaceTy::Declared(TypeId(t.0)));
                let y = c.address(b, PlaceTy::Declared(TypeId(t.0)));
                let order = self.call(c, f, &[Arg::Address(x), Arg::Address(y)]);
                self.order_result(c, order, different);
            }
            FieldTy::View(inner) => self.order_field(c, inner, a, b, different)?,
            FieldTy::Locator(target) => self.order_located(c, target, a, b, different)?,
            FieldTy::RegionRef(t) => {
                let x = c.read(a, Ty::Ptr);
                let y = c.read(b, Ty::Ptr);
                self.order_type(c, TypeId(t.0), x, y, different)?;
            }
            FieldTy::Seq(item) if **item == FieldTy::Scalar(Scalar::U8) => {
                let mut args = [ValueId(0); 4];
                for (i, p) in [a, b].into_iter().enumerate() {
                    args[2 * i] = c.read(p, Ty::Ptr);
                    let at = c.offset(p, 8);
                    args[2 * i + 1] = c.read(at, Ty::Scalar(Scalar::U64));
                }
                let order = self.runtime(c, RtOp::CompareBytes, &args).unwrap();
                self.order_result(c, order, different);
            }
            FieldTy::Seq(item) => {
                let mut ps = [ValueId(0); 2];
                let mut ns = [ValueId(0); 2];
                for (i, p) in [a, b].into_iter().enumerate() {
                    ps[i] = c.read(p, Ty::Ptr);
                    let at = c.offset(p, 8);
                    ns[i] = c.read(at, Ty::Scalar(Scalar::U64));
                }
                self.order_sequence(c, item, ps, ns, different)?;
            }
            FieldTy::Array(item, len) => {
                let n = c.constant(*len);
                self.order_sequence(c, item, [a, b], [n, n], different)?;
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let mut x = c.read(a, Ty::Ptr);
                let mut y = c.read(b, Ty::Ptr);
                if !matches!(field, FieldTy::Box(_)) {
                    x = c.offset(x, 8);
                    y = c.offset(y, 8);
                }
                let f = self.function(TypeId(t.0), KeyOp::Order)?;
                let x = c.address(x, PlaceTy::Declared(TypeId(t.0)));
                let y = c.address(y, PlaceTy::Declared(TypeId(t.0)));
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
        data: [ValueId; 2],
        len: [ValueId; 2],
        different: BlockId,
    ) -> Result<(), &'static str> {
        let zero = c.constant(0);
        let head = c.block(&[Ty::Scalar(Scalar::U64)]);
        let check = c.block(&[]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let more = c.compare(CompareOp::Lt, i, len[0]);
        c.branch(more, check, done);
        c.start(check);
        let more = c.compare(CompareOp::Lt, i, len[1]);
        c.branch(more, body, done);
        c.start(body);
        let stride = c.field_size(item);
        let offset = c.mul(i, stride);
        let a = c.offset_value(data[0], offset);
        let b = c.offset_value(data[1], offset);
        self.order_field(c, item, a, b, different)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(done);
        self.order_scalars(c, len[0], len[1], different);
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
            let word = c.scalar_word(place, scalar);
            let runtime = match op {
                KeyOp::Place => RtOp::MapPlaceWord,
                KeyOp::Strong => RtOp::MapStrongWord,
                _ => RtOp::MapHashWord,
            };
            return Ok(self.runtime(c, runtime, &[word]).unwrap());
        }
        if class == Class::Bytes {
            let p = c.field_pointer(self.module, place, ty, None, 0);
            let data = c.read(p, Ty::Ptr);
            let len = c.offset(p, 8);
            let len = c.read(len, Ty::Scalar(Scalar::U64));
            let runtime = match op {
                KeyOp::Place => RtOp::MapPlaceBytes,
                KeyOp::Strong => RtOp::MapStrongBytes,
                _ => RtOp::MapHashBytes,
            };
            return Ok(self.runtime(c, runtime, &[data, len]).unwrap());
        }
        // The composite branch never uses a fast placement word, even in a
        // generic body's signatures-only rows.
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
        let state = c.value(Ty::Ptr);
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
        const NAME: &str = "core@1/map/$hash_state";
        if let Some(i) = self
            .module
            .types
            .iter()
            .position(|shape| shape.name == NAME)
        {
            return Ok(TypeId(i as u32));
        }
        let state = TypeId(self.module.types.len() as u32);
        self.module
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
        hirsel_core_layout::extend(&self.module.types, &mut self.recipes)
            .map_err(|_| "map hash scratch layout is not built")?;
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
                for (i, f) in fs.into_iter().enumerate() {
                    let at = c.field_pointer(self.module, p, ty, None, i as u32);
                    self.fold_field(c, &f.ty, at, state)?;
                }
            }
            ShapeBody::Variant(cs) => {
                let at = c.address(p, PlaceTy::Declared(ty));
                let tag = c.value(Ty::Scalar(Scalar::U32));
                c.inst(Inst::Case {
                    result: tag,
                    address: at,
                });
                let word = c.widen(tag);
                self.runtime(c, RtOp::MapHashAddWord, &[state, word]);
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
                    for (j, f) in case.fields.into_iter().enumerate() {
                        let at = c.field_pointer(self.module, p, ty, Some(i as u32), j as u32);
                        self.fold_field(c, &f.ty, at, state)?;
                    }
                    c.jump(done, &[]);
                }
                c.start(done);
            }
        }
        Ok(())
    }
    fn fold_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        p: ValueId,
        state: ValueId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let word = c.scalar_word(p, *s);
                self.runtime(c, RtOp::MapHashAddWord, &[state, word]);
            }
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Fold)?;
                let at = c.address(p, PlaceTy::Declared(TypeId(t.0)));
                self.emit_call(c, f, &[Arg::Address(at), Arg::Value(state)]);
            }
            FieldTy::Seq(item) if **item == FieldTy::Scalar(Scalar::U8) => {
                let data = c.read(p, Ty::Ptr);
                let at = c.offset(p, 8);
                let len = c.read(at, Ty::Scalar(Scalar::U64));
                self.runtime(c, RtOp::MapHashAddBytes, &[state, data, len]);
            }
            FieldTy::Seq(item) => {
                let data = c.read(p, Ty::Ptr);
                let at = c.offset(p, 8);
                let len = c.read(at, Ty::Scalar(Scalar::U64));
                self.fold_sequence(c, item, data, len, state)?
            }
            FieldTy::Array(item, len) => {
                let len = c.constant(*len);
                self.fold_sequence(c, item, p, len, state)?
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let mut data = c.read(p, Ty::Ptr);
                if !matches!(field, FieldTy::Box(_)) {
                    data = c.offset(data, 8);
                }
                let f = self.function(TypeId(t.0), KeyOp::Fold)?;
                let at = c.address(data, PlaceTy::Declared(TypeId(t.0)));
                self.emit_call(c, f, &[Arg::Address(at), Arg::Value(state)]);
            }
            // The field is the region value's place; its Fold reads the block pointer.
            FieldTy::RegionRef(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Fold)?;
                let at = c.address(p, PlaceTy::Declared(TypeId(t.0)));
                self.emit_call(c, f, &[Arg::Address(at), Arg::Value(state)]);
            }
            FieldTy::View(inner) => self.fold_field(c, inner, p, state)?,
            // A located value hashes its packed encoding's values, as order and
            // equality read them (FORM #63, #65), never the locator.
            FieldTy::Locator(target) => {
                let blob = c.read(p, Ty::Ptr);
                let at = c.offset(p, 8);
                let at = c.read(at, Ty::Scalar(Scalar::U64));
                let w = c.offset(blob, 8);
                let width = c.read(w, Ty::Scalar(Scalar::U64));
                self.fold_packed(c, target, blob, at, width, state)?;
            }
            _ => return Err("hashing this key recipe is not built"),
        }
        Ok(())
    }
    /// Append the packed value at byte `at` of `blob` and return its end cursor.
    fn fold_packed(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        blob: ValueId,
        mut at: ValueId,
        width: ValueId,
        state: ValueId,
    ) -> Result<ValueId, &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                // The word's bits at its width, unsigned, as the unpacked scalar uses them.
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
                let bytes = c.offset_value(blob, at);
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
                // Match List[e], including its Bytes specialization for e = u8.
                // The logical count is a key component. Packed offsets are private.
                if **item == FieldTy::Scalar(Scalar::U8) {
                    let bytes = c.offset_value(blob, at);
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
                    // A compact niche variant is MEM-10's optional link, never a key.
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
        blob: ValueId,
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
        data: ValueId,
        len: ValueId,
        state: ValueId,
    ) -> Result<(), &'static str> {
        self.runtime(c, RtOp::MapHashAddWord, &[state, len]);
        let zero = c.constant(0);
        let head = c.block(&[Ty::Scalar(Scalar::U64)]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let ps = c.params(head);
        let on = c.compare(CompareOp::Lt, ps[0], len);
        c.branch(on, body, done);
        c.start(body);
        let stride = c.field_size(item);
        let offset = c.mul(ps[0], stride);
        let p = c.offset_value(data, offset);
        self.fold_field(c, item, p, state)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, ps[0], one);
        c.jump(head, &[next]);
        c.start(done);
        Ok(())
    }
    /// Write the plain row `ty` at native `p` packed at byte `at` of `blob` (MEM-9:
    /// fields in order, no padding; a variant is its u64 case and then its fields,
    /// zero-filled to its logical stride, FORM #58).
    fn encode_type(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        p: ValueId,
        blob: ValueId,
        at: ValueId,
    ) -> Result<(), &'static str> {
        if matches!(self.recipes[ty.index()].layout, Layout::Compact(_)) {
            return Err("the packed encoding of this span element is not built");
        }
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => {
                let mut off = 0;
                for (i, f) in fs.iter().enumerate() {
                    let x = c.field_pointer(self.module, p, ty, None, i as u32);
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
                    let k = c.constant(i as u64);
                    Self::store_packed(c, blob, at, k, Scalar::U64);
                    let mut off = 8;
                    for (j, f) in case.fields.iter().enumerate() {
                        let x = c.field_pointer(self.module, p, ty, Some(i as u32), j as u32);
                        let k = c.constant(off);
                        let to = c.binary(BinaryOp::Add, at, k);
                        self.encode_field(c, &f.ty, x, blob, to)?;
                        off += hirsel_core_layout::field_size(
                            &self.module.types,
                            &self.recipes,
                            &f.ty,
                        )
                        .2;
                    }
                    // The unused tail belongs to the private encoding: zero it, without
                    // emitting code sized by the tail.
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
        x: ValueId,
        blob: ValueId,
        at: ValueId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) => {
                let v = c.read(x, Ty::Scalar(*s));
                Self::store_packed(c, blob, at, v, *s);
            }
            FieldTy::Inline(t) => self.encode_type(c, TypeId(t.0), x, blob, at)?,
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
                let n = c.field_size(item);
                let n = c.mul(i, n);
                let from = c.offset_value(x, n);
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
    fn store_packed(c: &mut Code, blob: ValueId, at: ValueId, value: ValueId, s: Scalar) {
        let steps = PoolRange::push(&mut c.body.pools.steps, [Step::Byte(at)]);
        let address = AddressId(c.body.addresses.len() as u32);
        c.body.addresses.push(AddressInfo {
            base: AddressBase::Value(blob),
            steps,
            ty: PlaceTy::Value(Ty::Scalar(s)),
        });
        c.inst(Inst::Address {
            address,
            fail: None,
        });
        c.inst(Inst::Store { address, value });
    }
    fn equal_type(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        a: ValueId,
        b: ValueId,
        no: BlockId,
    ) -> Result<(), &'static str> {
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => {
                for (i, f) in fs.into_iter().enumerate() {
                    let x = c.field_pointer(self.module, a, ty, None, i as u32);
                    let y = c.field_pointer(self.module, b, ty, None, i as u32);
                    self.equal_field(c, &f.ty, x, y, no)?;
                }
            }
            ShapeBody::Variant(cs) => {
                let mut tags = vec![];
                for p in [a, b] {
                    let at = c.address(p, PlaceTy::Declared(ty));
                    let tag = c.value(Ty::Scalar(Scalar::U32));
                    c.inst(Inst::Case {
                        result: tag,
                        address: at,
                    });
                    tags.push(tag);
                }
                let on = c.compare(CompareOp::Eq, tags[0], tags[1]);
                c.require(on, no);
                let done = c.block(&[]);
                let mut arms = vec![];
                for (i, _) in cs.iter().enumerate() {
                    let target = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(target, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let arms_range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tags[0],
                    arms: arms_range,
                    otherwise,
                });
                for (i, case) in cs.into_iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    for (j, f) in case.fields.into_iter().enumerate() {
                        let x = c.field_pointer(self.module, a, ty, Some(i as u32), j as u32);
                        let y = c.field_pointer(self.module, b, ty, Some(i as u32), j as u32);
                        self.equal_field(c, &f.ty, x, y, no)?;
                    }
                    c.jump(done, &[]);
                }
                c.start(done);
            }
        }
        Ok(())
    }
    fn equal_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        a: ValueId,
        b: ValueId,
        no: BlockId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Scalar(s) if !matches!(s, Scalar::F32 | Scalar::F64) => {
                let x = c.read(a, Ty::Scalar(*s));
                let y = c.read(b, Ty::Scalar(*s));
                let on = c.compare(CompareOp::Eq, x, y);
                c.require(on, no);
            }
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Equal)?;
                let a = c.address(a, PlaceTy::Declared(TypeId(t.0)));
                let b = c.address(b, PlaceTy::Declared(TypeId(t.0)));
                let on = self.call(c, f, &[Arg::Address(a), Arg::Address(b)]);
                c.require(on, no);
            }
            FieldTy::Seq(item) if **item == FieldTy::Scalar(Scalar::U8) => {
                let mut args = vec![];
                for p in [a, b] {
                    args.push(c.read(p, Ty::Ptr));
                    let at = c.offset(p, 8);
                    args.push(c.read(at, Ty::Scalar(Scalar::U64)));
                }
                let ord = self.runtime(c, RtOp::CompareBytes, &args).unwrap();
                let zero = c.value(Ty::Scalar(Scalar::I8));
                c.inst(Inst::Const {
                    result: zero,
                    bits: 0,
                });
                let on = c.compare(CompareOp::Eq, ord, zero);
                c.require(on, no);
            }
            FieldTy::Seq(item) => {
                let x = c.read(a, Ty::Ptr);
                let y = c.read(b, Ty::Ptr);
                let at = c.offset(a, 8);
                let len = c.read(at, Ty::Scalar(Scalar::U64));
                let at = c.offset(b, 8);
                let other = c.read(at, Ty::Scalar(Scalar::U64));
                let on = c.compare(CompareOp::Eq, len, other);
                c.require(on, no);
                self.equal_sequence(c, item, x, y, len, no)?;
            }
            FieldTy::Array(item, len) => {
                let len = c.constant(*len);
                self.equal_sequence(c, item, a, b, len, no)?;
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let mut x = c.read(a, Ty::Ptr);
                let mut y = c.read(b, Ty::Ptr);
                if !matches!(field, FieldTy::Box(_)) {
                    x = c.offset(x, 8);
                    y = c.offset(y, 8);
                }
                let f = self.function(TypeId(t.0), KeyOp::Equal)?;
                let x = c.address(x, PlaceTy::Declared(TypeId(t.0)));
                let y = c.address(y, PlaceTy::Declared(TypeId(t.0)));
                let on = self.call(c, f, &[Arg::Address(x), Arg::Address(y)]);
                c.require(on, no);
            }
            FieldTy::RegionRef(t) => {
                let x = c.read(a, Ty::Ptr);
                let y = c.read(b, Ty::Ptr);
                self.equal_type(c, TypeId(t.0), x, y, no)?;
            }
            FieldTy::View(inner) => self.equal_field(c, inner, a, b, no)?,
            // Two located values are equal when their packed encodings order equal
            // (FORM #63, #65); the locators' addresses never matter.
            FieldTy::Locator(target) => {
                let different = c.block(&[Ty::Scalar(Scalar::I8)]);
                self.order_located(c, target, a, b, different)?;
                let same = c.block(&[]);
                c.jump(same, &[]);
                c.start(different);
                c.jump(no, &[]);
                c.start(same);
            }
            _ => return Err("comparison of this key recipe is not built"),
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn equal_sequence(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        a: ValueId,
        b: ValueId,
        len: ValueId,
        no: BlockId,
    ) -> Result<(), &'static str> {
        let zero = c.constant(0);
        let head = c.block(&[Ty::Scalar(Scalar::U64)]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let on = c.compare(CompareOp::Lt, i, len);
        c.branch(on, body, done);
        c.start(body);
        let stride = c.field_size(item);
        let offset = c.mul(i, stride);
        let x = c.offset_value(a, offset);
        let y = c.offset_value(b, offset);
        self.equal_field(c, item, x, y, no)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(done);
        Ok(())
    }
}

pub(super) struct Code {
    pub(super) body: Body,
    current: BlockId,
    open: Vec<Inst>,
    /// Where a glue call's failure continues; a walk sets it to cut its worklist.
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
        let id = AddressId(self.body.addresses.len() as u32);
        self.body.addresses.push(AddressInfo {
            base: AddressBase::Value(p),
            steps: PoolRange::EMPTY,
            ty,
        });
        self.inst(Inst::Address {
            address: id,
            fail: None,
        });
        id
    }
    fn field_pointer(
        &mut self,
        module: &Module,
        p: ValueId,
        ty: TypeId,
        case: Option<u32>,
        field: u32,
    ) -> ValueId {
        // A primitive scalar row wraps its value for generic glue. Its single
        // field is the scalar itself, which will follow the scalar ABI.
        if case.is_none() && field == 0 && scalar_row(module, ty).is_some() {
            return p;
        }
        let base = self.address(p, PlaceTy::Declared(ty));
        self.project_field_pointer(base, case, field)
    }
    pub(super) fn project_field_pointer(
        &mut self,
        base: AddressId,
        case: Option<u32>,
        field: u32,
    ) -> ValueId {
        let step = match case {
            None => Step::Field(field),
            Some(case) => Step::CaseField { case, field },
        };
        let steps = PoolRange::push(&mut self.body.pools.steps, [step]);
        let address = AddressId(self.body.addresses.len() as u32);
        self.body.addresses.push(AddressInfo {
            base: AddressBase::Address(base),
            steps,
            ty: PlaceTy::Value(Ty::Scalar(Scalar::U8)),
        });
        self.inst(Inst::Address {
            address,
            fail: None,
        });
        let result = self.value(Ty::Ptr);
        self.inst(Inst::Pointer { result, address });
        result
    }
    pub(super) fn offset_value(&mut self, p: ValueId, offset: ValueId) -> ValueId {
        let steps = PoolRange::push(&mut self.body.pools.steps, [Step::Byte(offset)]);
        let id = AddressId(self.body.addresses.len() as u32);
        self.body.addresses.push(AddressInfo {
            base: AddressBase::Value(p),
            steps,
            ty: PlaceTy::Value(Ty::Scalar(Scalar::U8)),
        });
        self.inst(Inst::Address {
            address: id,
            fail: None,
        });
        let result = self.value(Ty::Ptr);
        self.inst(Inst::Pointer {
            result,
            address: id,
        });
        result
    }
    pub(super) fn offset(&mut self, p: ValueId, offset: u64) -> ValueId {
        if offset == 0 {
            p
        } else {
            let offset = self.constant(offset);
            self.offset_value(p, offset)
        }
    }
    pub(super) fn read_at(&mut self, address: AddressId, ty: Ty) -> ValueId {
        let address = if self.body.addresses[address.index()].ty == PlaceTy::Value(ty) {
            address
        } else {
            let steps = PoolRange::push(&mut self.body.pools.steps, []);
            let at = AddressId(self.body.addresses.len() as u32);
            self.body.addresses.push(AddressInfo {
                base: AddressBase::Address(address),
                steps,
                ty: PlaceTy::Value(ty),
            });
            self.inst(Inst::Address {
                address: at,
                fail: None,
            });
            at
        };
        let result = self.value(ty);
        self.inst(Inst::Read {
            result,
            address,
            mode: ReadMode::Bits,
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
    fn scalar_word(&mut self, p: ValueId, s: Scalar) -> ValueId {
        let mut value = self.read(p, Ty::Scalar(s));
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
        // siphasher 1.0.4 under the all-zero test key over the specified words.
        // Packed widths and index trailers give the same stream as native values.
        // The trailing signed byte also tests cursor advance over the trailer.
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
                    (0, "ptr", "static d0"),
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
                    (0, "ptr", "const 0x0"),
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
                    (0, "ptr", "static d0"),
                    (8, "u64", "const 2"),
                    (16, "u64", "const 0"),
                ],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator text }",
                "static d0 = align 8 hex 050000000000000002000000000000000300616263",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u64 }",
                "static d0 = align 8 hex 12000000000000000200000000000000020007000000000000000900000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u64 }",
                "static d0 = align 8 hex 140000000000000002000000000000000200100007000000000000000900000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u64 }",
                "static d0 = align 8 hex 18000000000000000200000000000000020010000700000000000000090000000000000000000800",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Native\" { a:indexed u64, tail:i8 }",
                "static d0 = align 8 hex 19000000000000000200000000000000020010000700000000000000090000000000000000000800ff",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0x26ae89defe6d5bf4,
            ),
            (
                "type t0 = own \"located\" { at:locator text }",
                "static d0 = align 8 hex 0700000000000000040000000000000003000000616263",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u64 }",
                "static d0 = align 8 hex 140000000000000004000000000000000200000007000000000000000900000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u64 }",
                "static d0 = align 8 hex 18000000000000000400000000000000020000001000000007000000000000000900000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u64 }",
                "static d0 = align 8 hex 200000000000000004000000000000000200000010000000070000000000000009000000000000000000000008000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Native\" { a:indexed u64, tail:i8 }",
                "static d0 = align 8 hex 210000000000000004000000000000000200000010000000070000000000000009000000000000000000000008000000ff",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0x26ae89defe6d5bf4,
            ),
            (
                "type t0 = own \"located\" { at:locator text }",
                "static d0 = align 8 hex 0b0000000000000008000000000000000300000000000000616263",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u64 }",
                "static d0 = align 8 hex 18000000000000000800000000000000020000000000000007000000000000000900000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u64 }",
                "static d0 = align 8 hex 200000000000000008000000000000000200000000000000100000000000000007000000000000000900000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u64 }",
                "static d0 = align 8 hex 30000000000000000800000000000000020000000000000010000000000000000700000000000000090000000000000000000000000000000800000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xd5db90606bcd1ba5,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Native\" { a:indexed u64, tail:i8 }",
                "static d0 = align 8 hex 31000000000000000800000000000000020000000000000010000000000000000700000000000000090000000000000000000000000000000800000000000000ff",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0x26ae89defe6d5bf4,
            ),
            (
                "type t0 = own \"reference\" { at:region_ref t1 }\ntype t1 = region \"Native\" { a:u64, b:u64 }",
                "static d0 = align 8 hex 07000000000000000900000000000000",
                vec![(0, "ptr", "static d0")],
                None,
                0x2a14c8b24e26fd21,
            ),
            (
                "type t0 = own \"located\" { at:locator fixed u8 }",
                "static d0 = align 8 hex 050000000000000002000000000000000300616263",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator seqspan u8 }",
                "static d0 = align 8 hex 0700000000000000020000000000000003000300616263",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator indexed u8 }",
                "static d0 = align 8 hex 0d00000000000000020000000000000003000300616263000001000200",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0xe2e227ca3979c07a,
            ),
            (
                "type t0 = own \"located\" { at:locator t1 }\ntype t1 = compact u16 \"Tag\" | Empty { } | Value { n:u64 }",
                "static d0 = align 8 hex 09000000000000000200000000000000010700000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 16")],
                None,
                0x957b376efb4ab749,
            ),
            // A recursive type hashes in the order its fields are visited, depth first:
            // Link(7, End(5)) is the words 1, 7, 0, 5; Node(Stop(5), 9), whose box comes
            // first, is 1, 0, 5, 9 (the walk resumes the scalar after the box).
            (
                "type t0 = own \"chain\" | End { m:u64 } | Link { n:u64, next:box t0 }",
                "static d0 = align 8 hex 05000000000000000000000000000000",
                vec![(0, "u64", "const 7"), (8, "ptr", "static d0")],
                Some(1),
                0x1b75674e896b8286,
            ),
            (
                "type t0 = own \"head\" | Stop { m:u64 } | Node { next:box t0, n:u64 }",
                "static d0 = align 8 hex 00000000000000000500000000000000",
                vec![(0, "ptr", "static d0"), (8, "u64", "const 9")],
                Some(1),
                0x3937cf5c1e896bd3,
            ),
        ];
        for (types, statics, fields, case, want) in vectors {
            let mut m = text::parse(&format!("core v1\n{types}\n{statics}\n")).unwrap();
            let hash = ensure(&mut m, TypeId(0), KeyOp::Hash).unwrap();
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
            let result = fields.len() * 2;
            let g = m.signatures.len();
            let n = m.instances.len();
            let f = m.functions.len();
            let set = case
                .map(|k| format!("set_case a0, {k}\n"))
                .unwrap_or_default();
            let fixture = format!(
                "{}\nsig g{g} = () -> (u64)\ninst n{n} = app@1/hash/check [] []\nfn f{f} = n{n} g{g} {{\nslot s0 = t0\naddr a0 = s0 : t0\n{addresses}b0:\nlive s0\naddress a0\n{set}{stores}v{result}: u64 = call f{} g{} (&a0)\nreturn v{result}\n}}\n",
                text::print(&m),
                hash.0,
                sig.0
            );
            let m = text::parse(&fixture).unwrap();
            wf::module(&m).unwrap();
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
        // Each name is opaque to the derivation. Only its target recipe determines the walk.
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
        // Private variant stride16, two per array; the first cell is equal Small(-1),
        // and the second is Small(-128) versus Small(127), including zero tails.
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
        // Equal values at other widths and offsets (FORM #65: hash and equality read
        // the compact recipe, never the encoding's bytes or the locator).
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
                let g = m.functions[f.index()].signature.0;
                let n = m.instances.len();
                let row = m.functions.len();
                let sig = m.signatures.len();
                let source = format!(
                    "{}\nsig g{sig} = () -> (i8)\ninst n{n} = app@1/located/check [] []\nfn f{row} = n{n} g{sig} {{\nslot s0=t0\nslot s1=t0\naddr a0=s0:t0\naddr a1=s1:t0\naddr a2=a0 byte v0:ptr\naddr a3=a0 byte v1:u64\naddr a4=a1 byte v0:ptr\naddr a5=a1 byte v1:u64\nb0:\nlive s0\nlive s1\naddress a0\naddress a1\nv0:u64=const 0\nv1:u64=const 8\nv2:u64=const 16\nv3:ptr=static d0\nv4:ptr=static d1\naddress a2\nstore a2,v3\naddress a3\nstore a3,v2\naddress a4\nstore a4,v4\naddress a5\nstore a5,v2\nv5:{result}=call f{} g{g} ({call})\nreturn v5\n}}\n",
                    text::print(&m),
                    f.0
                );
                let source = source.replace("() -> (i8)", &format!("() -> ({result})"));
                let source = if native_reference {
                    source
                        .replace("address a3\nstore a3,v2\n", "")
                        .replace("address a5\nstore a5,v2\n", "")
                } else {
                    source
                };
                let m = text::parse(&source).unwrap();
                wf::module(&m).unwrap();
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
