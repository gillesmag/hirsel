//! Resolve unit-local tables before copying bodies, as a native linker does.
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::*;
use rustc_hash::FxHashMap as HashMap;
use std::borrow::Cow;

/// One reached instance's emission unit. Generated bodies belong to this unit too.
#[derive(Clone, Copy)]
pub struct Unit<'a> {
    pub identity: &'a Identity,
    pub module: &'a Module,
    pub function: FuncId,
}

/// Native and IR links give code variants their code symbol, and other rows their
/// semantic instance symbol. The caller may memoize the semantic name.
pub fn link_symbol(module: &Module, function: FuncId, semantic: impl FnOnce() -> String) -> String {
    module
        .code_variants
        .get(&function)
        .map_or_else(semantic, |&code| symbol(code))
}

#[derive(Default)]
struct Remap {
    types: Vec<TypeId>,
    fresh_types: Vec<usize>,
    signatures: Vec<SigId>,
    functions: Vec<FuncId>,
    statics: Vec<StaticId>,
    items: Vec<ItemId>,
}
impl Remap {
    fn place(&self, ty: &mut PlaceTy) {
        if let PlaceTy::Declared(t) = ty {
            *t = self.types[t.index()];
        }
    }
    fn signature(&self, signature: &mut Signature) {
        for p in &mut signature.params {
            if let Param::Address { place, .. } = p {
                self.place(place);
            }
        }
        signature.dest = signature.dest.map(|t| self.types[t.index()]);
    }
    fn anchor(&self, anchor: &mut Option<Anchor>) {
        if let Some(a) = anchor {
            a.item = self.items[a.item.index()];
        }
    }
    fn body(&self, body: &mut Body) {
        for ty in &mut body.slots {
            self.place(ty);
        }
        for address in &mut body.addresses {
            self.place(&mut address.ty);
        }
        for block in &mut body.blocks {
            self.anchor(&mut block.anchor);
        }
        for anchor in &mut body.inst_anchors {
            self.anchor(anchor);
        }
        for anchor in body.debug.anchors_mut() {
            anchor.item = self.items[anchor.item.index()];
        }
        for inst in &mut body.insts {
            match inst {
                Inst::LayoutConst { query, .. } => {
                    query.map_types(|t| TypeRef(self.types[t.index()].0));
                }
                Inst::ReadStatic { data, .. } => *data = self.statics[data.index()],
                Inst::FunctionRef { function, .. } => *function = self.functions[function.index()],
                Inst::DescriptorRef {
                    function,
                    identity,
                    spawn,
                    ..
                } => {
                    *function = self.functions[function.index()];
                    *identity = self.statics[identity.index()];
                    if let Some(spawn) = spawn {
                        spawn.x = self.types[spawn.x.index()];
                        spawn.r = self.types[spawn.r.index()];
                    }
                }
                Inst::Drop { ty, .. }
                | Inst::Release { ty, .. }
                | Inst::CompactWidth { ty, .. } => *ty = self.types[ty.index()],
                Inst::Mark { ty, .. } | Inst::Unmark { ty, .. } => self.place(ty),
                Inst::Alloc {
                    kind: AllocKind::Own { edge },
                    ..
                } => {
                    std::sync::Arc::make_mut(edge)
                        .map_refs(&mut |r| TypeRef(self.types[r.index()].0));
                }
                Inst::Alloc {
                    kind: AllocKind::Environment { ty },
                    ..
                } => *ty = TypeRef(self.types[ty.index()].0),
                _ => {}
            }
        }
        for root in &mut body.compact_roots {
            root.ty = self.types[root.ty.index()];
        }
        for call in &mut body.calls {
            call.signature = self.signatures[call.signature.index()];
            match &mut call.callee {
                Callee::Direct(f) => *f = self.functions[f.index()],
                Callee::Runtime(op) => match op {
                    RtOp::Spawn { x, r } | RtOp::SpawnUnit { x, r } => {
                        *x = self.types[x.index()];
                        *r = self.types[r.index()];
                    }
                    RtOp::DataDecode {
                        witness,
                        bytes,
                        output,
                    } => {
                        *witness = self.types[witness.index()];
                        *bytes = self.types[bytes.index()];
                        *output = self.types[output.index()];
                    }
                    RtOp::Join { r } | RtOp::TryJoin { r } => *r = self.types[r.index()],
                    RtOp::LaunchTarget { view } | RtOp::ServingFields { view } => {
                        *view = self.types[view.index()]
                    }
                    RtOp::ByteCapacity { carrier } => *carrier = self.types[carrier.index()],
                    RtOp::ChannelNew { item }
                    | RtOp::HeldNew { item }
                    | RtOp::HeldTake { item }
                    | RtOp::ResourceOrigin { item }
                    | RtOp::ConnNew { item }
                    | RtOp::ConnSend { item }
                    | RtOp::ConnTrySend { item }
                    | RtOp::ConnReceive { item }
                    | RtOp::ConnTryReceive { item }
                    | RtOp::ConnReceiveUntil { item }
                    | RtOp::Send { item }
                    | RtOp::TrySend { item }
                    | RtOp::Receive { item }
                    | RtOp::ReceiveUntil { item }
                    | RtOp::TryReceive { item }
                    | RtOp::LatestNew { item }
                    | RtOp::SharedNew { item }
                    | RtOp::SharedRelease { item } => {
                        *item = self.types[item.index()];
                    }
                    _ => {
                        op.map_binding_types(|ty| self.types[ty.index()]);
                    }
                },
                Callee::Indirect(_) | Callee::PackExport(_) => {}
            }
        }
    }
}

