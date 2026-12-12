//! Project the original Serve into the class helper. Only callers of a changed
//! member need private code identities. The ordinary factory keeps its closure.
use super::*;
use crate::code_admission::{AdmittedModule, AssemblyUnit, BodySource, ExportClosure};
use hirsel_core_ir::{Callee, Inst, Terminator};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Copy, Clone, PartialEq)]
enum Helper {
    Install,
    Prepare,
}
impl Helper {
    fn prefix(self) -> &'static str {
        match self {
            Self::Install => "$class_install$",
            Self::Prepare => "$prepare$",
        }
    }
}
#[path = "refuse_factory.rs"]
mod refusal;
use refusal::refuse_factory;

/// A class helper's projection of one changed member. A dev build keeps it
/// by its inputs, so the next build takes it without reading the member.
pub(super) struct Projected {
    code: BodyRef,
    module: Arc<hirsel_core_ir::Module>,
    annex: Arc<hirsel_core_ir::normal::Annex>,
    /// The identities the projected body calls or whose revision it carries.
    reached: Vec<Identity>,
    revisions: Vec<Identity>,
}

/// One generation of helper projections, by input key.
#[derive(Default)]
pub(crate) struct Helpers(BTreeMap<ContentHash, Arc<Projected>>);

fn private(id: &Identity, helper: Helper) -> Identity {
    let mut id = id.clone();
    id.definition.item_mut().name.insert_str(0, helper.prefix());
    id
}

/// Keep the ordinary factory and registration inputs lazy on the verified build path.
pub(super) fn ordinary(
    serving: &ExportClosure<()>,
    bodies: &[ContentHash],
    source: &Arc<BodySource>,
) -> ExportClosure<AdmittedModule> {
    let body_set: FxHashSet<ContentHash> = bodies.iter().copied().collect();
    let mut units = Vec::with_capacity(bodies.len());
    let mut addresses = Vec::with_capacity(bodies.len());
    let mut unit_iter = serving.units.iter().peekable();
    for (id, &address) in serving.addresses.iter() {
        while unit_iter.peek().is_some_and(|(uid, _)| *uid < id) {
            unit_iter.next();
        }
        if let Some(&(_, u)) = unit_iter.peek().filter(|(uid, _)| *uid == id) {
            unit_iter.next();
            if body_set.contains(&u.code.body.hash) {
                units.push((id.clone(), stored(source, u)));
                addresses.push((id.clone(), address));
            }
        }
    }
    // Both vectors follow serving identity order. The helper pass adds
    // builtin addresses for both ordinary and runtime projections.
    ExportClosure {
        units: units.into_iter().collect(),
        addresses: Arc::new(addresses.into_iter().collect()),
    }
}

fn stored(source: &Arc<BodySource>, unit: &AssemblyUnit<()>) -> AssemblyUnit<AdmittedModule> {
    AssemblyUnit {
        code: unit.code,
        values: unit.values.clone(),
        builtins: unit.builtins.clone(),
        dependencies: Vec::new(),
        builtin_identities: Vec::new(),
        has_pack_exports: unit.has_pack_exports,
        annex: unit.annex.for_source(source),
        module: AdmittedModule::new(source.clone(), unit.code, unit.values.clone()),
    }
}

struct ReverseCallers<'a> {
    ids: Vec<&'a Identity>,
    addr_to_idx: FxHashMap<ContentHash, usize>,
    offsets: Vec<u32>,
    edges: Vec<u32>,
}

