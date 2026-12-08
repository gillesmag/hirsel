//! Callable provenance over SSA values, typed places and executable call edges.
use super::*;
use crate::callable_variants::origins::{self, Origins, ValueOrigin};
use hirsel_core_ir::{CallId, Callee, FuncId, Inst, Loan, Module, Param, PlaceTy};
use hirsel_core_ir::{ReadMode, Signature, SlotId, Terminator, Ty, ValueId};
use hirsel_core_layout::{PhysicalLayout, TypeRef};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Origin {
    Code(ContentHash),
    Null,
    Absent,
    Value(ContentHash, ValueId),
    Entry(ContentHash, Input),
    Return(ContentHash, Output),
    CallResult(ContentHash, CallId, Output),
    Carrier(Carrier),
    Contents(Slot),
    ParamContents(ContentHash, usize),
    Place(Slot, u64),
    ParamPlace(ContentHash, usize, u64),
    Cell(Slot, u64),
    MutCell(ContentHash, usize, u64),
    Load(ContentHash, ValueId, u64),
    Unknown,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Slot(ContentHash, SlotId);

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Input {
    Value(usize),
    Address(usize),
    Word(usize, u64),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Output {
    Value(usize),
    Word(u64),
    MutWord(usize, u64),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Carrier {
    Descriptor,
    Closure,
}

struct Indirect {
    instruction: usize,
    value: Origin,
    signature: ContentHash,
    refusal: String,
    environment: Option<usize>,
    carrier: Option<Carrier>,
}

enum Target {
    Direct(ContentHash),
    Indirect(Indirect),
}

struct Call {
    id: CallId,
    target: Target,
    args: Vec<(Input, Origin)>,
    outputs: Vec<Output>,
}

type Edges = BTreeMap<Origin, BTreeSet<Origin>>;

impl Call {
    fn connect(
        &self,
        inputs: &mut Edges,
        caller: ContentHash,
        callee: ContentHash,
        environments: &BTreeMap<ContentHash, BTreeSet<Origin>>,
    ) {
        for &(arg, origin) in &self.args {
            let at = inputs.entry(Origin::Entry(callee, arg)).or_default();
            if let Target::Indirect(site) = &self.target
                && let Input::Value(n) = arg
                && site.environment == Some(n)
                && let Some(sources) = environments.get(&callee)
                && !sources.contains(&Origin::Unknown)
            {
                at.extend(sources);
            } else {
                at.insert(origin);
            }
        }
        for &output in &self.outputs {
            inputs
                .entry(Origin::CallResult(caller, self.id, output))
                .or_default()
                .insert(Origin::Return(callee, output));
        }
    }
}

#[derive(Default)]
pub(super) struct Calls {
    inputs: Edges,
    /// Export entries and layout hooks can execute without a checked call site.
    entries: BTreeSet<ContentHash>,
    constructors: BTreeMap<(Carrier, ContentHash), BTreeSet<ContentHash>>,
    carriers: BTreeMap<Origin, Carrier>,
    guarded_reads: BTreeSet<Origin>,
    environments: BTreeMap<ContentHash, BTreeSet<Origin>>,
    map_users: BTreeSet<ContentHash>,
    calls: BTreeMap<ContentHash, Vec<Call>>,
    effects: BTreeMap<ContentHash, BTreeSet<Origin>>,
    contents: BTreeMap<Slot, BTreeSet<Origin>>,
}

impl Calls {
    pub fn entry(&mut self, code: ContentHash) {
        self.entries.insert(code);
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
        let words = |t: hirsel_core_ir::TypeId| {
            origins::call_words(physical, &module.types, &recipes, TypeRef(t.0))
        };
        for (index, fun) in module.functions.iter().enumerate() {
            let Some(body) = &fun.body else { continue };
            let own = module.code_identity(FuncId(index as u32));
            if super::operations::body_uses_map_key(body) {
                self.map_users.insert(own);
            }
            let signature = &module.signatures[fun.signature.index()];
            let origins = Origins::for_compute(module, &recipes, signature, body, physical);
            let value = |v| Origin::Value(own, v);
            let map_origin = |o: ValueOrigin| match o {
                ValueOrigin::Function(f) => Origin::Code(module.code_identity(f)),
                ValueOrigin::Null => Origin::Null,
                ValueOrigin::Absent => Origin::Absent,
                ValueOrigin::Parameter(p, off)
                    if matches!(
                        parameter(signature, p as usize),
                        Some(Param::Address { .. })
                    ) =>
                {
                    Origin::Entry(own, Input::Word(p as usize, off))
                }
                ValueOrigin::Parameter(p, 0) => Origin::Entry(own, Input::Value(p as usize)),
                ValueOrigin::MutParam(p, off) => Origin::MutCell(own, p as usize, off),
                ValueOrigin::CallResult(call, k) => Origin::CallResult(own, call, Output::Value(k)),
                ValueOrigin::DestWord(call, off) => {
                    Origin::CallResult(own, call, Output::Word(off))
                }
                ValueOrigin::MutOut(call, arg, off) => {
                    Origin::CallResult(own, call, Output::MutWord(arg, off))
                }
                ValueOrigin::Local(v) => value(v),
                ValueOrigin::Place(slot, off) => Origin::Place(Slot(own, slot), off),
                ValueOrigin::Cell(slot, off) => Origin::Cell(Slot(own, slot), off),
                ValueOrigin::Load(v, off) => Origin::Load(own, v, off),
                ValueOrigin::Contents(slot) => Origin::Contents(Slot(own, slot)),
                ValueOrigin::AddressParameter(p, 0) => {
                    Origin::Entry(own, Input::Address(p as usize))
                }
                ValueOrigin::AddressParameter(p, off) => Origin::ParamPlace(own, p as usize, off),
                ValueOrigin::ReadAddressParameter(p) => Origin::ParamContents(own, p as usize),
                _ => Origin::Unknown,
            };
            for (i, &param) in body.blocks[0]
                .params
                .get(&body.pools.values)
                .unwrap()
                .iter()
                .enumerate()
            {
                match parameter(signature, i) {
                    Some(Param::Value(Ty::Ptr(_))) => {
                        self.edge(value(param), Origin::Entry(own, Input::Value(i)));
                    }
                    Some(Param::Address {
                        loan: Loan::View | Loan::Take,
                        ..
                    }) => {
                        self.edge(value(param), Origin::Entry(own, Input::Address(i)));
                    }
                    Some(Param::Address {
                        place,
                        loan: Loan::Mut,
                    }) => {
                        self.edge(value(param), Origin::Entry(own, Input::Address(i)));
                        let offsets = match *place {
                            PlaceTy::Declared(t) => words(t),
                            PlaceTy::Value(Ty::Ptr(_)) => vec![0],
                            _ => vec![],
                        };
                        for off in offsets {
                            let cell = Origin::MutCell(own, i, off);
                            self.edge(cell, Origin::Entry(own, Input::Word(i, off)));
                            let ret = Origin::Return(own, Output::MutWord(i, off));
                            if let Some(writes) = origins.mut_param_writes(i as u32, off) {
                                self.inputs.entry(ret).or_default();
                                for origin in writes {
                                    let src = map_origin(origin);
                                    self.edge(cell, src);
                                    self.edge(ret, src);
                                }
                            } else {
                                self.edge(cell, Origin::Unknown);
                                self.edge(ret, Origin::Unknown);
                            }
                        }
                    }
                    _ => {}
                }
            }
            for edge in &body.edges {
                let destination = body.blocks[edge.target.index()]
                    .params
                    .get(&body.pools.values)
                    .unwrap();
                let args = edge.args.get(&body.pools.values).unwrap();
                for (&param, &arg) in destination.iter().zip(args) {
                    if matches!(body.values[param.index()], Ty::Ptr(_)) {
                        self.edge(value(param), value(arg));
                    }
                }
            }
            if let Some(dest_ty) = signature.dest {
                for off in words(dest_ty) {
                    let output = Origin::Return(own, Output::Word(off));
                    if let Some(set) = origins.dest_origins(off) {
                        for origin in set {
                            self.edge(output, map_origin(origin));
                        }
                    } else {
                        self.edge(output, Origin::Unknown);
                    }
                }
            }
            for &(function, environment) in origins.environments() {
                self.environments
                    .entry(module.code_identity(function))
                    .or_default()
                    .insert(environment.map(map_origin).unwrap_or(Origin::Unknown));
            }
            let (effects, contents) = origins.aliases();
            self.effects
                .entry(own)
                .or_default()
                .extend(effects.iter().copied().map(map_origin));
            for &(slot, origin) in contents {
                self.contents
                    .entry(Slot(own, slot))
                    .or_default()
                    .insert(map_origin(origin));
            }
            for (slot, off, set) in origins.slot_origins() {
                let cell = Origin::Cell(Slot(own, slot), off);
                if let Some(set) = set {
                    for origin in set {
                        self.edge(cell, map_origin(origin));
                    }
                } else {
                    self.edge(cell, Origin::Unknown);
                }
            }
            for (i, inst) in body.insts.iter().enumerate() {
                match *inst {
                    Inst::Const { result, bits: 0 }
                        if matches!(body.values[result.index()], Ty::Ptr(_)) =>
                    {
                        self.edge(value(result), Origin::Null);
                    }
                    Inst::FunctionRef { result, function } => {
                        let code = module.code_identity(function);
                        let sig = hirsel_core_ir::normal::signature(module, function);
                        self.constructors
                            .entry((Carrier::Closure, sig))
                            .or_default()
                            .insert(code);
                        self.edge(value(result), Origin::Code(code));
                    }
                    Inst::Closure { to, code, .. } => {
                        if let Some(ValueOrigin::Function(function)) = origins.value_origins(code)
                            && let Some(sig_id) =
                                closure_signature(module, body.addresses[to.index()].ty)
                        {
                            let sig = hirsel_core_ir::normal::abi_signature(
                                module,
                                &module.signatures[sig_id.index()],
                            );
                            self.constructors
                                .entry((Carrier::Closure, sig))
                                .or_default()
                                .insert(module.code_identity(function));
                        }
                    }
                    Inst::DescriptorRef { function, .. } => {
                        let code = module.code_identity(function);
                        let sig = hirsel_core_ir::normal::signature(module, function);
                        self.constructors
                            .entry((Carrier::Descriptor, sig))
                            .or_default()
                            .insert(code);
                        self.environments
                            .entry(code)
                            .or_default()
                            .insert(Origin::Unknown);
                        // A plain callable extracted from a descriptor may be lifted into a closure.
                        self.constructors
                            .entry((Carrier::Closure, sig))
                            .or_default()
                            .insert(code);
                    }
                    Inst::Pointer { result, .. } | Inst::Read { result, .. }
                        if matches!(body.values[result.index()], Ty::Ptr(_)) =>
                    {
                        let result_origin = value(result);
                        if origins.case_read(result) {
                            self.guarded_reads.insert(result_origin);
                        }
                        // Descriptor loads may read storage whose constructor
                        // isn't a local stack word.
                        let carrier = match *inst {
                            Inst::Read {
                                mode: ReadMode::DescriptorCode,
                                ..
                            } => Some(Carrier::Descriptor),
                            _ => None,
                        };
                        if let Some(carrier) = carrier {
                            self.carriers.insert(result_origin, carrier);
                        }
                        if let Some(origin) = origins.value_origins(result) {
                            self.edge(result_origin, map_origin(origin));
                        }
                    }
                    Inst::Call { call: id } => {
                        let call = &body.calls[id.index()];
                        let sig = &module.signatures[call.signature.index()];
                        let mut args = Vec::new();
                        let mut outputs = Vec::new();
                        let is_closure = matches!(call.callee, Callee::Closure(_));
                        let env_idx = usize::from(sig.dest.is_some());
                        let target = match call.callee {
                            Callee::Direct(f) => Target::Direct(module.code_identity(f)),
                            Callee::Indirect(v) => {
                                let path = &module.instances[fun.instance.index()].definition;
                                let at = body.inst_anchors[i].map_or_else(
                                    || format!("instruction {i}"),
                                    |a| format!("byte {}", a.start),
                                );
                                // A checked closure load and its adjacent environment
                                // word are one carrier. Preserve that pairing even
                                // when several constructors reach this call.
                                let environment = (self.carriers.get(&value(v))
                                    == Some(&Carrier::Closure)
                                    && call
                                        .args
                                        .get(&body.pools.args)
                                        .unwrap()
                                        .get(env_idx)
                                        .is_some_and(|&arg| origins.paired_closure_words(v, arg)))
                                .then_some(env_idx);
                                Target::Indirect(Indirect {
                                    instruction: i,
                                    environment,
                                    carrier: None,
                                    value: value(v),
                                    signature: hirsel_core_ir::normal::abi_signature(module, sig),
                                    refusal: format!(
                                        "{}: {}",
                                        chain[0],
                                        super::walk::refusal(
                                            chain,
                                            "unresolved indirect call",
                                            Some((path, &at)),
                                        )
                                    ),
                                })
                            }
                            Callee::Closure(addr) => {
                                let path = &module.instances[fun.instance.index()].definition;
                                let at = body.inst_anchors[i].map_or_else(
                                    || format!("instruction {i}"),
                                    |a| format!("byte {}", a.start),
                                );
                                let code_origin = origins
                                    .place_origins(hirsel_core_ir::Arg::Address(addr), 0)
                                    .map(map_origin)
                                    .unwrap_or(Origin::Unknown);
                                let env_origin = origins
                                    .place_origins(
                                        hirsel_core_ir::Arg::Address(addr),
                                        physical.pointer_bytes(),
                                    )
                                    .map(map_origin)
                                    .unwrap_or(Origin::Unknown);
                                args.push((Input::Value(env_idx), env_origin));
                                Target::Indirect(Indirect {
                                    instruction: i,
                                    environment: Some(env_idx),
                                    carrier: Some(Carrier::Closure),
                                    value: code_origin,
                                    signature: hirsel_core_ir::normal::abi_signature(module, sig),
                                    refusal: format!(
                                        "{}: {}",
                                        chain[0],
                                        super::walk::refusal(
                                            chain,
                                            "unresolved indirect call",
                                            Some((path, &at)),
                                        )
                                    ),
                                })
                            }
                            Callee::PackExport(_) | Callee::Runtime(_) => continue,
                        };
                        for (n, &arg) in call.args.get(&body.pools.args).unwrap().iter().enumerate()
                        {
                            let param_n = if is_closure && n >= env_idx { n + 1 } else { n };
                            match parameter(sig, param_n) {
                                Some(Param::Value(Ty::Ptr(_))) => {
                                    let origin = origins
                                        .address_origin(arg)
                                        .map(map_origin)
                                        .unwrap_or(Origin::Unknown);
                                    args.push((Input::Value(param_n), origin));
                                }
                                Some(Param::Address {
                                    place,
                                    loan: loan @ (Loan::View | Loan::Take | Loan::Mut),
                                }) => {
                                    let address = origins
                                        .address_origin(arg)
                                        .map(map_origin)
                                        .unwrap_or(Origin::Unknown);
                                    args.push((Input::Address(param_n), address));
                                    let offsets = match *place {
                                        PlaceTy::Declared(t) => words(t),
                                        PlaceTy::Value(Ty::Ptr(_)) => vec![0],
                                        _ => vec![],
                                    };
                                    for off in &offsets {
                                        let origin = origins
                                            .place_origins(arg, *off)
                                            .map(map_origin)
                                            .unwrap_or(Origin::Unknown);
                                        args.push((Input::Word(param_n, *off), origin));
                                    }
                                    if *loan == Loan::Mut {
                                        outputs.extend(
                                            offsets
                                                .into_iter()
                                                .map(|off| Output::MutWord(param_n, off)),
                                        );
                                    }
                                }
                                _ => {}
                            }
                        }
                        for (k, &res) in call
                            .results
                            .get(&body.pools.values)
                            .unwrap()
                            .iter()
                            .enumerate()
                        {
                            if matches!(body.values[res.index()], Ty::Ptr(_)) {
                                let output = Output::Value(k);
                                outputs.push(output);
                                self.edge(value(res), Origin::CallResult(own, id, output));
                            }
                        }
                        if let Some(t) = sig.dest {
                            outputs.extend(words(t).into_iter().map(Output::Word));
                        }
                        self.calls.entry(own).or_default().push(Call {
                            id,
                            target,
                            args,
                            outputs,
                        });
                    }
                    _ => {}
                }
            }
            for term in &body.terminators {
                if let Terminator::Return(values) = *term {
                    for (k, &v) in values.get(&body.pools.values).unwrap().iter().enumerate() {
                        if matches!(body.values[v.index()], Ty::Ptr(_)) {
                            self.edge(Origin::Return(own, Output::Value(k)), value(v));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// An indirect edge can supply the input or result for another indirect
    /// edge. Grow the executable graph to a fixed point before requiring every
    /// provenance path to close. Merely retaining a function value supplies no
    /// call arguments.
    pub fn finish(&mut self) -> io::Result<(Vec<ComputeIndirect>, bool)> {
        let mut pending: Vec<_> = self.entries.iter().copied().collect();
        let mut entered = BTreeSet::new();
        let mut indirect = BTreeMap::<_, BTreeSet<_>>::new();
        loop {
            while let Some(caller) = pending.pop() {
                if !entered.insert(caller) {
                    continue;
                }
                for call in self.calls.get(&caller).into_iter().flatten() {
                    match &call.target {
                        Target::Direct(callee) => {
                            call.connect(&mut self.inputs, caller, *callee, &self.environments);
                            pending.push(*callee);
                        }
                        Target::Indirect(_) => {
                            indirect.entry((caller, call.id)).or_default();
                        }
                    }
                }
            }
            let mut allow_fallback = false;
            loop {
                let escaped = if allow_fallback {
                    self.escaped_slots(&entered)
                } else {
                    BTreeSet::new()
                };
                for (&(caller, id), known) in &mut indirect {
                    let call = self.calls[&caller]
                        .iter()
                        .find(|call| call.id == id)
                        .unwrap();
                    let Target::Indirect(site) = &call.target else {
                        unreachable!("the plan retains only indirect call targets")
                    };
                    let (mut targets, closed) = self.resolve(site, &escaped, false);
                    if allow_fallback && !closed {
                        targets.extend(self.resolve(site, &escaped, true).0);
                    }
                    for callee in targets {
                        if known.insert(callee) {
                            call.connect(&mut self.inputs, caller, callee, &self.environments);
                            pending.push(callee);
                        }
                    }
                }
                if !pending.is_empty() || allow_fallback {
                    break;
                }
                allow_fallback = true;
            }
            if pending.is_empty() {
                break;
            }
        }

        let escaped = self.escaped_slots(&entered);
        let mut table = Vec::with_capacity(indirect.len());
        for ((caller, id), targets) in indirect {
            let call = self.calls[&caller]
                .iter()
                .find(|call| call.id == id)
                .unwrap();
            let Target::Indirect(site) = &call.target else {
                unreachable!("the call inventory retained only indirect targets")
            };
            let (exact, closed) = self.resolve(site, &escaped, false);
            let targets = if closed {
                exact
            } else {
                let (fallback, closed) = self.resolve(site, &escaped, true);
                if !closed || !fallback.is_subset(&targets) {
                    return Err(io::Error::other(site.refusal.clone()));
                }
                fallback
            };
            table.push(ComputeIndirect {
                caller,
                instruction: site.instruction,
                targets,
            });
        }
        table.sort();
        table.dedup();
        Ok((table, !entered.is_disjoint(&self.map_users)))
    }

    fn escaped_slots(&self, entered: &BTreeSet<ContentHash>) -> BTreeSet<Slot> {
        let mut pending = entered
            .iter()
            .flat_map(|owner| self.effects.get(owner).into_iter().flatten().copied())
            .map(|at| (at, false))
            .collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        let mut escaped = BTreeSet::new();
        while let Some((at, read)) = pending.pop() {
            if !seen.insert((at, read)) {
                continue;
            }
            match at {
                Origin::Place(slot, _) => {
                    if !read {
                        escaped.insert(slot);
                    }
                    pending.push((Origin::Contents(slot), false));
                }
                Origin::ParamPlace(owner, n, _) => {
                    pending.push((Origin::Entry(owner, Input::Address(n)), read));
                }
                Origin::ParamContents(owner, n) => {
                    pending.push((Origin::Entry(owner, Input::Address(n)), true));
                }
                Origin::Cell(slot, _) | Origin::Contents(slot) => {
                    pending.extend(
                        self.contents
                            .get(&slot)
                            .into_iter()
                            .flatten()
                            .map(|&at| (at, false)),
                    );
                }
                // Follow all contents of the base even when a write overwrote
                // part of the word or the projected offset is unknown.
                Origin::Load(owner, base, _) => pending.push((Origin::Value(owner, base), true)),
                Origin::Entry(owner, Input::Word(n, _))
                    if self
                        .inputs
                        .get(&at)
                        .is_none_or(|sources| sources.contains(&Origin::Unknown)) =>
                {
                    pending.push((Origin::Entry(owner, Input::Address(n)), true));
                }
                _ => {}
            }
            pending.extend(
                self.inputs
                    .get(&at)
                    .into_iter()
                    .flatten()
                    .map(|&source| (source, read)),
            );
        }
        escaped
    }

    fn resolve(
        &self,
        site: &Indirect,
        escaped: &BTreeSet<Slot>,
        typed_fallback: bool,
    ) -> (BTreeSet<ContentHash>, bool) {
        let (mut leaves, mut closed) =
            self.leaves(site.value, escaped, &mut BTreeSet::new(), typed_fallback);
        if !closed
            && typed_fallback
            && let Some(carrier) = site.carrier
        {
            leaves.clear();
            leaves.insert(Origin::Carrier(carrier));
            closed = true;
        }
        let mut targets = BTreeSet::new();
        let mut valid = closed;
        for leaf in leaves {
            match leaf {
                Origin::Code(code) => {
                    targets.insert(code);
                }
                Origin::Carrier(carrier) => {
                    targets.extend(
                        self.constructors
                            .get(&(carrier, site.signature))
                            .into_iter()
                            .flatten(),
                    );
                }
                Origin::Null => {}
                _ => valid = false,
            }
        }
        (targets, valid)
    }

    /// The origin of a raw load is the word at that offset of every proven
    /// local place its pointer can address. Escapes invalidate the entire slot.
    fn leaves(
        &self,
        value: Origin,
        escaped: &BTreeSet<Slot>,
        loading: &mut BTreeSet<Origin>,
        typed_fallback: bool,
    ) -> (BTreeSet<Origin>, bool) {
        let mut pending = vec![(value, false)];
        let mut seen = BTreeSet::new();
        let mut leaves = BTreeSet::new();
        let mut unknown = false;
        while let Some((at, guarded)) = pending.pop() {
            let guarded = guarded || self.guarded_reads.contains(&at);
            if !seen.insert((at, guarded)) {
                continue;
            }
            if typed_fallback && let Some(&carrier) = self.carriers.get(&at) {
                leaves.insert(Origin::Carrier(carrier));
                continue;
            }
            match at {
                Origin::Absent if guarded => {
                    leaves.insert(Origin::Null);
                }
                Origin::Code(_) | Origin::Null | Origin::Place(..) => {
                    leaves.insert(at);
                }
                Origin::ParamPlace(owner, n, offset) => {
                    if !loading.insert(at) {
                        unknown = true;
                        continue;
                    }
                    let (places, closed) = self.leaves(
                        Origin::Entry(owner, Input::Address(n)),
                        escaped,
                        loading,
                        false,
                    );
                    loading.remove(&at);
                    unknown |= !closed;
                    for place in places {
                        if let Origin::Place(slot, off) = place
                            && let Some(off) = off.checked_add(offset)
                        {
                            leaves.insert(Origin::Place(slot, off));
                        } else {
                            unknown = true;
                        }
                    }
                }
                Origin::Load(owner, ptr, offset) => {
                    if !loading.insert(at) {
                        unknown = true;
                        continue;
                    }
                    let (places, closed) =
                        self.leaves(Origin::Value(owner, ptr), escaped, loading, false);
                    loading.remove(&at);
                    unknown |= !closed;
                    for place in places {
                        if let Origin::Place(slot, off) = place
                            && let Some(off) = off.checked_add(offset)
                        {
                            pending.push((Origin::Cell(slot, off), guarded));
                        } else {
                            unknown = true;
                        }
                    }
                }
                Origin::Cell(slot, _) if escaped.contains(&slot) => unknown = true,
                Origin::Entry(owner, _) if self.entries.contains(&owner) => unknown = true,
                other => match self.inputs.get(&other) {
                    Some(sources) => {
                        pending.extend(sources.iter().map(|&source| (source, guarded)))
                    }
                    None => unknown = true,
                },
            }
        }
        let closed = !unknown && !leaves.is_empty();
        (leaves, closed)
    }
}

fn parameter(signature: &Signature, n: usize) -> Option<&Param> {
    signature
        .params
        .get(n.checked_sub(usize::from(signature.dest.is_some()))?)
}

fn closure_signature(module: &Module, place: PlaceTy) -> Option<hirsel_core_ir::SigId> {
    let PlaceTy::Declared(mut id) = place else {
        return None;
    };
    for _ in 0..=module.types.len() {
        let shape = module.types.get(id.index())?;
        let hirsel_core_layout::Body::Record(fields) = &shape.body else {
            return None;
        };
        let [f] = fields.as_slice() else {
            return None;
        };
        match &f.ty {
            hirsel_core_layout::FieldTy::OwnFn(g) | hirsel_core_layout::FieldTy::ScopedFn(g) => {
                return Some(hirsel_core_ir::SigId(g.0));
            }
            hirsel_core_layout::FieldTy::Inline(next) => {
                id = hirsel_core_ir::TypeId(next.0);
            }
            hirsel_core_layout::FieldTy::View(inner) => match inner.as_ref() {
                hirsel_core_layout::FieldTy::Inline(next) => {
                    id = hirsel_core_ir::TypeId(next.0);
                }
                _ => return None,
            },
            _ => return None,
        }
    }
    None
}