/// Join the same units native engines emit. Signature-only rows resolve by code
/// symbol; conflicting definitions of one symbol are a link error. Body-local
/// values, blocks, slots, addresses and pool ranges retain their numbering.
pub fn join(units: &[Unit<'_>], entry: &Identity) -> Result<(Module, FuncId), String> {
    join_units(
        units
            .iter()
            .map(|unit| (unit.identity, Cow::Borrowed(unit.module), unit.function))
            .collect(),
        entry,
    )
}

/// Join units whose owned bodies can be remapped in place.
pub fn join_units(
    units: Vec<(&Identity, Cow<'_, Module>, FuncId)>,
    entry: &Identity,
) -> Result<(Module, FuncId), String> {
    let mut join = Join::new(entry);
    for (identity, module, function) in units {
        join.add(identity, module, function)?;
    }
    join.finish()
}

/// The rows of one joined table by a hash of their content. The joined module
/// holds the only copy of each row, so a unit can go once it is added.
#[derive(Default)]
struct Rows(HashMap<u64, Vec<u32>>);
impl Rows {
    /// The row equal to `key` (`same` reads a row of the joined table), or the
    /// one `append` adds.
    fn intern(
        &mut self,
        key: &impl std::hash::Hash,
        same: impl Fn(u32) -> bool,
        append: impl FnOnce() -> u32,
    ) -> u32 {
        use std::hash::BuildHasher;
        let rows = self
            .0
            .entry(rustc_hash::FxBuildHasher.hash_one(key))
            .or_default();
        if let Some(&row) = rows.iter().find(|&&row| same(row)) {
            return row;
        }
        let row = append();
        rows.push(row);
        row
    }
}

/// A join in progress. Each added unit resolves its tables against the rows
/// joined so far and gives up its bodies, and nothing of it is kept: a caller
/// that makes its units one at a time holds one unit beside the joined module.
pub struct Join<'e> {
    entry: &'e Identity,
    out: Module,
    closed_shapes: HashMap<Row, ContentHash>,
    type_closures: HashMap<ContentHash, TypeRef>,
    signatures: HashMap<Signature, SigId>,
    instances: HashMap<InstanceKey, InstanceId>,
    functions: HashMap<ContentHash, FuncId>,
    instance_digests: Vec<Option<ContentHash>>,
    type_digests: Vec<ContentHash>,
    statics: Rows,
    aggregates: Rows,
    computed: Rows,
    items: Rows,
    root: Option<FuncId>,
}

impl<'e> Join<'e> {
    pub fn new(entry: &'e Identity) -> Self {
        Self {
            entry,
            out: Module::default(),
            closed_shapes: HashMap::default(),
            type_closures: HashMap::default(),
            signatures: HashMap::default(),
            instances: HashMap::default(),
            functions: HashMap::default(),
            instance_digests: Vec::new(),
            type_digests: Vec::new(),
            statics: Rows::default(),
            aggregates: Rows::default(),
            computed: Rows::default(),
            items: Rows::default(),
            root: None,
        }
    }

    /// Add the unit `identity` roots at `root_function`.
    pub fn add(
        &mut self,
        identity: &Identity,
        mut module: Cow<'_, Module>,
        root_function: FuncId,
    ) -> Result<(), String> {
        let out = &mut self.out;
        let mut map = Remap::default();
        for (i, shape) in module.types.iter().enumerate() {
            // Without row references or hooks, the shape alone determines
            // its closure digest across all units of this join.
            let numbered = shape.numbered();
            let closure = || module.closure(TypeId(i as u32)).hash;
            let digest = if numbered {
                closure()
            } else if let Some(&digest) = self.closed_shapes.get(shape) {
                digest
            } else {
                let digest = closure();
                self.closed_shapes.insert(Row::clone(shape), digest);
                digest
            };
            let (row, fresh) = intern_shape(
                &mut out.types,
                &mut self.type_closures,
                digest,
                Row::clone(shape),
            );
            map.types.push(TypeId(row.0));
            if fresh {
                self.type_digests.push(digest);
                if numbered {
                    map.fresh_types.push(i);
                }
            }
        }
        for signature in &module.signatures {
            let mut signature = signature.clone();
            map.signature(&mut signature);
            let id = *self
                .signatures
                .entry(signature)
                .or_insert_with_key(|signature| {
                    let id = SigId(out.signatures.len() as u32);
                    out.signatures.push(signature.clone());
                    id
                });
            map.signatures.push(id);
        }
        let instance_ids: Vec<_> = module
            .instances
            .iter()
            .map(|key| {
                let mut key = key.clone();
                key.arguments
                    .iter_mut()
                    .for_each(|t| *t = map.types[t.index()]);
                *self.instances.entry(key).or_insert_with_key(|key| {
                    let id = InstanceId(out.instances.len() as u32);
                    out.instances.push(key.clone());
                    self.instance_digests.push(None);
                    id
                })
            })
            .collect();
        for (i, function) in module.functions.iter().enumerate() {
            let f = FuncId(i as u32);
            let instance = instance_ids[function.instance.index()];
            let digest = module.code_variants.get(&f).copied().unwrap_or_else(|| {
                if f == root_function {
                    identity.digest()
                } else {
                    *self.instance_digests[instance.index()].get_or_insert_with(|| {
                        let key = &out.instances[instance.index()];
                        Identity {
                            definition: key.definition.clone(),
                            dictionaries: key.dictionaries.clone(),
                            closures: key
                                .arguments
                                .iter()
                                .map(|t| self.type_digests[t.index()])
                                .collect(),
                        }
                        .digest()
                    })
                }
            });
            let id = *self.functions.entry(digest).or_insert_with(|| {
                let id = FuncId(out.functions.len() as u32);
                out.functions.push(Function {
                    versioned: function.versioned,
                    cold: function.cold,
                    pack_export: function.pack_export,
                    instance,
                    signature: map.signatures[function.signature.index()],
                    body: None,
                });
                if let Some(&code) = module.code_variants.get(&f) {
                    out.code_variants.insert(id, code);
                }
                id
            });
            map.functions.push(id);
        }
        for data in &module.statics {
            let statics = std::cell::RefCell::new(&mut out.statics);
            let append = |data| {
                let mut statics = statics.borrow_mut();
                statics.push(data);
                statics.len() as u32 - 1
            };
            let id = match data {
                Static::Bytes { align, bytes } => {
                    let id = self.statics.intern(
                        bytes,
                        |row| {
                            statics.borrow()[row as usize].literal_bytes() == Some(bytes.as_slice())
                        },
                        || append(data.clone()),
                    );
                    if let Static::Bytes { align: held, .. } =
                        &mut statics.borrow_mut()[id as usize]
                    {
                        *held = (*held).max(*align);
                    }
                    id
                }
                Static::Aggregate { ty, value } => {
                    let joined = Static::Aggregate {
                        ty: map.types[ty.index()],
                        value: value.clone(),
                    };
                    self.aggregates.intern(
                        &joined,
                        |row| statics.borrow()[row as usize] == joined,
                        || append(joined.clone()),
                    )
                }
                // One slot per constant: every reader binds the same value.
                Static::Computed { ty, constant } => self.computed.intern(
                    constant,
                    |row| match &statics.borrow()[row as usize] {
                        Static::Computed { constant: held, .. } => held == constant,
                        _ => false,
                    },
                    || {
                        let mut ty = ty.clone();
                        ty.map_refs(&mut |r| TypeRef(map.types[r.index()].0));
                        append(Static::Computed {
                            ty,
                            constant: constant.clone(),
                        })
                    },
                ),
            };
            map.statics.push(StaticId(id));
        }
        for item in &module.items {
            let items = std::cell::RefCell::new(&mut out.items);
            let id = self.items.intern(
                item,
                |row| items.borrow()[row as usize] == *item,
                || {
                    let mut items = items.borrow_mut();
                    items.push(item.clone());
                    items.len() as u32 - 1
                },
            );
            map.items.push(ItemId(id));
        }
        if identity == self.entry {
            self.root = Some(map.functions[root_function.index()]);
        }
        for &i in &map.fresh_types {
            let mut shape = Shape::clone(&module.types[i]);
            shape.map_refs(&mut |r| TypeRef(map.types[r.index()].0));
            for hook in [
                &mut shape.finalizer,
                &mut shape.clone,
                &mut shape.codec,
                &mut shape.key_codec,
            ] {
                *hook = hook.map(|f| FuncRef(map.functions[f.0 as usize].0));
            }
            out.types[map.types[i].index()] = Row::new(shape);
        }
        for i in 0..module.functions.len() {
            let body = match &mut module {
                Cow::Borrowed(module) => module.functions[i].body.clone(),
                Cow::Owned(module) => module.functions[i].body.take(),
            };
            let Some(mut body) = body else { continue };
            let function = &module.functions[i];
            map.body(&mut body);
            let row = &mut out.functions[map.functions[i].index()];
            if let Some(prior) = &row.body {
                if *prior != body || row.signature != map.signatures[function.signature.index()] {
                    return Err(format!(
                        "conflicting code identity for {}",
                        module.render_instance(function.instance)
                    ));
                }
            } else {
                row.signature = map.signatures[function.signature.index()];
                row.versioned = function.versioned;
                row.body = Some(body);
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Result<(Module, FuncId), String> {
        Ok((self.out, self.root.ok_or("entry has no reached unit")?))
    }
}
