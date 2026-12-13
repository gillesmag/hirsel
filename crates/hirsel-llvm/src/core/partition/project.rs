//! A release partition apart from its unit: the module its bodies lower
//! from, numbered by the partition's content, with the unit's analyses of
//! what it holds. Lowering reads nothing else, so the projection is the
//! partition's key, and a partition of the same bodies over the same
//! libraries has the same key whichever unit it is cut from.
use super::*;
use hirsel_core_ids::{ContentHash, encoding::hash_fixed};
use hirsel_core_ir::renumber::{self, Renumber};

/// What a partition's lowering reads: its members' bodies first, then the
/// bodies it imports ([`imports`]), then every function they name, each row
/// those name in the order first named, and the unit's analyses of them.
/// Another function another partition defines keeps only that it has a body.
pub(super) struct Projection {
    pub(super) module: Module,
    pub(super) bodies: bodies::Bodies,
    parked: Vec<std::collections::BTreeSet<BlockId>>,
    pub(super) recipes: Vec<hirsel_core_layout::RecipeRow>,
    pub(super) analyses: Analyses,
    pub(super) roles: hirsel_core_ir::roles::Facts,
    /// The functions the partition lowers: the projection's first, its
    /// members then its imports ([`Analyses::imported`]).
    pub(super) members: Vec<bool>,
    pub(super) items: std::sync::Arc<[hirsel_core_ids::DefPath]>,
}

struct Rows {
    new: Vec<u32>,
    old: Vec<u32>,
}

impl Rows {
    fn new(len: usize) -> Self {
        Self {
            new: vec![u32::MAX; len],
            old: Vec::new(),
        }
    }

    fn get(&mut self, old: u32) -> u32 {
        let new = &mut self.new[old as usize];
        if *new == u32::MAX {
            *new = self.old.len() as u32;
            self.old.push(old);
        }
        *new
    }

    fn of(&self, old: u32) -> Option<u32> {
        Some(self.new[old as usize]).filter(|&new| new != u32::MAX)
    }
}

struct Intern {
    types: Rows,
    signatures: Rows,
    pointees: Rows,
    functions: Rows,
    statics: Rows,
    items: Rows,
}

impl Renumber for Intern {
    fn ty(&mut self, ty: TypeId) -> TypeId {
        TypeId(self.types.get(ty.0))
    }
    fn signature(&mut self, signature: SigId) -> SigId {
        SigId(self.signatures.get(signature.0))
    }
    fn pointee(&mut self, pointee: hirsel_core_ir::PtId) -> hirsel_core_ir::PtId {
        hirsel_core_layout::PtRef(self.pointees.get(pointee.0))
    }
    fn function(&mut self, function: FuncId) -> FuncId {
        FuncId(self.functions.get(function.0))
    }
    fn data(&mut self, data: StaticId) -> StaticId {
        StaticId(self.statics.get(data.0))
    }
    fn item(&mut self, item: ItemId) -> ItemId {
        ItemId(self.items.get(item.0))
    }
}