impl<'a> ReverseCallers<'a> {
    fn build(serving: &'a ExportClosure<()>, out: &mut BTreeMap<Identity, ContentHash>) -> Self {
        let n = serving.units.len();
        let mut ids = Vec::with_capacity(n);
        let mut addr_to_idx = FxHashMap::with_capacity_and_hasher(n, Default::default());
        let mut units = serving.units.keys().peekable();
        for (id, &at) in serving.addresses.iter() {
            if let Some(unit) = units.next_if(|unit| *unit == id) {
                addr_to_idx.insert(at, ids.len());
                ids.push(unit);
            } else {
                out.insert(id.clone(), at);
            }
        }
        debug_assert_eq!(ids.len(), n);
        let mut counts = vec![0u32; n];
        let mut total = 0usize;
        for unit in serving.units.values() {
            for &dep in &unit.dependencies {
                if let Some(&callee) = addr_to_idx.get(&dep) {
                    counts[callee] += 1;
                    total += 1;
                }
            }
        }
        let mut offsets = Vec::with_capacity(n + 1);
        let mut sum = 0u32;
        for &c in &counts {
            offsets.push(sum);
            sum += c;
        }
        offsets.push(sum);
        let mut cursor = offsets[..n].to_vec();
        let mut edges = vec![0u32; total];
        for (caller, unit) in serving.units.values().enumerate() {
            for &dep in &unit.dependencies {
                if let Some(&callee) = addr_to_idx.get(&dep) {
                    let pos = cursor[callee] as usize;
                    cursor[callee] += 1;
                    edges[pos] = caller as u32;
                }
            }
        }
        Self {
            ids,
            addr_to_idx,
            offsets,
            edges,
        }
    }

    fn callers_of(&self, address: ContentHash) -> &[u32] {
        let Some(&idx) = self.addr_to_idx.get(&address) else {
            return &[];
        };
        let start = self.offsets[idx] as usize;
        let end = self.offsets[idx + 1] as usize;
        &self.edges[start..end]
    }
}

pub(super) fn project(
    main: &Identity,
    placement: &wire::Placement,
    toolchain: &[hirsel_core_ids::PackageId],
    serving: &ExportClosure<()>,
    source: &Arc<BodySource>,
    out: &mut ExportClosure<AdmittedModule>,
    retained: Option<&mut Helpers>,
) -> Result<[Identity; 3], NativeStop> {
    let mut checks = serving.units.keys().filter(|id| {
        crate::placement::runner_member(
            &id.definition,
            "prepare_preflight",
            toolchain.binary_search(&id.definition.0.package).is_ok(),
        )
    });
    let preflight = checks
        .next()
        .filter(|_| checks.next().is_none())
        .ok_or_else(|| {
            NativeStop::Entry("Place requires one checked Runner Prepare preflight".into())
        })?;
    let mut retained = retained;
    let prior = retained.as_deref_mut().map(std::mem::take);
    let mut next = Helpers::default();
    let callers = ReverseCallers::build(serving, Arc::make_mut(&mut out.addresses));
    // Both private helpers specialize the same predicates. They differ
    // only in the values substituted for those predicates.
    let predicate = |id: &Identity| {
        let checked = toolchain.binary_search(&id.definition.0.package).is_ok();
        [
            (Helper::Install, "class_install_projection"),
            (Helper::Prepare, "prepare_projection"),
        ]
        .into_iter()
        .find(|(_, name)| crate::placement::runner_member(&id.definition, name, checked))
        .map(|(role, _)| role)
    };
    let mut changed = BTreeSet::new();
    let mut pending = vec![main, &placement.factory.identity];
    pending.extend(serving.units.keys().filter(|id| predicate(id).is_some()));
    while let Some(id) = pending.pop() {
        if changed.insert(id) {
            for &caller_idx in callers.callers_of(serving.addresses[id]) {
                pending.push(callers.ids[caller_idx as usize]);
            }
        }
    }
    let mut project = |helper| {
        project_helper(
            helper,
            [main, preflight],
            placement,
            toolchain,
            serving,
            &callers,
            &changed,
            &|id| predicate(id).map(|role| role == helper),
            source,
            out,
            (prior.as_ref(), &mut next),
        )
    };
    let helpers = [
        project(Helper::Install)?,
        project(Helper::Prepare)?,
        preflight.clone(),
    ];
    if let Some(retained) = retained {
        *retained = next;
    }
    Ok(helpers)
}

