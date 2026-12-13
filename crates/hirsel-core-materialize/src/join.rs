use hirsel_core_ids::ContentHash;
use hirsel_core_ir::*;
use rustc_hash::FxHashMap as HashMap;
use std::borrow::Cow;

mod sweep;
use sweep::Named;

#[derive(Clone, Copy)]
pub struct Unit<'a> {
    pub identity: &'a Identity,
    pub module: &'a Module,
    pub function: FuncId,
}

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
    pointees: Vec<PtId>,
    functions: Vec<FuncId>,
    statics: Vec<StaticId>,
    items: Vec<ItemId>,
    named: Option<Named>,
}
impl renumber::Renumber for Remap {
    fn ty(&mut self, ty: TypeId) -> TypeId {
        self.types[ty.index()]
    }
    fn signature(&mut self, signature: SigId) -> SigId {
        let id = self.signatures[signature.index()];
        self.named.as_mut().map_or(id, |named| named.signature(id))
    }
    fn pointee(&mut self, pointee: PtId) -> PtId {
        let id = self.pointees[pointee.index()];
        self.named.as_mut().map_or(id, |named| named.pointee(id))
    }
    fn function(&mut self, function: FuncId) -> FuncId {
        self.functions[function.index()]
    }
    fn data(&mut self, data: StaticId) -> StaticId {
        let id = self.statics[data.index()];
        self.named.as_mut().map_or(id, |named| named.data(id))
    }
    fn item(&mut self, item: ItemId) -> ItemId {
        self.items[item.index()]
    }
}

pub fn join(units: &[Unit<'_>], entry: &Identity) -> Result<(Module, FuncId), String> {
    join_units(
        units
            .iter()
            .map(|unit| (unit.identity, Cow::Borrowed(unit.module), unit.function))
            .collect(),
        entry,
    )
}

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

#[derive(Default)]
struct Rows(HashMap<u64, Vec<u32>>);
impl Rows {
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

/// Precomputed per-unit hashes so preparation can run independently of link order.
pub struct PreparedUnit<'a> {
    identity: &'a Identity,
    module: Cow<'a, Module>,
    root_function: FuncId,
    abi: Vec<ContentHash>,
    symbols: Vec<ContentHash>,
}

impl<'a> PreparedUnit<'a> {
    pub fn new(
        identity: &'a Identity,
        module: Cow<'a, Module>,
        root_function: FuncId,
        cache: &mut normal::AbiClosureCache,
    ) -> Self {
        let abi = cache.hashes(&module);
        let mut symbols = Vec::with_capacity(module.functions.len());
        let mut unit_closures = vec![[None::<ContentHash>; 4]; module.types.len()];
        for (i, function) in module.functions.iter().enumerate() {
            let f = FuncId(i as u32);
            let digest = module.code_variants.get(&f).copied().unwrap_or_else(|| {
                if f == root_function {
                    identity.digest()
                } else {
                    let key = &module.instances[function.instance.index()];
                    Identity {
                        definition: key.definition.clone(),
                        dictionaries: key.dictionaries.clone(),
                        closures: key
                            .arguments
                            .iter()
                            .enumerate()
                            .map(|(arg_idx, &t)| {
                                let kind = module.instance_arg_closure_kind(key, arg_idx);
                                if kind == ClosureKind::Abi {
                                    return abi[t.index()];
                                }
                                *unit_closures[t.index()][kind.index()]
                                    .get_or_insert_with(|| module.closure_hash(t, kind))
                            })
                            .collect(),
                    }
                    .digest()
                }
            });
            symbols.push(digest);
        }
        Self {
            identity,
            module,
            root_function,
            abi,
            symbols,
        }
    }
}

pub struct Join<'e> {
    entry: &'e Identity,
    out: Module,
    abi: normal::AbiClosureCache,
    type_closures: HashMap<ContentHash, TypeRef>,
    signatures: HashMap<Signature, SigId>,
    pointees: HashMap<Pointee, PtId>,
    instances: HashMap<InstanceKey, InstanceId>,
    functions: HashMap<ContentHash, FuncId>,
    statics: Rows,
    aggregates: Rows,
    computed: Rows,
    items: Rows,
    named: Named,
    root: Option<FuncId>,
}

impl<'e> Join<'e> {
    pub fn new(entry: &'e Identity) -> Self {
        Self {
            entry,
            out: Module::default(),
            abi: normal::AbiClosureCache::default(),
            type_closures: HashMap::default(),
            signatures: HashMap::default(),
            pointees: HashMap::default(),
            instances: HashMap::default(),
            functions: HashMap::default(),
            statics: Rows::default(),
            aggregates: Rows::default(),
            computed: Rows::default(),
            items: Rows::default(),
            named: Named::default(),
            root: None,
        }
    }

