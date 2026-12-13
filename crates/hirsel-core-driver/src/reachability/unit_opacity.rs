//! Per-Unit `FFI-8` static opacity analysis (P6b / `R3 = A`).
//!
//! Computes which materialized instances (units) can reach a native foreign
//! function without crossing an `RtOp::SpawnUnit` boundary:
//! - Direct calls (`Callee::Direct`), same-unit task spawns (`RtOp::Spawn`),
//!   and type hooks (`finalizer`, `clone`, `codec`, `key_codec`) propagate
//!   within the same unit.
//! - Cross-unit spawns (`RtOp::SpawnUnit`) cut the edge: the spawning unit
//!   does not inherit native reach from the spawned helper entry or its
//!   adapter.
//! - Any escaping callable (`Inst::FunctionRef` not solely consumed by
//!   `SpawnUnit`, or `Inst::DescriptorRef` whose value is used) that reaches
//!   native code taints every `Callee::Indirect`, `Callee::Closure`, or
//!   callback runtime op with a matching canonical calling convention to a
//!   monotone fixed point.
//! - Contained WebAssembly modules (`FFI-14`) do not taint opacity.
use super::*;
use hirsel_core_ir::{
    AddressBase, AllocKind, AllocPlace, Arg, Body, Callee, FuncId, Identity, Inst, Module, PlaceTy,
    PtId, RtOp, SigId, Step, Ty, TypeId, ValueId,
    extent::{operands, terminator_uses},
    step_contexts::convention,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Static per-unit native opacity result for an accepted `Reachable` closure.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UnitOpacity {
    /// If the root unit's own unit-local closure reaches native foreign code,
    /// the reached native foreign function with the least `definition_identity()`.
    pub root_native: Option<DefPath>,
    /// Spawnable helper identities whose unit-local closure reaches native
    /// foreign code, sorted strictly by canonical identity encoding.
    pub opaque_spawns: Vec<Identity>,
    /// Every materialized non-foreign instance whose unit-local closure reaches
    /// native foreign code (useful for unit tests and diagnostics).
    pub opaque_instances: BTreeSet<Identity>,
}

impl UnitOpacity {
    pub fn root_reaches_native(&self) -> bool {
        self.root_native.is_some()
    }
}

/// FFI-8 for a recipe: refused iff its root unit reaches native foreign code.
pub fn foreign_recording_refusal(
    recipe: &hirsel_core_ir::release_recipe::Recipe,
) -> Option<String> {
    if !recipe.root_reaches_native {
        return None;
    }
    let native = recipe
        .foreign_modules
        .iter()
        .filter(|leaf| leaf.wasm().is_none());
    let functions = native.flat_map(|leaf| &leaf.functions);
    let function = functions
        .map(|f| &f.identity.definition)
        .min_by_key(|path| path.definition_identity())?;
    Some(recording_refusal(
        &recipe.serve()?.identity.definition,
        function,
    ))
}

pub(super) fn recording_refusal(entry: &DefPath, function: impl std::fmt::Display) -> String {
    let entry = entry.to_string();
    format!("FFI-8: a recording build cannot reach foreign code: {entry} reaches {function}")
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Node {
    External(Identity),
    Internal(Identity, FuncId),
}

#[derive(Default)]
struct NodeSummary {
    local_edges: BTreeSet<Node>,
    dynamic_calls: BTreeSet<ContentHash>,
    /// Escaping callables referenced by this node: `(callee_node, convention_hash)`.
    escaping: Vec<(Node, ContentHash)>,
}

/// Analyze per-unit native opacity for `entry` over `reached`.
///
/// Fast-paths in O(1) with zero IR decoding when `reached` contains no native
/// foreign functions.
pub fn analyze(
    reached: &Reachable<'_>,
    product: &CheckProduct,
    entry: &DefPath,
) -> Result<UnitOpacity, NativeStop> {
    if !reached.accepted() {
        return Ok(UnitOpacity::default());
    }
    let native_foreign: BTreeSet<Identity> = reached
        .materialized
        .foreign
        .iter()
        .filter(|id| !product.is_contained(&id.definition))
        .cloned()
        .collect();
    if native_foreign.is_empty() {
        return Ok(UnitOpacity::default());
    }
    // Reach/instance cache hits do not retain decoded instance bodies; re-walk
    // fresh only when native foreign functions are present in the closure.
    let fresh = if reached.reach.is_some()
        || !reached.materialized.hits.is_empty()
        || !reached.materialized.recipe_table.is_empty()
    {
        let limit = reached.require()?.len() + reached.materialized.foreign.len();
        Some(product.reachable(entry, crate::InstanceLimit::fixed(limit))?)
    } else {
        None
    };
    let reached = fresh.as_ref().unwrap_or(reached);
    let instances = reached.require()?;

    let mut summaries: BTreeMap<Node, NodeSummary> = BTreeMap::new();
    let mut spawn_entries: BTreeSet<(Node, Identity)> = BTreeSet::new();

    for owner in instances {
        let instance = reached.materialized.get(owner);
        let module = instance.transient_ir()?;
        let root_func = instance.function;
        let mut closures = BTreeMap::new();
        collect_module_nodes(
            owner,
            &module,
            root_func,
            &mut closures,
            &mut summaries,
            &mut spawn_entries,
        );
    }

    // Monotone fixed-point: `reaches_native[node]` holds the least native
    // foreign `DefPath` (by `definition_identity()`) reachable from `node`.
    let mut reaches_native: BTreeMap<Node, DefPath> = BTreeMap::new();
    for native in &native_foreign {
        reaches_native.insert(Node::External(native.clone()), native.definition.clone());
    }

    // Gather all escaping callables globally across all analyzed nodes.
    let all_escaping: Vec<(Node, ContentHash)> = summaries
        .values()
        .flat_map(|s| s.escaping.iter().cloned())
        .collect();

    loop {
        let mut changed = false;

        // Collect canonical conventions of all escaping callables that reach native.
        let mut escaping_native_sigs: BTreeMap<ContentHash, DefPath> = BTreeMap::new();
        for (callee, sig) in &all_escaping {
            if let Some(native) = reaches_native.get(callee) {
                update_min_def(&mut escaping_native_sigs, *sig, native);
            }
        }

        for (node, summary) in &summaries {
            let mut best: Option<&DefPath> = None;
            for edge in &summary.local_edges {
                if let Some(native) = reaches_native.get(edge) {
                    best = min_def(best, native);
                }
            }
            for sig in &summary.dynamic_calls {
                if let Some(native) = escaping_native_sigs.get(sig) {
                    best = min_def(best, native);
                }
            }
            if let Some(native) = best.cloned() {
                changed |= update_min_def(&mut reaches_native, node.clone(), &native);
            }
        }

        if !changed {
            break;
        }
    }

    let root_node = Node::External(Identity::plain(entry.clone()));
    let root_native = reaches_native.get(&root_node).cloned();

    let mut opaque_instances = BTreeSet::new();
    for id in instances {
        if reaches_native.contains_key(&Node::External(id.clone())) {
            opaque_instances.insert(id.clone());
        }
    }

    let mut opaque_spawn_set: BTreeMap<Vec<u8>, Identity> = BTreeMap::new();
    for (spawn_node, desc_identity) in spawn_entries {
        if reaches_native.contains_key(&spawn_node)
            || reaches_native.contains_key(&Node::External(desc_identity.clone()))
        {
            let key = hirsel_core_ir::normal::encode_identity(&desc_identity);
            opaque_spawn_set.entry(key).or_insert(desc_identity);
        }
    }
    // Also include any opaque external instance that may be matched by its own
    // `$static` descriptor symbol if referenced indirectly via a spawn table.
    let opaque_spawns = opaque_spawn_set.into_values().collect();

    Ok(UnitOpacity {
        root_native,
        opaque_spawns,
        opaque_instances,
    })
}

fn min_def<'a>(current: Option<&'a DefPath>, candidate: &'a DefPath) -> Option<&'a DefPath> {
    match current {
        None => Some(candidate),
        Some(existing) if candidate.definition_identity() < existing.definition_identity() => {
            Some(candidate)
        }
        Some(existing) => Some(existing),
    }
}

fn update_min_def<K: Ord>(map: &mut BTreeMap<K, DefPath>, key: K, candidate: &DefPath) -> bool {
    match map.get_mut(&key) {
        None => {
            map.insert(key, candidate.clone());
            true
        }
        Some(existing) if candidate.definition_identity() < existing.definition_identity() => {
            *existing = candidate.clone();
            true
        }
        Some(_) => false,
    }
}

fn node_for(owner: &Identity, module: &Module, root_func: FuncId, f: FuncId) -> Node {
    if f == root_func {
        Node::External(owner.clone())
    } else if module.functions[f.index()].body.is_some() {
        Node::Internal(owner.clone(), f)
    } else {
        Node::External(module.identity(module.functions[f.index()].instance))
    }
}

/// The descriptor identity for `f` inside `module` (matching `Module::descriptor_symbol`).
fn descriptor_identity_for(module: &Module, f: FuncId) -> Identity {
    let instance = module.functions[f.index()].instance;
    let key = &module.instances[instance.index()];
    if let Some((source, adapter)) = key.definition.0.name.split_once("$callable[")
        && (adapter == "instance]" || adapter.starts_with("instance:"))
    {
        let mut identity = module.identity(instance);
        identity.definition.item_mut().name = source.to_owned();
        return identity;
    }
    module.identity(instance)
}

/// Inspect `owner`'s module: analyze `root_func` and any internal functions
/// (such as closure bodies, same-unit task adapters, or helpers) that are
/// referenced inside the module.
fn collect_module_nodes(
    owner: &Identity,
    module: &Module,
    root_func: FuncId,
    closures: &mut BTreeMap<TypeId, ContentHash>,
    summaries: &mut BTreeMap<Node, NodeSummary>,
    spawn_entries: &mut BTreeSet<(Node, Identity)>,
) {
    let mut visited = BTreeSet::new();
    let mut worklist = vec![root_func];

    while let Some(f) = worklist.pop() {
        if !visited.insert(f) {
            continue;
        }
        let Some(body) = &module.functions[f.index()].body else {
            continue;
        };
        let node = node_for(owner, module, root_func, f);
        let summary = analyze_body(
            owner,
            module,
            root_func,
            body,
            closures,
            spawn_entries,
            &mut worklist,
        );
        summaries.insert(node, summary);
    }
}

/// Information about a single `RtOp::Spawn` or `RtOp::SpawnUnit` call site in `body`.
struct SpawnCallInfo {
    is_unit: bool,
    adapter_val: Option<ValueId>,
    adapter_func: Option<FuncId>,
    callee_val: Option<ValueId>,
    callee_func: Option<FuncId>,
    /// True when `adapter_func` is an internal task-entry adapter whose sole
    /// `Callee::Indirect` invokes `callee_func` with matching signature.
    direct_adapter_indirect: Option<hirsel_core_ir::CallId>,
}

fn analyze_body(
    owner: &Identity,
    module: &Module,
    root_func: FuncId,
    body: &Body,
    closures: &mut BTreeMap<TypeId, ContentHash>,
    spawn_entries: &mut BTreeSet<(Node, Identity)>,
    worklist: &mut Vec<FuncId>,
) -> NodeSummary {
    let mut summary = NodeSummary::default();

    // Map ValueId -> FuncId for `Inst::FunctionRef` instructions, and count value uses.
    let mut fn_refs: HashMap<ValueId, FuncId> = HashMap::new();
    let mut desc_refs: HashMap<ValueId, (FuncId, bool)> = HashMap::new();
    let mut uses: HashMap<ValueId, usize> = HashMap::new();

    for inst in &body.insts {
        match *inst {
            Inst::FunctionRef { result, function } => {
                fn_refs.insert(result, function);
            }
            Inst::DescriptorRef {
                result,
                function,
                spawn,
                ..
            } => {
                desc_refs.insert(result, (function, spawn.is_some()));
            }
            _ => {}
        }
        for u in operands(body, inst).0 {
            if u < body.values.len() {
                *uses.entry(ValueId(u as u32)).or_default() += 1;
            }
        }
    }
    for bi in 0..body.blocks.len() {
        for u in terminator_uses(body, bi) {
            if u < body.values.len() {
                *uses.entry(ValueId(u as u32)).or_default() += 1;
            }
        }
    }

    // Identify all `RtOp::Spawn` and `RtOp::SpawnUnit` call sites and the
    // `FunctionRef` values solely consumed by them (matching `returnable/spawns.rs`).
    let mut non_escaping_fn_refs: BTreeSet<ValueId> = BTreeSet::new();
    let mut spawn_calls: Vec<SpawnCallInfo> = Vec::new();
    let mut has_flow_stage = false;

    for inst in &body.insts {
        let Inst::Call { call } = *inst else {
            continue;
        };
        let site = &body.calls[call.index()];
        let is_unit = match site.callee {
            Callee::Runtime(RtOp::Spawn { .. }) => false,
            Callee::Runtime(RtOp::SpawnUnit { .. } | RtOp::SpawnUnitOn { .. }) => true,
            Callee::Runtime(RtOp::Flow(hirsel_core_layout::flow::Op::Stage)) => {
                has_flow_stage = true;
                continue;
            }
            _ => continue,
        };
        let args = site.args.get(&body.pools.args).unwrap_or_default();
        let adapter_val = match args.get(2) {
            Some(Arg::Value(v)) => Some(*v),
            _ => None,
        };
        let adapter_func = adapter_val.and_then(|v| fn_refs.get(&v).copied());
        let input_addr = match args.get(1) {
            Some(Arg::Address(a)) => Some(*a),
            _ => None,
        };
        // Find the callee value stored into field 0 of `input` (if any).
        let callee_val = input_addr.and_then(|input| {
            body.insts.iter().find_map(|i| match *i {
                Inst::Store { address, value } => {
                    let info = &body.addresses[address.index()];
                    let steps = info.steps.get(&body.pools.steps).unwrap_or_default();
                    (info.base == AddressBase::Address(input) && steps == [Step::Field(0)])
                        .then_some(value)
                }
                _ => None,
            })
        });
        let callee_func = callee_val.and_then(|v| fn_refs.get(&v).copied());

        // Check if `adapter_func` has a single `Callee::Indirect` matching `callee_func`.
        let direct_adapter_indirect = adapter_func.zip(callee_func).and_then(|(ad, cal)| {
            let entry_body = module.functions[ad.index()].body.as_ref()?;
            let indirects: Vec<hirsel_core_ir::CallId> = entry_body
                .insts
                .iter()
                .filter_map(|i| match *i {
                    Inst::Call { call }
                        if matches!(entry_body.calls[call.index()].callee, Callee::Indirect(_)) =>
                    {
                        Some(call)
                    }
                    _ => None,
                })
                .collect();
            let [ind] = indirects[..] else {
                return None;
            };
            let ind_sig = entry_body.calls[ind.index()].signature;
            let cal_sig = module.functions[cal.index()].signature;
            if ind_sig == cal_sig
                || module.signatures[ind_sig.index()] == module.signatures[cal_sig.index()]
            {
                Some(ind)
            } else {
                None
            }
        });

        if is_unit {
            // Cut at `SpawnUnit`: sole-use adapter and sole-use stored callee
            // do NOT escape from this unit.
            if let Some(v) = adapter_val
                && adapter_func.is_some()
                && uses.get(&v) == Some(&1)
            {
                non_escaping_fn_refs.insert(v);
            }
            if let Some(v) = callee_val
                && let Some(cal) = callee_func
            {
                spawn_entries.insert((
                    node_for(owner, module, root_func, cal),
                    descriptor_identity_for(module, cal),
                ));
                if module.functions[cal.index()].body.is_some() {
                    worklist.push(cal);
                }
                if uses.get(&v) == Some(&1) {
                    non_escaping_fn_refs.insert(v);
                }
            }
        } else {
            // Same-unit `RtOp::Spawn`: if both adapter and callee are statically
            // resolved sole-use refs, follow them directly without marking escaping.
            if direct_adapter_indirect.is_some() {
                if let Some(v) = adapter_val
                    && uses.get(&v) == Some(&1)
                {
                    non_escaping_fn_refs.insert(v);
                }
                if let Some(v) = callee_val
                    && uses.get(&v) == Some(&1)
                {
                    non_escaping_fn_refs.insert(v);
                }
            }
        }

        spawn_calls.push(SpawnCallInfo {
            is_unit,
            adapter_val,
            adapter_func,
            callee_val,
            callee_func,
            direct_adapter_indirect,
        });
    }

    // Record same-unit `RtOp::Spawn` direct edges.
    for info in &spawn_calls {
        if info.is_unit {
            continue;
        }
        if let Some(cal) = info.callee_func {
            summary
                .local_edges
                .insert(node_for(owner, module, root_func, cal));
            if module.functions[cal.index()].body.is_some() {
                worklist.push(cal);
            }
        }
        if let Some(ad) = info.adapter_func {
            if info.direct_adapter_indirect.is_some() {
                // Static same-unit spawn: walk the adapter's body skipping its
                // one known indirect dispatch to `callee_func` (already added above),
                // so unrelated escaping callables of the same signature don't
                // spuriously taint this unit.
                if let Some(ad_body) = &module.functions[ad.index()].body {
                    collect_adapter_non_dispatch_edges(
                        owner,
                        module,
                        root_func,
                        ad_body,
                        info.direct_adapter_indirect.unwrap(),
                        closures,
                        &mut summary,
                        worklist,
                    );
                }
            } else {
                // Dynamic same-unit spawn: follow the adapter as a local edge.
                summary
                    .local_edges
                    .insert(node_for(owner, module, root_func, ad));
                if module.functions[ad.index()].body.is_some() {
                    worklist.push(ad);
                }
            }
        } else if info.adapter_val.is_some() && info.callee_val.is_none() {
            // Unrecognized dynamic spawn: conservatively keep any FunctionRef escaping.
        }
    }

    // Walk instructions for direct calls, dynamic calls, escaping callables, and flow stages.
    for inst in &body.insts {
        match *inst {
            Inst::FunctionRef { result, function } => {
                if has_flow_stage {
                    // A flow stage runs its referenced functions in the same unit.
                    summary
                        .local_edges
                        .insert(node_for(owner, module, root_func, function));
                }
                if !non_escaping_fn_refs.contains(&result) {
                    let target = node_for(owner, module, root_func, function);
                    let sig = convention(
                        module,
                        module.functions[function.index()].signature,
                        closures,
                    );
                    summary.escaping.push((target, sig));
                    if module.functions[function.index()].body.is_some() {
                        worklist.push(function);
                    }
                }
            }
            Inst::DescriptorRef {
                result,
                function,
                spawn,
                ..
            } => {
                let target = node_for(owner, module, root_func, function);
                if spawn.is_some() {
                    spawn_entries
                        .insert((target.clone(), descriptor_identity_for(module, function)));
                }
                if uses.get(&result).copied().unwrap_or(0) > 0 {
                    let sig = convention(
                        module,
                        module.functions[function.index()].signature,
                        closures,
                    );
                    summary.escaping.push((target, sig));
                }
                if module.functions[function.index()].body.is_some() {
                    worklist.push(function);
                }
            }
            Inst::Call { call } => {
                let site = &body.calls[call.index()];
                match site.callee {
                    Callee::Direct(g) => {
                        summary
                            .local_edges
                            .insert(node_for(owner, module, root_func, g));
                        if module.functions[g.index()].body.is_some() {
                            worklist.push(g);
                        }
                    }
                    Callee::Indirect(_) | Callee::Closure(_) => {
                        let sig = convention(module, site.signature, closures);
                        summary.dynamic_calls.insert(sig);
                    }
                    Callee::Runtime(
                        RtOp::WriterAppend { .. }
                        | RtOp::WriterField { .. }
                        | RtOp::BuildStream { .. },
                    ) => {
                        if let Some(sig_id) = site.indirect_signature(module) {
                            let sig = convention(module, sig_id, closures);
                            summary.dynamic_calls.insert(sig);
                        }
                    }
                    Callee::PackExport(_) | Callee::Runtime(_) => {}
                }
            }
            _ => {}
        }
    }

    // Collect type hooks (`finalizer`, `clone`, `codec`, `key_codec`) for all
    // types referenced in this body (matching `FastReach::visit_shape_hooks`).
    let mut type_collector = TypeHookCollector::new(module);
    type_collector.visit_body(body);
    for hook in type_collector.hooks {
        summary
            .local_edges
            .insert(node_for(owner, module, root_func, hook));
        if module.functions[hook.index()].body.is_some() {
            worklist.push(hook);
        }
    }

    summary
}

#[allow(clippy::too_many_arguments)]
fn collect_adapter_non_dispatch_edges(
    owner: &Identity,
    module: &Module,
    root_func: FuncId,
    ad_body: &Body,
    skip_call: hirsel_core_ir::CallId,
    closures: &mut BTreeMap<TypeId, ContentHash>,
    summary: &mut NodeSummary,
    worklist: &mut Vec<FuncId>,
) {
    for inst in &ad_body.insts {
        if let Inst::Call { call } = *inst {
            if call == skip_call {
                continue;
            }
            let site = &ad_body.calls[call.index()];
            match site.callee {
                Callee::Direct(g) => {
                    summary
                        .local_edges
                        .insert(node_for(owner, module, root_func, g));
                    if module.functions[g.index()].body.is_some() {
                        worklist.push(g);
                    }
                }
                Callee::Indirect(_) | Callee::Closure(_) => {
                    let sig = convention(module, site.signature, closures);
                    summary.dynamic_calls.insert(sig);
                }
                _ => {}
            }
        }
    }
    let mut type_collector = TypeHookCollector::new(module);
    type_collector.visit_body(ad_body);
    for hook in type_collector.hooks {
        summary
            .local_edges
            .insert(node_for(owner, module, root_func, hook));
        if module.functions[hook.index()].body.is_some() {
            worklist.push(hook);
        }
    }
}

/// Collects all type hooks (`finalizer`, `clone`, `codec`, `key_codec`) reachable
/// from the types referenced in a single function body.
struct TypeHookCollector<'m> {
    module: &'m Module,
    types_seen: Vec<bool>,
    sigs_seen: Vec<bool>,
    pts_seen: Vec<bool>,
    hooks: BTreeSet<FuncId>,
}

impl<'m> TypeHookCollector<'m> {
    fn new(module: &'m Module) -> Self {
        Self {
            module,
            types_seen: vec![false; module.types.len()],
            sigs_seen: vec![false; module.signatures.len()],
            pts_seen: vec![false; module.pointees.len()],
            hooks: BTreeSet::new(),
        }
    }

    fn visit_body(&mut self, body: &Body) {
        for &slot in &body.slots {
            self.visit_place_ty(slot);
        }
        for addr in &body.addresses {
            self.visit_place_ty(addr.ty);
        }
        for &val_ty in &body.values {
            if let Ty::Ptr(pt) = val_ty {
                self.visit_pointee(pt);
            }
        }
        for call in &body.calls {
            self.visit_sig(call.signature);
            if let Callee::Runtime(op) = call.callee {
                self.visit_rtop(op);
            }
        }
        for inst in &body.insts {
            match inst {
                Inst::Drop { ty, .. }
                | Inst::Release { ty, .. }
                | Inst::CompactWidth { ty, .. } => self.visit_type(*ty),
                Inst::Alloc {
                    kind: AllocKind::Environment { ty } | AllocKind::Resource { ty, .. },
                    ..
                } => self.visit_type(TypeId(ty.0)),
                Inst::Alloc {
                    kind: AllocKind::Own { edge },
                    ..
                } => self.visit_field_ty(edge),
                Inst::Alloc {
                    place: AllocPlace::LentFrame(_),
                    ..
                } => {}
                Inst::DescriptorRef {
                    spawn: Some(spawn), ..
                } => {
                    self.visit_type(spawn.x);
                    self.visit_type(spawn.r);
                }
                _ => {}
            }
        }
    }

    fn visit_place_ty(&mut self, ty: PlaceTy) {
        match ty {
            PlaceTy::Declared(t) => self.visit_type(t),
            PlaceTy::Value(Ty::Ptr(pt)) => self.visit_pointee(pt),
            PlaceTy::Value(_) => {}
        }
    }

    fn visit_field_ty(&mut self, field: &hirsel_core_layout::FieldTy) {
        use hirsel_core_layout::RefVisit;
        struct V<'a, 'm>(&'a mut TypeHookCollector<'m>);
        impl RefVisit for V<'_, '_> {
            fn ty(&mut self, ty: hirsel_core_layout::TypeRef) {
                self.0.visit_type(TypeId(ty.0));
            }
            fn sig(&mut self, sig: hirsel_core_layout::SigRef) {
                self.0.visit_sig(SigId(sig.0));
            }
            fn pointee(&mut self, pt: hirsel_core_layout::PtRef) {
                self.0.visit_pointee(pt);
            }
        }
        field.for_each_ref(&mut V(self));
    }

    fn visit_type(&mut self, ty: TypeId) {
        let idx = ty.index();
        if idx >= self.types_seen.len() || self.types_seen[idx] {
            return;
        }
        self.types_seen[idx] = true;
        let shape = &self.module.types[idx];
        for hook in [shape.finalizer, shape.clone, shape.codec, shape.key_codec]
            .into_iter()
            .flatten()
        {
            self.hooks.insert(FuncId(hook.0));
        }
        use hirsel_core_layout::RefVisit;
        struct V<'a, 'm>(&'a mut TypeHookCollector<'m>);
        impl RefVisit for V<'_, '_> {
            fn ty(&mut self, ty: hirsel_core_layout::TypeRef) {
                self.0.visit_type(TypeId(ty.0));
            }
            fn sig(&mut self, sig: hirsel_core_layout::SigRef) {
                self.0.visit_sig(SigId(sig.0));
            }
            fn pointee(&mut self, pt: hirsel_core_layout::PtRef) {
                self.0.visit_pointee(pt);
            }
        }
        shape.for_each_ref(&mut V(self));
    }

    fn visit_sig(&mut self, sig: SigId) {
        let idx = sig.index();
        if idx >= self.sigs_seen.len() || self.sigs_seen[idx] {
            return;
        }
        self.sigs_seen[idx] = true;
        let s = &self.module.signatures[idx];
        for param in &s.params {
            if let Some(pt) = param.pointee() {
                self.visit_pointee(pt);
            }
            if let Some(ty) = param.row() {
                self.visit_type(ty);
            }
        }
        for &res in &s.results {
            if let Some(pt) = res.pt() {
                self.visit_pointee(pt);
            }
        }
        if let Some(dest) = s.dest {
            self.visit_type(dest);
        }
    }

    fn visit_pointee(&mut self, pt: PtId) {
        let idx = pt.index();
        if idx >= self.pts_seen.len() || self.pts_seen[idx] {
            return;
        }
        self.pts_seen[idx] = true;
        use hirsel_core_layout::RefVisit;
        struct V<'a, 'm>(&'a mut TypeHookCollector<'m>);
        impl RefVisit for V<'_, '_> {
            fn ty(&mut self, ty: hirsel_core_layout::TypeRef) {
                self.0.visit_type(TypeId(ty.0));
            }
            fn sig(&mut self, sig: hirsel_core_layout::SigRef) {
                self.0.visit_sig(SigId(sig.0));
            }
            fn pointee(&mut self, pt: hirsel_core_layout::PtRef) {
                self.0.visit_pointee(pt);
            }
        }
        self.module.pointees[idx].for_each_ref(&mut V(self));
    }

    fn visit_rtop(&mut self, op: RtOp) {
        match op {
            RtOp::Spawn { x, r }
            | RtOp::SpawnUnit { x, r }
            | RtOp::SpawnUnitOn { x, r }
            | RtOp::Transfer { x, r } => {
                self.visit_type(x);
                self.visit_type(r);
            }
            RtOp::Join { r } | RtOp::TryJoin { r } => self.visit_type(r),
            RtOp::ChannelNew { item }
            | RtOp::Send { item }
            | RtOp::TrySend { item }
            | RtOp::Receive { item }
            | RtOp::ReceiveUntil { item }
            | RtOp::TryReceive { item }
            | RtOp::LatestNew { item }
            | RtOp::LatestPublish { item }
            | RtOp::LatestRead { item }
            | RtOp::PostedNew { item }
            | RtOp::PostedPublish { item }
            | RtOp::PostedRead { item }
            | RtOp::PostedReadIfNewer { item }
            | RtOp::ConnNew { item }
            | RtOp::ConnSend { item }
            | RtOp::ConnTrySend { item }
            | RtOp::ConnReceive { item }
            | RtOp::ConnTryReceive { item }
            | RtOp::ConnReceiveUntil { item }
            | RtOp::SharedNew { item }
            | RtOp::SharedShare { item }
            | RtOp::SharedRelease { item }
            | RtOp::ReceiveRec { item }
            | RtOp::HeldNew { item }
            | RtOp::HeldTake { item }
            | RtOp::ResourceOrigin { item } => self.visit_type(item),
            _ => {}
        }
    }
}