#[expect(clippy::too_many_arguments, reason = "shared reverse-callgraph index")]
fn project_helper<'a>(
    helper: Helper,
    [main, preflight]: [&'a Identity; 2],
    placement: &wire::Placement,
    toolchain: &[hirsel_core_ids::PackageId],
    serving: &'a ExportClosure<()>,
    callers: &ReverseCallers<'a>,
    changed: &BTreeSet<&'a Identity>,
    predicate: &impl Fn(&Identity) -> Option<bool>,
    source: &Arc<BodySource>,
    out: &mut ExportClosure<AdmittedModule>,
    (prior, next): (Option<&Helpers>, &mut Helpers),
) -> Result<Identity, NativeStop> {
    let factory = &placement.factory.identity;
    let scope = key(
        "hirsel.place-helper-scope.v1",
        &(
            matches!(helper, Helper::Prepare),
            factory,
            toolchain,
            &changed,
        ),
    )?;
    let mut pending = vec![main];
    if matches!(helper, Helper::Prepare) {
        pending.push(preflight);
    }
    let mut seen = FxHashSet::default();
    let addresses = Arc::make_mut(&mut out.addresses);
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let unit = &serving.units[id];
        if !changed.contains(id) {
            if out.units.contains_key(id) {
                continue;
            }
            pending.extend(
                unit.dependencies
                    .iter()
                    .filter_map(|at| callers.addr_to_idx.get(at).map(|&i| callers.ids[i])),
            );
            addresses.insert(id.clone(), serving.addresses[id]);
            out.units.insert(id.clone(), stored(source, unit));
            continue;
        }
        let private_id = private(id, helper);
        let row_key = key(
            "hirsel.place-helper.v1",
            &(
                scope,
                id,
                unit.code.body.hash,
                unit.code.annex.hash,
                &unit.values,
            ),
        )?;
        let row = match prior.and_then(|prior| prior.0.get(&row_key)) {
            Some(row) => Arc::clone(row),
            None => Arc::new(project_member(
                helper,
                id,
                unit,
                &private_id,
                factory,
                predicate,
                changed,
                source,
            )?),
        };
        next.0.insert(row_key, Arc::clone(&row));
        for dep in &row.reached {
            if let Some((id, _)) = serving.units.get_key_value(dep) {
                pending.push(id);
            } else if let Some(&address) = serving.addresses.get(dep) {
                addresses.insert(dep.clone(), address);
            }
        }
        for carried in &row.revisions {
            if let Some(&address) = serving.addresses.get(carried) {
                addresses.insert(carried.clone(), address);
            }
        }
        addresses.insert(private_id.clone(), serving.addresses[id]);
        out.units.insert(
            private_id,
            AssemblyUnit {
                code: row.code,
                module: AdmittedModule::owned((*row.module).clone()),
                annex: crate::code_admission::AdmittedAnnex::decoded(Arc::clone(&row.annex)),
                values: unit.values.clone(),
                builtins: unit.builtins.clone(),
                dependencies: Vec::new(),
                builtin_identities: Vec::new(),
                has_pack_exports: row
                    .module
                    .functions
                    .iter()
                    .any(|f| f.pack_export && f.body.is_some()),
            },
        );
    }
    Ok(private(main, helper))
}

