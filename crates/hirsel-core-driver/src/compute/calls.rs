//! Provenance of callable SSA values across control-flow edges and direct calls.
use super::*;
use crate::callable_variants::origins::{self, Origins};
use hirsel_core_ir::{Arg, Callee, FuncId, Inst, Module, ValueId};
use hirsel_core_ir::{Loan, Param, PlaceTy, ReadMode, Signature};
use hirsel_core_layout::{PhysicalLayout, TypeRef};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Origin {
    Code(ContentHash),
    Value(ContentHash, ValueId),
    Parameter(ContentHash, usize),
    PlaceWord(ContentHash, usize, u64),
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
    caller: ContentHash,
    instruction: usize,
    value: Origin,
    signature: ContentHash,
    refusal: String,
}

#[derive(Default)]
pub(super) struct Calls {
    inputs: BTreeMap<Origin, BTreeSet<Origin>>,
    /// A function entered through an address has additional calling edges.
    addressed: BTreeSet<ContentHash>,
    constructors: BTreeMap<(Carrier, ContentHash), BTreeSet<ContentHash>>,
    uses: Vec<Use>,
}

impl Calls {
    pub fn entries(&mut self, entries: impl Iterator<Item = Identity>) {
        self.addressed.extend(entries.map(|id| id.digest()));
    }

    fn edge(&mut self, destination: Origin, source: Origin) {
        self.inputs.entry(destination).or_default().insert(source);
    }

    pub fn collect(&mut self, module: &Module, chain: &[DefPath]) -> Result<(), String> {
        let physical = PhysicalLayout::Wasm32;
        let recipes = physical
            .recipes(&module.types)
            .map_err(|e| format!("wasm32 layout: {e:?}"))?;

        for row in &module.types {
            for hook in [row.finalizer, row.clone].into_iter().flatten() {
                self.addressed.insert(module.code_identity(FuncId(hook.0)));
            }
        }
        for (index, fun) in module.functions.iter().enumerate() {
            let Some(body) = &fun.body else { continue };
            let own = module.code_identity(FuncId(index as u32));
            let signature = &module.signatures[fun.signature.index()];
            let mut origins = Origins::for_layout(module, &recipes, signature, body, physical);
            let origin = |o| match o {
                origins::Origin::Function(f) => Origin::Code(module.code_identity(f)),
                origins::Origin::Parameter(p, off)
                    if matches!(
                        parameter(signature, p as usize),
                        Some(Param::Address { .. })
                    ) =>
                {
                    Origin::PlaceWord(own, p as usize, off)
                }
                origins::Origin::Parameter(p, 0) => Origin::Parameter(own, p as usize),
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
            let mut carriers = BTreeMap::new();
            for (i, inst) in body.insts.iter().enumerate() {
                match *inst {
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
                    Inst::Call { call } => {
                        let call = &body.calls[call.index()];
                        match call.callee {
                            Callee::Direct(target) => {
                                let target = module.code_identity(target);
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
                                            let input = origins
                                                .word(*arg, off)
                                                .map(&origin)
                                                .unwrap_or(Origin::Unknown);
                                            self.edge(Origin::PlaceWord(target, n, off), input);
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
                                let input = carriers
                                    .get(&v)
                                    .copied()
                                    .map(Origin::Carrier)
                                    .or_else(|| origins.value(v).map(&origin))
                                    .unwrap_or_else(|| value(v));
                                self.uses.push(Use {
                                    caller: own,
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
        }
        Ok(())
    }

    /// Resolve the union of all incoming values. A cycle through SSA parameters
    /// can carry a known function around a loop. Every entering edge must close.
    pub fn finish(&self) -> io::Result<Vec<ComputeIndirect>> {
        let mut table = Vec::new();
        for site in &self.uses {
            let refusal = || io::Error::other(site.refusal.clone());
            let mut pending = vec![site.value];
            let mut seen = BTreeSet::new();
            let mut targets = BTreeSet::new();
            while let Some(at) = pending.pop() {
                if !seen.insert(at) {
                    continue;
                }
                match at {
                    Origin::Code(target) => {
                        targets.insert(target);
                    }
                    Origin::Carrier(carrier) => {
                        let group = self
                            .constructors
                            .get(&(carrier, site.signature))
                            .ok_or_else(refusal)?;
                        targets.extend(group);
                    }
                    Origin::Parameter(owner, _) | Origin::PlaceWord(owner, _, _)
                        if self.addressed.contains(&owner) =>
                    {
                        return Err(refusal());
                    }
                    other => pending.extend(self.inputs.get(&other).ok_or_else(refusal)?),
                }
            }
            if targets.is_empty() {
                return Err(refusal());
            }
            table.push(ComputeIndirect {
                caller: site.caller,
                instruction: site.instruction,
                targets,
            });
        }
        table.sort();
        table.dedup();
        Ok(table)
    }
}

fn parameter(signature: &Signature, n: usize) -> Option<&Param> {
    signature
        .params
        .get(n.checked_sub(usize::from(signature.dest.is_some()))?)
}