    pub fn add(
        &mut self,
        identity: &Identity,
        module: Cow<'_, Module>,
        root_function: FuncId,
    ) -> Result<(), String> {
        let unit = PreparedUnit::new(identity, module, root_function, &mut self.abi);
        self.add_prepared(unit)
    }

    pub fn add_prepared(&mut self, unit: PreparedUnit<'_>) -> Result<(), String> {
        let PreparedUnit {
            identity,
            mut module,
            root_function,
            abi,
            symbols,
        } = unit;
        let out = &mut self.out;
        let mut map = Remap::default();
        let mut merge_hooks = Vec::new();
        for (i, shape) in module.types.iter().enumerate() {
            let digest = abi[i];
            let (row, fresh) = intern_shape(
                &mut out.types,
                &mut self.type_closures,
                digest,
                Row::clone(shape),
            );
            map.types.push(TypeId(row.0));
            if fresh {
                if shape.numbered() {
                    map.fresh_types.push(i);
                }
            } else if (shape.codec.is_some() && out.types[row.index()].codec.is_none())
                || (shape.key_codec.is_some() && out.types[row.index()].key_codec.is_none())
            {
                merge_hooks.push((i, TypeId(row.0)));
            }
        }
        let mut fresh_computed = Vec::new();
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
                        let id = append(Static::Computed {
                            ty: ty.clone(),
                            constant: constant.clone(),
                        });
                        fresh_computed.push(StaticId(id));
                        id
                    },
                ),
            };
            map.statics.push(StaticId(id));
        }
        {
            struct ResolveCtx<'a> {
                src: &'a Module,
                types: &'a [TypeId],
                statics: &'a [StaticId],
                out_sigs: &'a mut Vec<Signature>,
                out_pts: &'a mut Vec<Pointee>,
                sig_table: &'a mut HashMap<Signature, SigId>,
                pt_table: &'a mut HashMap<Pointee, PtId>,
                sig_memo: &'a mut [Option<SigId>],
                pt_memo: &'a mut [Option<PtId>],
            }
            impl ResolveCtx<'_> {
                fn resolve_sig(&mut self, i: usize) -> SigId {
                    if let Some(id) = self.sig_memo[i] {
                        return id;
                    }
                    let mut pts = Vec::new();
                    let s = &self.src.signatures[i];
                    for p in &s.params {
                        if let Param::Own(pt)
                        | Param::Borrow { pt, .. }
                        | Param::Address {
                            place: PlaceTy::Value(Ty::Ptr(pt)),
                            ..
                        } = *p
                        {
                            pts.push(pt);
                        }
                    }
                    for &r in &s.results {
                        if let Result_::Own(pt) | Result_::Borrow(pt) = r {
                            pts.push(pt);
                        }
                    }
                    for pt in pts {
                        self.resolve_pt(pt.index());
                    }
                    let mut sig = self.src.signatures[i].clone();
                    for p in &mut sig.params {
                        match p {
                            Param::Own(pt) | Param::Borrow { pt, .. } => {
                                *pt = self.pt_memo[pt.index()].unwrap()
                            }
                            Param::Address {
                                place: PlaceTy::Declared(t),
                                ..
                            } => *t = self.types[t.index()],
                            Param::Address {
                                place: PlaceTy::Value(Ty::Ptr(pt)),
                                ..
                            } => *pt = self.pt_memo[pt.index()].unwrap(),
                            _ => {}
                        }
                    }
                    for r in &mut sig.results {
                        if let Result_::Own(pt) | Result_::Borrow(pt) = r {
                            *pt = self.pt_memo[pt.index()].unwrap();
                        }
                    }
                    sig.dest = sig.dest.map(|t| self.types[t.index()]);
                    let id = *self.sig_table.entry(sig).or_insert_with_key(|sig| {
                        let id = SigId(self.out_sigs.len() as u32);
                        self.out_sigs.push(sig.clone());
                        id
                    });
                    self.sig_memo[i] = Some(id);
                    id
                }
                fn resolve_pt(&mut self, i: usize) -> PtId {
                    if let Some(id) = self.pt_memo[i] {
                        return id;
                    }
                    struct Collect {
                        sigs: Vec<usize>,
                        pts: Vec<usize>,
                    }
                    impl hirsel_core_layout::RefVisit for Collect {
                        fn ty(&mut self, _: TypeRef) {}
                        fn sig(&mut self, s: hirsel_core_layout::SigRef) {
                            self.sigs.push(s.index());
                        }
                        fn pointee(&mut self, p: PtId) {
                            self.pts.push(p.index());
                        }
                    }
                    let mut deps = Collect {
                        sigs: Vec::new(),
                        pts: Vec::new(),
                    };
                    self.src.pointees[i].for_each_ref(&mut deps);
                    for s in deps.sigs {
                        self.resolve_sig(s);
                    }
                    for p in deps.pts {
                        self.resolve_pt(p);
                    }
                    let mut pt = self.src.pointees[i].clone();
                    match &mut pt {
                        Pointee::Static(d) => *d = self.statics[d.index()],
                        other => {
                            struct MapPt<'a> {
                                types: &'a [TypeId],
                                sigs: &'a [Option<SigId>],
                                pts: &'a [Option<PtId>],
                            }
                            impl hirsel_core_layout::RefMap for MapPt<'_> {
                                fn ty(&mut self, r: TypeRef) -> TypeRef {
                                    TypeRef(self.types[r.index()].0)
                                }
                                fn sig(
                                    &mut self,
                                    s: hirsel_core_layout::SigRef,
                                ) -> hirsel_core_layout::SigRef {
                                    hirsel_core_layout::SigRef(self.sigs[s.index()].unwrap().0)
                                }
                                fn pointee(&mut self, p: PtId) -> PtId {
                                    self.pts[p.index()].unwrap()
                                }
                            }
                            other.map_refs(&mut MapPt {
                                types: self.types,
                                sigs: self.sig_memo,
                                pts: self.pt_memo,
                            });
                        }
                    }
                    let id = *self.pt_table.entry(pt).or_insert_with_key(|pt| {
                        let id = hirsel_core_layout::PtRef(self.out_pts.len() as u32);
                        self.out_pts.push(pt.clone());
                        id
                    });
                    self.pt_memo[i] = Some(id);
                    id
                }
            }
            let mut sig_memo = vec![None; module.signatures.len()];
            let mut pt_memo = vec![None; module.pointees.len()];
            let mut ctx = ResolveCtx {
                src: &module,
                types: &map.types,
                statics: &map.statics,
                out_sigs: &mut out.signatures,
                out_pts: &mut out.pointees,
                sig_table: &mut self.signatures,
                pt_table: &mut self.pointees,
                sig_memo: &mut sig_memo,
                pt_memo: &mut pt_memo,
            };
            for i in 0..module.signatures.len() {
                ctx.resolve_sig(i);
            }
            for i in 0..module.pointees.len() {
                ctx.resolve_pt(i);
            }
            map.signatures = sig_memo.into_iter().map(Option::unwrap).collect();
            map.pointees = pt_memo.into_iter().map(Option::unwrap).collect();
        }
        for id in fresh_computed {
            if let Static::Computed { ty, .. } = &mut out.statics[id.index()] {
                struct ComputedRemap<'a>(&'a Remap);
                impl hirsel_core_layout::RefMap for ComputedRemap<'_> {
                    fn ty(&mut self, r: TypeRef) -> TypeRef {
                        TypeRef(self.0.types[r.index()].0)
                    }
                    fn sig(&mut self, s: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
                        hirsel_core_layout::SigRef(self.0.signatures[s.index()].0)
                    }
                    fn pointee(&mut self, p: PtId) -> PtId {
                        self.0.pointees[p.index()]
                    }
                }
                ty.map_refs(&mut ComputedRemap(&map));
            }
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
                    id
                })
            })
            .collect();
        for (i, (function, digest)) in module.functions.iter().zip(symbols).enumerate() {
            let f = FuncId(i as u32);
            let instance = instance_ids[function.instance.index()];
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
        for i in std::mem::take(&mut map.fresh_types) {
            let mut shape = Shape::clone(&module.types[i]);
            renumber::shape(&mut map, &mut shape);
            out.types[map.types[i].index()] = Row::new(shape);
        }
        for (i, target) in merge_hooks {
            let src = &module.types[i];
            let need_codec = src.codec.is_some() && out.types[target.index()].codec.is_none();
            let need_key = src.key_codec.is_some() && out.types[target.index()].key_codec.is_none();
            if need_codec || need_key {
                let dst = std::sync::Arc::make_mut(&mut out.types[target.index()]);
                if need_codec {
                    dst.codec = src.codec.map(|f| FuncRef(map.functions[f.0 as usize].0));
                }
                if need_key {
                    dst.key_codec = src
                        .key_codec
                        .map(|f| FuncRef(map.functions[f.0 as usize].0));
                }
            }
        }
        self.named.grow(out);
        map.named = Some(std::mem::take(&mut self.named));
        for i in 0..module.functions.len() {
            let body = match &mut module {
                Cow::Borrowed(module) => module.functions[i].body.clone(),
                Cow::Owned(module) => module.functions[i].body.take(),
            };
            let Some(mut body) = body else { continue };
            let function = &module.functions[i];
            if let Some(revision) = module.descriptor_revisions.get(&FuncId(i as u32)) {
                out.descriptor_revisions
                    .insert(map.functions[i], revision.clone());
            }
            renumber::body(&mut map, &mut body);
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
        self.named = map
            .named
            .take()
            .expect("the body copy holds the named rows");
        Ok(())
    }

    pub fn finish(mut self) -> Result<(Module, FuncId), String> {
        let root = self.root.ok_or("entry has no reached unit")?;
        sweep::keep_named(&mut self.out, self.named);
        self.out.intern();
        Ok((self.out, root))
    }
}