/// Project the changed member `id` of the Serve closure into `helper`.
#[expect(clippy::too_many_arguments, reason = "one member of a helper walk")]
fn project_member(
    helper: Helper,
    id: &Identity,
    unit: &AssemblyUnit<()>,
    private_id: &Identity,
    factory: &Identity,
    predicate: &impl Fn(&Identity) -> Option<bool>,
    changed: &BTreeSet<&Identity>,
    source: &BodySource,
) -> Result<Projected, NativeStop> {
    let mut module = source.read_module(&unit.code)?;
    let ids: Vec<_> = module
        .functions
        .iter()
        .map(|f| module.identity(f.instance))
        .collect();
    let annex = unit.annex.shared_from(source);
    let added = bind_module(&mut module, annex, Some(&private_id.symbol()));
    let bound = binding::Bound::of(annex, Some(added));
    let map =
        binding::projected_positions(&BTreeMap::from([(private_id.clone(), Arc::new(bound))]))?;
    // Capture revisions before specializing: the program observes the revision
    // of the checked source item through a StaticFn.
    let revisions = (0..ids.len())
        .map(|i| {
            let f = FuncId(i as u32);
            (f, module.revision_root(f))
        })
        .collect::<Vec<_>>();
    for row in 0..module.functions.len() {
        if module.functions[row].body.is_none() {
            continue;
        }
        if &ids[row] == factory {
            refuse_factory(&mut module, row, helper);
        } else {
            let body = module.functions[row].body.as_mut().unwrap();
            // The front emits unconsumed FunctionRefs to pin placement peers in
            // the admitted recipe. They have no value consumer in the helper.
            let used: BTreeSet<_> = body
                .insts
                .iter()
                .flat_map(|i| hirsel_core_ir::extent::operands(body, i).0)
                .chain(
                    (0..body.blocks.len())
                        .flat_map(|i| hirsel_core_ir::extent::terminator_uses(body, i)),
                )
                .collect();
            let mut selected = BTreeMap::new();
            for inst in &mut body.insts {
                if let Inst::FunctionRef { result, .. } = *inst
                    && !used.contains(&result.index())
                {
                    *inst = Inst::Const { result, bits: 0 };
                }
                if let Inst::Call { call } = *inst
                    && let c = &body.calls[call.index()]
                    && let Callee::Direct(f) = c.callee
                    && let Some(value) = predicate(&ids[f.index()])
                {
                    let [result] = c.results.get(&body.pools.values).unwrap() else {
                        return Err(NativeStop::Module("invalid class Install predicate".into()));
                    };
                    *inst = Inst::Const {
                        result: *result,
                        bits: u64::from(value),
                    };
                    selected.insert(*result, value);
                }
            }
            for (block, term) in body.blocks.iter_mut().zip(&mut body.terminators) {
                if let Terminator::Branch { condition, yes, no } = *term
                    && let Some(&value) = selected.get(&condition)
                {
                    *term = Terminator::Jump(if value { yes } else { no });
                    block.decision = false;
                }
            }
        }
    }
    let deps = normal::FastReach::with_visit(
        &module,
        FuncId(0),
        |_, _, _| {},
        |_| {},
        |reach| {
            reach
                .external_functions()
                .map(|f| &ids[f.index()])
                .collect::<Vec<_>>()
        },
    );
    let reached: Vec<Identity> = deps.into_iter().cloned().collect();
    let mut rename = BTreeSet::new();
    for (f, original) in module.functions.iter().zip(&ids) {
        if f.body.is_some() || changed.contains(original) {
            rename.insert(f.instance.index());
        }
    }
    for &row in &rename {
        module.instances[row]
            .definition
            .item_mut()
            .name
            .insert_str(0, helper.prefix());
    }
    let revisions: BTreeMap<_, _> = revisions
        .into_iter()
        .map(|(f, revision)| {
            (
                module.identity(module.functions[f.index()].instance),
                revision,
            )
        })
        .collect();
    let (encoded, annex, mut module) =
        normal::prepare_assembly(&module, FuncId(0), &map.positions());
    let mut carried = Vec::new();
    // Revision roots are emission metadata. Reidentify by the canonical
    // function's instance after normalizing the selected branches.
    for row in 0..module.functions.len() {
        let f = FuncId(row as u32);
        let name = module.identity(module.functions[row].instance);
        if let Some(revision) = revisions.get(&name) {
            carried.push(revision.identity().clone());
            module.descriptor_revisions.insert(f, revision.clone());
        }
    }
    module
        .bind_constants(|path| {
            unit.values
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, v)| (**v).clone())
        })
        .map_err(|path| NativeStop::Module(format!("missing class Install constant {path}")))?;
    let annex_bytes = annex.encode();
    let code = BodyRef::loose(
        ObjectRef {
            hash: encoded.hash(),
            len: encoded.bytes.len() as u64,
        },
        ObjectRef {
            hash: annex.hash(),
            len: annex_bytes.len() as u64,
        },
    );
    Ok(Projected {
        code,
        module: Arc::new(module),
        annex: Arc::new(annex),
        reached,
        revisions: carried,
    })
}