impl Projection {
    pub(super) fn new(
        module: &Module,
        analyses: &Analyses,
        roles: &hirsel_core_ir::roles::Facts,
        members: &[FuncId],
        sealed: &bodies::Bodies,
        scratch: std::fs::File,
    ) -> std::io::Result<Self> {
        let mut map = Intern {
            types: Rows::new(module.types.len()),
            signatures: Rows::new(module.signatures.len()),
            pointees: Rows::new(module.pointees.len()),
            functions: Rows::new(module.functions.len()),
            statics: Rows::new(module.statics.len()),
            items: Rows::new(module.items.len()),
        };
        let mut member = vec![false; module.functions.len()];
        for &f in members {
            member[f.index()] = true;
            map.function(f);
        }
        let imports = imports(module, analyses, &member, members, sealed)?;
        for &f in &imports {
            map.function(f);
        }
        let lowered = members.len() + imports.len();
        // No lowering reads another body than its own and its imports': the
        // others are declared from their signatures and analyses
        // ([`foreign_symbols`]).
        let mut bytes = Vec::new();
        let mut writer = bodies::Writer::new(scratch, lowered);
        let mut parked = Vec::with_capacity(lowered);
        for &member in members.iter().chain(&imports) {
            let mut body = sealed.read(member, &mut bytes)?;
            body.debug = Default::default();
            renumber::body(&mut map, &mut body);
            writer.append(Some(&body))?;
            parked.push(body.parked_returns);
        }
        drop(bytes);
        let descriptors = project_descriptors(module, analyses, &member, &mut map);
        let code_functions = map.functions.old.len();
        // Each function's rows, then each row's, until no row names another.
        let mut functions = Vec::new();
        let mut step_dispatch = Vec::new();
        let mut step_free = std::collections::BTreeMap::new();
        let mut instances = Rows::new(module.instances.len());
        let (mut types, mut signatures, mut pointees, mut statics, mut keys) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        loop {
            let before = (
                functions.len(),
                types.len(),
                signatures.len(),
                pointees.len(),
                statics.len(),
                keys.len(),
            );
            while functions.len() < map.functions.old.len() {
                let old = FuncId(map.functions.old[functions.len()]);
                let f = &module.functions[old.index()];
                let new = FuncId(functions.len() as u32);
                step_dispatch
                    .push(analyses.items.step_dispatch[old.index()].map(|free| map.function(free)));
                if let Some(free) = module.step_free.get(&old) {
                    step_free.insert(
                        new,
                        hirsel_core_ir::step_contexts::StepFree {
                            body: map.function(free.body),
                            dispatch: free.dispatch,
                        },
                    );
                }
                functions.push(Function {
                    instance: InstanceId(instances.get(f.instance.0)),
                    signature: map.signature(f.signature),
                    // Another partition's body: lowering reads only that it
                    // has one ([`foreign_symbols`]).
                    body: f.body.as_ref().map(|_| Body::default()),
                    versioned: f.versioned,
                    cold: f.cold,
                    pack_export: f.pack_export,
                });
            }
            while keys.len() < instances.old.len() {
                let mut key = module.instances[instances.old[keys.len()] as usize].clone();
                renumber::instance(&mut map, &mut key);
                keys.push(key);
            }
            while signatures.len() < map.signatures.old.len() {
                let mut signature =
                    module.signatures[map.signatures.old[signatures.len()] as usize].clone();
                renumber::signature(&mut map, &mut signature);
                signatures.push(signature);
            }
            while pointees.len() < map.pointees.old.len() {
                let mut pt = module.pointees[map.pointees.old[pointees.len()] as usize].clone();
                renumber::pointee(&mut map, &mut pt);
                pointees.push(pt);
            }
            while types.len() < map.types.old.len() {
                let row = &module.types[map.types.old[types.len()] as usize];
                let row = if row.numbered() {
                    let mut shape = Shape::clone(row);
                    renumber::shape(&mut map, &mut shape);
                    Row::new(shape)
                } else {
                    Row::clone(row)
                };
                types.push(row);
            }
            while statics.len() < map.statics.old.len() {
                let mut data = module.statics[map.statics.old[statics.len()] as usize].clone();
                renumber::data(&mut map, &mut data);
                statics.push(data);
            }
            let after = (
                functions.len(),
                types.len(),
                signatures.len(),
                pointees.len(),
                statics.len(),
                keys.len(),
            );
            if after == before {
                break;
            }
        }
        // Bodies and descriptors have named all their functions before the
        // row walk. Of the additional rows, only finalizers and step targets
        // can be entered implicitly. Clone and codec hooks are selected by the
        // front and invoked by ordinary calls. Keep their signature for type
        // identity, but a metadata-only reference is always a declaration,
        // whichever side of the library boundary defines it.
        let mut implicit = vec![false; functions.len()];
        for row in &types {
            if let Some(f) = row.finalizer {
                implicit[f.0 as usize] = true;
            }
        }
        for f in step_dispatch.iter().flatten() {
            implicit[f.index()] = true;
        }
        for free in step_free.values() {
            implicit[free.body.index()] = true;
        }
        for (i, function) in functions.iter_mut().enumerate().skip(code_functions) {
            if !implicit[i] {
                function.body = None;
            }
        }
        let order: Vec<FuncId> = map.functions.old.iter().map(|&f| FuncId(f)).collect();
        let mut sub = Module {
            items: map
                .items
                .old
                .iter()
                .map(|&i| module.items[i as usize].clone())
                .collect(),
            types,
            statics,
            signatures,
            pointees,
            instances: keys,
            functions,
            external_call_sites: module.external_call_sites,
            law_observation: module.law_observation,
            law_reach: module.law_reach.clone(),
            store_teardown: module.store_teardown,
            pack_module: module.pack_module,
            track_pack_owners: module.track_pack_owners,
            step_free,
            ..Module::default()
        };
        for (new, old) in order.iter().enumerate() {
            let new = FuncId(new as u32);
            if let Some(&code) = module.code_variants.get(old) {
                sub.code_variants.insert(new, code);
            }
            if let Some(root) = module.descriptor_revisions.get(old) {
                sub.descriptor_revisions.insert(new, root.clone());
            }
        }
        let recipes = hirsel_core_layout::compute(&sub.types).expect("producer layouts");
        let by = |values: &[bool]| order.iter().map(|f| values[f.index()]).collect::<Vec<_>>();
        let items = &analyses.items;
        let analyses = Analyses {
            items: Items {
                empty_scope_calls: false,
                function_symbols: order
                    .iter()
                    .map(|f| items.function_symbols[f.index()].clone())
                    .collect(),
                versioned: items.versioned.as_deref().map(by),
                step_dispatch,
                callback_sites: items
                    .callback_sites
                    .as_ref()
                    .map(|sites| sites.project(&order)),
                pending: Default::default(),
                release_sites: None,
                direct: BTreeSet::new(),
                inline_steps: Default::default(),
            },
            failures: failure::Failures {
                may_fail: by(&analyses.failures.may_fail),
                mechanical_drops: map
                    .types
                    .old
                    .iter()
                    .map(|&old| analyses.failures.drop_is_mechanical(TypeId(old)))
                    .collect(),
                constants: order
                    .iter()
                    .enumerate()
                    .map(|(new, old)| match new < lowered {
                        true => analyses.failures.constants[old.index()].clone(),
                        false => Vec::new(),
                    })
                    .collect(),
            },
            byte_scopes: members
                .iter()
                .chain(&imports)
                .enumerate()
                .filter_map(|(i, f)| {
                    analyses
                        .byte_scopes
                        .get(f)
                        .map(|rows| (FuncId(i as u32), rows.clone()))
                })
                .collect(),
            result_cases: analyses.result_cases.project(&order),
            inline: order
                .iter()
                .zip(&sub.functions)
                .map(|(f, row)| row.body.as_ref().and(analyses.inline[f.index()]))
                .collect(),
            noreturn: by(&analyses.noreturn),
            step_neutral: by(&analyses.step_neutral),
            call_layouts: hirsel_core_ir::native_layout::CallLayouts::new(&sub.types, &recipes),
            local_roles: None,
            descriptors,
            no_jump_tables: analyses.no_jump_tables,
            imported: (0..order.len())
                .map(|f| (members.len()..lowered).contains(&f))
                .collect(),
        };
        let items = std::sync::Arc::from(sub.items.clone());
        Ok(Self {
            members: (0..sub.functions.len()).map(|f| f < lowered).collect(),
            module: sub,
            bodies: writer.finish(),
            parked,
            recipes,
            analyses,
            roles: roles.project(&order),
            items,
        })
    }

