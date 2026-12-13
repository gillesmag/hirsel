use super::{
    AddressInfo, Anchor, Arg, Block, BlockId, CallSite, CompactRoot, Edge, Inst, PlaceTy, Step,
    SwitchArm, Terminator, Ty, ValueId,
};
use super::{
    ClosureKind, ContentHash, FuncId, Identity, InstanceId, InstanceKey, Module, TypeId, symbol,
};
use std::hash::{Hash, Hasher};

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Pools {
    pub values: Vec<ValueId>,
    pub steps: Vec<Step>,
    pub args: Vec<Arg>,
    pub arms: Vec<SwitchArm>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default)]
pub struct Body {
    pub callable_parameters: Vec<ValueId>,
    pub values: Vec<Ty>,
    pub slots: Vec<PlaceTy>,
    pub addresses: Vec<AddressInfo>,
    pub blocks: Vec<Block>,
    pub terminators: Vec<Terminator>,
    #[serde(skip)]
    pub parked_returns: std::collections::BTreeSet<BlockId>,
    pub insts: Vec<Inst>,
    pub inst_anchors: Vec<Option<Anchor>>,
    pub calls: Vec<CallSite>,
    pub edges: Vec<Edge>,
    pub pools: Pools,
    pub compact_roots: Vec<CompactRoot>,
    #[serde(skip)]
    pub debug: crate::debug_bundle::DebugRows,
}

impl Body {
    pub fn clear_keep_capacity(&mut self) {
        self.callable_parameters.clear();
        self.values.clear();
        self.slots.clear();
        self.addresses.clear();
        self.blocks.clear();
        self.terminators.clear();
        self.parked_returns.clear();
        self.insts.clear();
        self.inst_anchors.clear();
        self.calls.clear();
        self.edges.clear();
        self.pools.values.clear();
        self.pools.steps.clear();
        self.pools.args.clear();
        self.pools.arms.clear();
        self.compact_roots.clear();
        self.debug.statements.clear();
        self.debug.bindings.clear();
    }

    fn comparable(&self) -> impl Eq + Hash + '_ {
        let Self {
            callable_parameters,
            values,
            slots,
            addresses,
            blocks,
            terminators,
            parked_returns,
            insts,
            inst_anchors,
            calls,
            edges,
            pools,
            compact_roots,
            debug: _,
        } = self;
        (
            (callable_parameters, values, slots, addresses),
            (blocks, terminators, parked_returns, insts, inst_anchors),
            (calls, edges, pools, compact_roots),
        )
    }
}

impl PartialEq for Body {
    fn eq(&self, other: &Self) -> bool {
        self.comparable() == other.comparable()
    }
}

impl Eq for Body {}

impl Hash for Body {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.comparable().hash(state);
    }
}

impl Module {
    pub fn clear_keep_capacity(&mut self) -> Option<Body> {
        let mut best: Option<Body> = None;
        for f in &mut self.functions {
            if let Some(body) = f.body.take()
                && best
                    .as_ref()
                    .is_none_or(|b| body.insts.capacity() > b.insts.capacity())
            {
                best = Some(body);
            }
        }
        if let Some(body) = &mut best {
            body.clear_keep_capacity();
        }
        self.items.clear();
        self.types.clear();
        self.statics.clear();
        self.signatures.clear();
        self.pointees.clear();
        self.instances.clear();
        self.functions.clear();
        self.placement_targets.clear();
        self.external_call_sites = false;
        self.descriptor_revisions.clear();
        self.law_observation = false;
        self.law_reach = None;
        self.store_teardown = false;
        self.pack_module = false;
        self.track_pack_owners = false;
        self.coverage = None;
        self.coverage_rebound = None;
        self.coverage_moved = Default::default();
        self.code_variants.clear();
        self.step_free.clear();
        best
    }

    pub fn passes_caller_site(&self, function: FuncId) -> bool {
        let function = &self.functions[function.index()];
        crate::source::inherits_site(&self.instances[function.instance.index()])
            || (self.law_observation
                && crate::law::callee(&self.instances[function.instance.index()].definition)
                    .is_some())
            || (self.external_call_sites && function.body.is_none())
    }

    pub fn link_symbols(&self) -> Vec<String> {
        let mut closures = std::collections::HashMap::<(TypeId, ClosureKind), ContentHash>::new();
        self.functions
            .iter()
            .enumerate()
            .map(|(i, f)| {
                if let Some(&code) = self.code_variants.get(&FuncId(i as u32)) {
                    return symbol(code);
                }
                let key = &self.instances[f.instance.index()];
                symbol(
                    Identity {
                        definition: key.definition.clone(),
                        dictionaries: key.dictionaries.clone(),
                        closures: key
                            .arguments
                            .iter()
                            .enumerate()
                            .map(|(arg_idx, &t)| {
                                let kind = self.instance_arg_closure_kind(key, arg_idx);
                                *closures
                                    .entry((t, kind))
                                    .or_insert_with(|| self.closure_hash(t, kind))
                            })
                            .collect(),
                    }
                    .digest(),
                )
            })
            .collect()
    }
    pub fn identity(&self, instance: InstanceId) -> Identity {
        let key = &self.instances[instance.index()];
        Identity {
            definition: key.definition.clone(),
            dictionaries: key.dictionaries.clone(),
            closures: key
                .arguments
                .iter()
                .enumerate()
                .map(|(arg_idx, &t)| {
                    let kind = self.instance_arg_closure_kind(key, arg_idx);
                    self.closure_hash(t, kind)
                })
                .collect(),
        }
    }
    pub fn type_name(&self, ty: TypeId) -> &str {
        &self.types[ty.index()].name
    }
    pub fn argument_names(&self, key: &InstanceKey) -> Vec<&str> {
        key.arguments.iter().map(|&t| self.type_name(t)).collect()
    }
    pub fn render_instance(&self, instance: InstanceId) -> String {
        let key = &self.instances[instance.index()];
        let mut out = key.definition.to_string();
        if !key.arguments.is_empty() {
            out.push('[');
            for (i, &t) in key.arguments.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(self.type_name(t));
            }
            out.push(']');
        }
        out
    }
}