pub(super) fn serving_recipe_from_root(
    root: ContentHash,
    recipe: &Recipe,
    placement: &wire::Placement,
    module: &Module,
    annex: &Annex,
    budget: &Debit<'_>,
) -> Result<hirsel_mod::ServingRecipe, AdmissionError> {
    let descriptors = crate::placement::from_root(
        module,
        FuncId(0),
        |p| recipe.toolchain.binary_search(p).is_ok(),
        budget,
    )?
    .ok_or(AdmissionError::Binding("missing placement in Serve entry"))?;
    let pin = |descriptor: &crate::placement::Descriptor<'_>, address| {
        budget.allocation::<u8>(descriptor.name.len())?;
        Ok::<_, AdmissionError>(hirsel_mod::PinnedDescriptor {
            identity: descriptor.name.to_vec(),
            revision: hirsel_core_ir::code_revision(address),
        })
    };
    let main = recipe.serve().expect("checked Serve member");
    let parameters = annex
        .1
        .as_deref()
        .ok_or(AdmissionError::Binding("missing startup declaration"))?;
    // Placement admission requires the factory and Serve to have the same closed
    // callable type. Keep its PROG-9 header, with the original Serve definition.
    let header = descriptors[2]
        .name
        .strip_prefix(&[hirsel_core_ids::CODE_IDENTITY_VERSION])
        .and_then(|name| {
            name.strip_prefix(
                placement
                    .factory
                    .identity
                    .definition
                    .definition_identity()
                    .as_bytes(),
            )
        })
        .filter(|header| header.starts_with(b"("))
        .ok_or(AdmissionError::Binding(
            "invalid serving factory descriptor",
        ))?;
    let waits = serve_waits(header)?;
    let definition = main.identity.definition.definition_identity();
    budget.allocation::<u8>(1 + definition.len() + header.len())?;
    let mut name = vec![hirsel_core_ids::CODE_IDENTITY_VERSION];
    name.extend_from_slice(definition.as_bytes());
    name.extend_from_slice(header);
    let signature = |domain| {
        ContentHash::of_parts(
            domain,
            std::iter::once(main.signature.0.as_slice()).chain(
                parameters
                    .iter()
                    .flat_map(|p| [p.ty.as_bytes(), p.name.as_bytes()]),
            ),
        )
    };
    let install = hirsel_mod::InstallEntry {
        member: main.identity.digest(),
        signature: signature("hirsel.class-install-entry.v1"),
        waits,
        descriptor: hirsel_mod::PinnedDescriptor {
            identity: name,
            revision: hirsel_core_ir::code_revision(main.address),
        },
    };
    budget.allocation::<u8>(install.descriptor.identity.len())?;
    let prepare = hirsel_mod::InstallEntry {
        member: private(&main.identity, Helper::Prepare).digest(),
        signature: signature("hirsel.prepare-entry.v1"),
        waits,
        descriptor: install.descriptor.clone(),
    };
    Ok(hirsel_mod::ServingRecipe {
        root,
        prepare,
        install,
        registration: pin(&descriptors[0], placement.registration.address)?,
        schema: hirsel_mod::Descriptor {
            identity: descriptors[1].name,
            revision: Some(&hirsel_core_ir::code_revision(placement.schema.address).0),
        }
        .schema_fingerprint()
        .expect("pinned revision"),
        factory: pin(&descriptors[2], placement.factory.address)?,
    })
}

// PROG-9 parameter types can themselves contain tuples and callable headers.
fn serve_waits(header: &[u8]) -> Result<bool, AdmissionError> {
    let bad_header = AdmissionError::Binding("invalid Serve callable header");
    let Some(params) = header.strip_prefix(b"(") else {
        return Err(bad_header);
    };
    let mut depth = 1usize;
    for (i, &byte) in params.iter().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    let tail = &params[i + 1..];
                    let arrow = tail.windows(2).position(|w| w == b"->").ok_or(bad_header)?;
                    return match &tail[..arrow] {
                        b"" | b"noalloc" => Ok(false),
                        b"waits" | b"waits noalloc" => Ok(true),
                        _ => Err(AdmissionError::Binding("invalid Serve callable flags")),
                    };
                }
            }
            _ => {}
        }
    }
    Err(bad_header)
}

#[test]
fn serve_waits_reads_the_outer_callable_flags() {
    assert!(serve_waits(b"(core@1/places/Hub[String,(String,String)])waits->()").unwrap());
    assert!(!serve_waits(b"(StaticFn[fn(())waits->()])noalloc->()").unwrap());
    assert!(serve_waits(b"((u8,u8)waits->()").is_err());
    assert!(serve_waits(b"(())unknown->()").is_err());
}