    pub(super) fn symbols(&self) -> Vec<String> {
        let mut symbols = self.analyses.items.function_symbols.clone();
        symbols.sort_unstable();
        symbols.dedup();
        symbols
    }

    /// Everything lowering reads, by content: the projection's rows and
    /// bodies in its numbering, and the analyses of them.
    pub(super) fn key(&self, facts: bool) -> std::io::Result<ContentHash> {
        let module = &self.module;
        let analyses = &self.analyses;
        let items = &analyses.items;
        // Parked returns are native preparation, outside the body codec.
        let parked: Vec<_> = module
            .functions
            .iter()
            .enumerate()
            .map(|(i, function)| {
                function
                    .body
                    .as_ref()
                    .map(|body| self.parked.get(i).unwrap_or(&body.parked_returns))
            })
            .collect();
        let framed = module.fields_with_bodies(|id, scratch| {
            self.members[id.index()]
                .then(|| self.bodies.read(id, scratch))
                .transpose()
        });
        let inline: Vec<_> = analyses
            .inline
            .iter()
            .map(|policy| policy.map(|p| p as u8))
            .collect();
        let callbacks = items
            .callback_sites
            .as_ref()
            .map(|sites| sites.roles().collect::<Vec<_>>());
        let roles = facts.then(|| self.roles.consumed(module));
        let descriptors: Vec<_> = analyses
            .descriptors
            .refs
            .iter()
            .map(|&(_, function, identity, spawn)| (function, identity, spawn))
            .collect();
        hash_fixed(
            "hirsel.release-partition-input.v3",
            &(
                (
                    framed,
                    parked,
                    self.members.iter().filter(|&&m| m).count(),
                    &analyses.imported,
                    module.external_call_sites,
                    &module.descriptor_revisions,
                    module.law_observation,
                    module.law_reach.as_deref(),
                    module.store_teardown,
                    module.pack_module,
                    module.track_pack_owners,
                ),
                (
                    &items.function_symbols,
                    &items.versioned,
                    &items.step_dispatch,
                    &analyses.failures.may_fail,
                    &analyses.byte_scopes,
                    &analyses.result_cases,
                    inline,
                    &analyses.noreturn,
                    &analyses.step_neutral,
                    callbacks,
                    hirsel_core_ir::roles::FACTS_SCHEMA,
                    roles,
                    analyses.no_jump_tables,
                ),
                (descriptors, &analyses.descriptors.roots),
            ),
        )
    }
}

