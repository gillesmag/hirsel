//! Provenance of callable SSA values across control-flow edges and direct calls.
use super::*;
use hirsel_core_ir::{Arg, Callee, FuncId, Inst, Module, ValueId};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Origin {
    Code(ContentHash),
    Value(ContentHash, ValueId),
    Parameter(ContentHash, usize),
    Unknown,
}

#[derive(Default)]
pub(super) struct Calls {
    inputs: BTreeMap<Origin, BTreeSet<Origin>>,
    /// A function entered through an address has additional calling edges.
    addressed: BTreeSet<ContentHash>,
    uses: Vec<(ContentHash, usize, Origin, String)>,
}

impl Calls {
    pub fn entries(&mut self, entries: impl Iterator<Item = Identity>) {
        self.addressed.extend(entries.map(|id| id.digest()));
    }

    fn edge(&mut self, destination: Origin, source: Origin) {
        self.inputs.entry(destination).or_default().insert(source);
    }

    pub fn collect(&mut self, module: &Module, chain: &[DefPath]) {
        for row in &module.types {
            for hook in [row.finalizer, row.clone].into_iter().flatten() {
                self.addressed.insert(module.code_identity(FuncId(hook.0)));
            }
        }
        for (index, fun) in module.functions.iter().enumerate() {
            let Some(body) = &fun.body else { continue };
            let own = module.code_identity(FuncId(index as u32));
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
            for (i, inst) in body.insts.iter().enumerate() {
                match *inst {
                    Inst::FunctionRef { result, function } => {
                        let code = module.code_identity(function);
                        self.addressed.insert(code);
                        self.edge(value(result), Origin::Code(code));
                    }
                    Inst::DescriptorRef { function, .. } => {
                        self.addressed.insert(module.code_identity(function));
                    }
                    Inst::Call { call } => {
                        let call = &body.calls[call.index()];
                        match call.callee {
                            Callee::Direct(target) => {
                                let target = module.code_identity(target);
                                for (n, arg) in
                                    call.args.get(&body.pools.args).unwrap().iter().enumerate()
                                {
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
                                self.uses.push((
                                    own,
                                    i,
                                    value(v),
                                    format!("{chain} at {at}: unresolved indirect call"),
                                ));
                            }
                            Callee::PackExport(_) | Callee::Runtime(_) => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Resolve the union of all incoming values. A cycle through SSA parameters
    /// can carry a known function around a loop. Every entering edge must close.
    pub fn finish(&self) -> io::Result<Vec<ComputeIndirect>> {
        let mut table = Vec::new();
        for (caller, instruction, value, why) in &self.uses {
            let mut pending = vec![*value];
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
                    Origin::Parameter(owner, _) if self.addressed.contains(&owner) => {
                        return Err(io::Error::other(why.clone()));
                    }
                    other => pending.extend(
                        self.inputs
                            .get(&other)
                            .ok_or_else(|| io::Error::other(why.clone()))?,
                    ),
                }
            }
            if targets.is_empty() {
                return Err(io::Error::other(why.clone()));
            }
            table.push(ComputeIndirect {
                caller: *caller,
                instruction: *instruction,
                targets,
            });
        }
        table.sort();
        table.dedup();
        Ok(table)
    }
}
