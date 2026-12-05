//! Project the original Serve into the class helper. Only callers of a changed
//! member need private code identities. The ordinary factory keeps its closure.
use super::*;
use crate::code_admission::{AdmittedModule, AssemblyUnit, BodySource, ExportClosure};
use hirsel_core_ir::{Callee, Inst, Terminator};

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
    let units: BTreeMap<_, _> = serving
        .units
        .iter()
        .filter(|(_, u)| bodies.binary_search(&u.code.body.hash).is_ok())
        .map(|(id, u)| (id.clone(), stored(source, u)))
        .collect();
    let addresses = serving
        .addresses
        .iter()
        .filter(|(id, _)| units.contains_key(*id) || !serving.units.contains_key(*id))
        .map(|(id, address)| (id.clone(), *address))
        .collect();
    ExportClosure {
        units,
        addresses: Arc::new(addresses),
    }
}

fn stored(source: &Arc<BodySource>, unit: &AssemblyUnit<()>) -> AssemblyUnit<AdmittedModule> {
    AssemblyUnit {
        code: unit.code,
        values: unit.values.clone(),
        builtins: unit.builtins.clone(),
        dependencies: Vec::new(),
        annex: unit.annex.clone(),
        module: AdmittedModule::new(source.clone(), unit.code, unit.values.clone()),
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
    let mut project = |helper| {
        project_helper(
            helper,
            [main, preflight],
            placement,
            toolchain,
            serving,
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

fn project_helper(
    helper: Helper,
    [main, preflight]: [&Identity; 2],
    placement: &wire::Placement,
    toolchain: &[hirsel_core_ids::PackageId],
    serving: &ExportClosure<()>,
    source: &Arc<BodySource>,
    out: &mut ExportClosure<AdmittedModule>,
    (prior, next): (Option<&Helpers>, &mut Helpers),
) -> Result<Identity, NativeStop> {
    let factory = &placement.factory.identity;
    let predicate = |id: &Identity| {
        let checked = toolchain.binary_search(&id.definition.0.package).is_ok();
        [
            (Helper::Install, "class_install_projection"),
            (Helper::Prepare, "prepare_projection"),
        ]
        .into_iter()
        .find(|(_, name)| crate::placement::runner_member(&id.definition, name, checked))
        .map(|(role, _)| role == helper)
    };
    let by_address: BTreeMap<_, _> = serving.addresses.iter().map(|(id, at)| (*at, id)).collect();
    let mut callers = BTreeMap::<_, Vec<_>>::new();
    for (id, unit) in &serving.units {
        for dep in &unit.dependencies {
            callers.entry(*dep).or_default().push(id);
        }
    }
    let mut changed = BTreeSet::new();
    let mut pending = vec![main, factory];
    pending.extend(serving.units.keys().filter(|id| predicate(id).is_some()));
    while let Some(id) = pending.pop() {
        if changed.insert(id)
            && let Some(parents) = callers.get(&serving.addresses[id])
        {
            pending.extend(parents);
        }
    }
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
    let mut seen = BTreeSet::new();
    let addresses = Arc::make_mut(&mut out.addresses);
    addresses.extend(
        serving
            .addresses
            .iter()
            .filter(|(id, _)| !serving.units.contains_key(*id))
            .map(|(id, at)| (id.clone(), *at)),
    );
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
                    .filter_map(|at| by_address.get(at).copied()),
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
                &predicate,
                &changed,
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
    let added = bind_module(&mut module, &unit.annex, Some(&private_id.symbol()));
    let bound = binding::Bound::of(&unit.annex, Some(added));
    let map = binding::projected_sources(
        &BTreeMap::from([(private_id.clone(), Arc::new(bound))]),
        |_| true,
    )?;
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
    let flags = header
        .iter()
        .position(|&b| b == b')')
        .map(|end| &header[end + 1..])
        .and_then(|tail| {
            tail.windows(2)
                .position(|w| w == b"->")
                .map(|end| &tail[..end])
        })
        .ok_or(AdmissionError::Binding("invalid Serve callable header"))?;
    let waits = match flags {
        b"" | b"noalloc" => false,
        b"waits" | b"waits noalloc" => true,
        _ => return Err(AdmissionError::Binding("invalid Serve callable flags")),
    };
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