/// The bodies a partition imports for its always-inliner, in the order its
/// members first call them: each always-inline body another partition defines
/// that its members call directly and whose calls are only direct or runtime
/// leaf calls (excluding task/transfer entry generators). Imported bodies may
/// contain `Inst::Step`, preserving exact per-partition release sites and step
/// charges without duplicating or dropping steps. Each is lowered
/// `available_externally` ([`Linkage::AvailableExternally`]) beside the
/// members, so a call into another partition inlines as one within it does,
/// and the defining partition's body serves every call the inliner leaves.
/// An import holds nothing a partition defines once for the unit: no
/// descriptor, level variant, step dispatch or pack export, and is not
/// transitively expanded into further imports.
fn imports(
    module: &Module,
    analyses: &Analyses,
    member: &[bool],
    members: &[FuncId],
    sealed: &bodies::Bodies,
) -> std::io::Result<Vec<FuncId>> {
    let described: BTreeSet<usize> = analyses
        .descriptors
        .refs
        .iter()
        .flat_map(|&(holder, function, _, _)| [holder, function.index()])
        .collect();
    let candidate = |f: FuncId| {
        let i = f.index();
        let function = &module.functions[i];
        !member[i]
            && function.body.is_some()
            && analyses.inline[i] == Some(Inline::Always)
            && !function.cold
            && !function.pack_export
            && !analyses.items.is_versioned(f)
            && analyses.items.step_dispatch[i].is_none()
            && !module.step_free.contains_key(&f)
            && !module.descriptor_revisions.contains_key(&f)
            && !described.contains(&i)
    };
    let mut seen = vec![false; module.functions.len()];
    let mut imports = Vec::new();
    let mut bytes = Vec::new();
    for &f in members {
        let body = sealed.read(f, &mut bytes)?;
        for call in &body.calls {
            let Callee::Direct(callee) = call.callee else {
                continue;
            };
            if std::mem::replace(&mut seen[callee.index()], true) || !candidate(callee) {
                continue;
            }
            let callee_body = sealed.read(callee, &mut bytes)?;
            let leaf_calls = callee_body.calls.iter().all(|call| match call.callee {
                Callee::Direct(target) => target != callee,
                Callee::Runtime(op) => !matches!(
                    op,
                    RtOp::Spawn { .. }
                        | RtOp::SpawnUnit { .. }
                        | RtOp::SpawnUnitOn { .. }
                        | RtOp::Transfer { .. }
                ),
                Callee::Indirect(_) | Callee::Closure(_) | Callee::PackExport(_) => false,
            });
            if leaf_calls {
                imports.push(callee);
            }
        }
    }
    Ok(imports)
}

/// The unit's descriptor references a partition defines ([`Descriptors::refs`])
/// in the projection's numbering, once each and ordered by content: by
/// descriptor symbol, identity bytes and spawn entry. The unit already names
/// every reference to one symbol by one function ([`Descriptors::new`]). Each
/// reference's holder is a member: the body holding it, or else the member
/// it describes.
fn project_descriptors(
    module: &Module,
    analyses: &Analyses,
    member: &[bool],
    map: &mut Intern,
) -> Descriptors {
    let unit = &analyses.descriptors;
    let mut refs: Vec<_> = unit
        .refs
        .iter()
        .filter(|&&(holder, function, _, _)| member[holder] || member[function.index()])
        .map(|&(holder, function, identity, spawn)| {
            let name = module
                .descriptor_symbol(function, &analyses.items.function_symbols[function.index()]);
            let bytes = module.statics[identity.index()].literal_bytes();
            let spawn_key = spawn.map(|spawn| module.spawn_key(spawn));
            let holder = if member[holder] {
                FuncId(holder as u32)
            } else {
                function
            };
            (
                (name, bytes, spawn_key),
                (holder, function, identity, spawn),
            )
        })
        .collect();
    refs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    refs.dedup_by(|a, b| a.0 == b.0);
    let mut roots = std::collections::BTreeMap::new();
    let refs = refs
        .into_iter()
        .map(|(_, (holder, function, identity, spawn))| {
            let holder = map.functions.of(holder.0).expect("a holder is a member") as usize;
            let described = map.function(function);
            roots
                .entry(described)
                .or_insert_with(|| unit.roots[&function].clone());
            let spawn = spawn.map(|spawn| SpawnTypes {
                x: map.ty(spawn.x),
                r: map.ty(spawn.r),
            });
            (holder, described, map.data(identity), spawn)
        })
        .collect();
    Descriptors { refs, roots }
}
