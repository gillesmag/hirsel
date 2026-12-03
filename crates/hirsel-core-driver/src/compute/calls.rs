//! Provenance of callable SSA values across control-flow edges and direct calls.
use super::*;
use crate::callable_variants::origins::{self, Origins};
use hirsel_core_ir::{Arg, Callee, FuncId, Inst, Module, Terminator, ValueId};
use hirsel_core_ir::{Loan, Param, PlaceTy, ReadMode, Signature};
use hirsel_core_layout::{PhysicalLayout, TypeRef};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Origin {
    Code(ContentHash),
    Null,
    Value(ContentHash, ValueId),
    Parameter(ContentHash, usize),
    PlaceWord(ContentHash, usize, u64),
    ReturnValue(ContentHash, usize),
    DestWord(ContentHash, u64),
    /// A typed entry word. Its constructors are all in the checked image.
    Carrier(Carrier),
    Unknown,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Carrier {
    Descriptor,
    Closure,
}

struct Use {
    instruction: usize,
    value: Origin,
    signature: ContentHash,
    refusal: String,
}

#[derive(Default)]
pub(super) struct Calls {
    inputs: BTreeMap<Origin, BTreeSet<Origin>>,
    entries: BTreeSet<ContentHash>,
    /// A function entered through an address has additional calling edges.
    addressed: BTreeSet<ContentHash>,
    constructors: BTreeMap<(Carrier, ContentHash), BTreeSet<ContentHash>>,
    map_users: BTreeSet<ContentHash>,
    direct: BTreeMap<ContentHash, BTreeSet<ContentHash>>,
    indirect: BTreeMap<ContentHash, Vec<Use>>,
}

impl Calls {
    pub fn entry(&mut self, code: ContentHash) {
        self.entries.insert(code);
        self.addressed.insert(code);
    }

    fn edge(&mut self, destination: Origin, source: Origin) {
        self.inputs.entry(destination).or_default().insert(source);
    }

    pub fn collect(
        &mut self,
        module: &Module,
        chain: &[DefPath],
        physical: PhysicalLayout,
    ) -> Result<(), String> {
        let recipes = physical
            .recipes(&module.types)
            .map_err(|e| format!("compute layout: {e:?}"))?;

        for row in &module.types {
            for hook in [row.finalizer, row.clone].into_iter().flatten() {
                self.entry(module.code_identity(FuncId(hook.0)));
            }
        }
        for (index, fun) in module.functions.iter().enumerate() {
            let Some(body) = &fun.body else { continue };
            let own = module.code_identity(FuncId(index as u32));
            if super::operations::body_uses_map_key(body) {
                self.map_users.insert(own);
            }
            let signature = &module.signatures[fun.signature.index()];
            let mut origins = Origins::for_layout(module, &recipes, signature, body, physical);
            let map_origin = |o: origins::ValueOrigin| match o {
                origins::ValueOrigin::Function(f) => Origin::Code(module.code_identity(f)),
                origins::ValueOrigin::Null => Origin::Null,
                origins::ValueOrigin::Parameter(p, off)
                    if matches!(
                        parameter(signature, p as usize),
                        Some(Param::Address { .. })
                    ) =>
                {
                    Origin::PlaceWord(own, p as usize, off)
                }
                origins::ValueOrigin::Parameter(p, 0) => Origin::Parameter(own, p as usize),
                origins::ValueOrigin::CallResult(f, k) => {
                    Origin::ReturnValue(module.code_identity(f), k)
                }
                origins::ValueOrigin::DestWord(f, off) => {
                    Origin::DestWord(module.code_identity(f), off)
                }
                origins::ValueOrigin::Local(v) => Origin::Value(own, v),
                _ => Origin::Unknown,
            };
            let value = |v| Origin::Value(own, v);
            for (i, &param) in body.blocks[0]
                .params
                .get(&body.pools.values)
                .unwrap()
                .iter()
                .enumerate()
            {
                self.edge(value(param), Origin::Parameter(own, i));
            }
            for edge in &body.edges {
                let destination = body.blocks[edge.target.index()]
                    .params
                    .get(&body.pools.values)
                    .unwrap();
                let args = edge.args.get(&body.pools.values).unwrap();
                for (&param, &arg) in destination.iter().zip(args) {
                    self.edge(value(param), value(arg));
                }
            }
            if let Some(dest_ty) = signature.dest {
                for off in origins::code_words(&module.types, &recipes, TypeRef(dest_ty.0)) {
                    match origins.dest_origins(off) {
                        Some(set) => {
                            for o in set {
                                self.edge(Origin::DestWord(own, off), map_origin(o));
                            }
                        }
                        None => self.edge(Origin::DestWord(own, off), Origin::Unknown),
                    }
                }
            }
            let mut carriers = BTreeMap::new();
            for (i, inst) in body.insts.iter().enumerate() {
                match *inst {
                    Inst::Const { result, bits: 0 } => {
                        self.edge(value(result), Origin::Null);
                    }
                    Inst::FunctionRef { result, function } => {
                        let code = module.code_identity(function);
                        self.addressed.insert(code);
                        let sig = hirsel_core_ir::normal::signature(module, function);
                        self.constructors
                            .entry((Carrier::Closure, sig))
                            .or_default()
                            .insert(code);
                        self.edge(value(result), Origin::Code(code));
                    }
                    Inst::DescriptorRef { function, .. } => {
                        let code = module.code_identity(function);
                        let sig = hirsel_core_ir::normal::signature(module, function);
                        self.addressed.insert(code);
                        self.constructors
                            .entry((Carrier::Descriptor, sig))
                            .or_default()
                            .insert(code);
                        // A plain callable extracted from a descriptor may be lifted into a closure.
                        self.constructors
                            .entry((Carrier::Closure, sig))
                            .or_default()
                            .insert(code);
                    }
                    Inst::Read {
                        result,
                        mode: mode @ (ReadMode::DescriptorCode | ReadMode::ClosureCode),
                        ..
                    } => {
                        let carrier = if mode == ReadMode::DescriptorCode {
                            Carrier::Descriptor
                        } else {
                            Carrier::Closure
                        };
                        carriers.insert(result, carrier);
                        self.edge(value(result), Origin::Carrier(carrier));
                    }
                    Inst::Read { result, .. } => {
                        if let Some(set) = origins.value_origins(result) {
                            for o in set {
                                let mapped = map_origin(o);
                                if mapped != value(result) {
                                    self.edge(value(result), mapped);
                                }
                            }
                        }
                    }
                    Inst::Call { call } => {
                        let call = &body.calls[call.index()];
                        match call.callee {
                            Callee::Direct(target) => {
                                let target = module.code_identity(target);
                                self.direct.entry(own).or_default().insert(target);
                                for (k, &res) in call
                                    .results
                                    .get(&body.pools.values)
                                    .unwrap()
                                    .iter()
                                    .enumerate()
                                {
                                    self.edge(value(res), Origin::ReturnValue(target, k));
                                }
                                for (n, arg) in
                                    call.args.get(&body.pools.args).unwrap().iter().enumerate()
                                {
                                    // Resolve a code word only when the callee receives a
                                    // frozen typed place. Unknown or overlapping writes and
                                    // mutable escapes leave the caller's word unbound.
                                    if let Some(Param::Address {
                                        place: PlaceTy::Declared(t),
                                        loan: Loan::View,
                                    }) = parameter(&module.signatures[call.signature.index()], n)
                                    {
                                        for off in origins::code_words(
                                            &module.types,
                                            &recipes,
                                            TypeRef(t.0),
                                        ) {
                                            match origins.word_origins(*arg, off) {
                                                Some(set) => {
                                                    for o in set {
                                                        self.edge(
                                                            Origin::PlaceWord(target, n, off),
                                                            map_origin(o),
                                                        );
                                                    }
                                                }
                                                None => self.edge(
                                                    Origin::PlaceWord(target, n, off),
                                                    Origin::Unknown,
                                                ),
                                            }
                                        }
                                    }
                                    let input = match *arg {
                                        Arg::Value(v) => value(v),
                                        Arg::Address(_) => Origin::Unknown,
                                    };
                                    self.edge(Origin::Parameter(target, n), input);
                                }
                            }
                            Callee::Indirect(v) => {
                                let path = &module.instances[fun.instance.index()].definition;
                                let chain = chain
                                    .iter()
                                    .chain((chain.last() != Some(path)).then_some(path))
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join(" -> ");
                                let at = body.inst_anchors[i].map_or_else(
                                    || format!("instruction {i}"),
                                    |a| format!("byte {}", a.start),
                                );
                                let input = if let Some(&carrier) = carriers.get(&v) {
                                    Origin::Carrier(carrier)
                                } else {
                                    value(v)
                                };
                                self.indirect.entry(own).or_default().push(Use {
                                    instruction: i,
                                    value: input,
                                    signature: hirsel_core_ir::normal::abi_signature(
                                        module,
                                        &module.signatures[call.signature.index()],
                                    ),
                                    refusal: format!("{chain} at {at}: unresolved indirect call"),
                                });
                            }
                            Callee::PackExport(_) | Callee::Runtime(_) => {}
                        }
                    }
                    _ => {}
                }
            }
            for term in &body.terminators {
                if let Terminator::Return(values) = *term {
                    for (k, &v) in values.get(&body.pools.values).unwrap().iter().enumerate() {
                        self.edge(Origin::ReturnValue(own, k), value(v));
                    }
                }
            }
        }
        Ok(())
    }

    /// Follow executable edges. A codec descriptor retains both directions
    /// for identity, even in a frame that invokes only the decoder.
    pub fn finish(&self) -> io::Result<(Vec<ComputeIndirect>, bool)> {
        let mut pending: Vec<_> = self.entries.iter().copied().collect();
        let mut entered = BTreeSet::new();
        let mut table = Vec::new();
        while let Some(caller) = pending.pop() {
            if !entered.insert(caller) {
                continue;
            }
            pending.extend(self.direct.get(&caller).into_iter().flatten());
            for site in self.indirect.get(&caller).into_iter().flatten() {
                let targets = self.resolve(site)?;
                pending.extend(&targets);
                table.push(ComputeIndirect {
                    caller,
                    instruction: site.instruction,
                    targets,
                });
            }
        }
        table.sort();
        table.dedup();
        Ok((table, !entered.is_disjoint(&self.map_users)))
    }

    /// Every entering SSA edge must close. A loop can carry a known value.
    fn resolve(&self, site: &Use) -> io::Result<BTreeSet<ContentHash>> {
        let refusal = || io::Error::other(site.refusal.clone());
        let mut pending = vec![site.value];
        let mut seen = BTreeSet::new();
        let mut targets = BTreeSet::new();
        let mut closed_leaf = false;
        while let Some(at) = pending.pop() {
            if !seen.insert(at) {
                continue;
            }
            match at {
                Origin::Code(target) => {
                    closed_leaf = true;
                    targets.insert(target);
                }
                Origin::Null => {
                    closed_leaf = true;
                }
                Origin::Carrier(carrier) => {
                    closed_leaf = true;
                    if let Some(group) = self.constructors.get(&(carrier, site.signature)) {
                        targets.extend(group);
                    }
                }
                Origin::Parameter(owner, _) | Origin::PlaceWord(owner, _, _)
                    if self.addressed.contains(&owner) =>
                {
                    return Err(refusal());
                }
                other => pending.extend(self.inputs.get(&other).ok_or_else(refusal)?),
            }
        }
        if !closed_leaf {
            return Err(refusal());
        }
        Ok(targets)
    }
}

fn parameter(signature: &Signature, n: usize) -> Option<&Param> {
    signature
        .params
        .get(n.checked_sub(usize::from(signature.dest.is_some()))?)
}
