use super::*;

pub enum Linked {
    Built(BuildProduct),
    /// The stored objects (or debug rows) of these instances failed their
    /// check: the instances, how many objects this pass compiled, and its
    /// work counters.
    Damaged(Vec<Identity>, usize, crate::reach::ReachCounters),
}

#[allow(clippy::too_many_arguments)]
pub fn link_objects(
    entry_plan: &crate::native_entry::Plan<'_>,
    module_exports: &[&crate::PackExportDecl],
    objects: Vec<ObjectProduct>,
    link_archives: &crate::foreign_archive::LinkArchives,
    image: Option<&Store>,
    options: &NativeOptions,
    sources_digest: ContentHash,
    sources: impl FnOnce() -> io::Result<(
        std::sync::Arc<hirsel_core_ir::source::SourceMap>,
        Option<ContentHash>,
    )>,
    toolchain: ContentHash,
    recipe: crate::tool_inputs::LinkRecipe,
    closed_image: bool,
    mut counters: crate::reach::ReachCounters,
    record: impl FnOnce(ContentHash) -> io::Result<u64>,
    address: ContentHash,
    revisions: impl FnOnce() -> Result<BTreeMap<Identity, ContentHash>, NativeStop>,
    assembly: Option<link::Assembly>,
) -> Result<Linked, NativeStop> {
    let _ice = hirsel_core_ids::ice::enter(hirsel_core_ids::ice::Phase::Link, None);
    let objects = ObjectProduct::link_inputs(objects);
    let objects = objects.as_slice();
    let store = Store::cas(&options.cas)?;
    let expected_link = recipe.identity;
    let assembling = assembly.is_some();
    let recapture = || link::recapture_checked(options, expected_link, closed_image, assembling);
    // A development slab script depends on its host. A recipe assembly
    // carries its runtime and launches from its retained executable alone.
    let slab = match !assembling && slab::runs(options, entry_plan, link_archives) {
        true => match slab::host(&store, options, toolchain, &recipe) {
            Err(_) if !crate::tool_inputs::missing_recipe_inputs(&recipe).is_empty() => {
                slab::host(&store, options, toolchain, &recapture()?)?
            }
            result => result?,
        },
        false => None,
    };
    // The executable key includes the mode-specific lld options.
    let atom_executable = options.backend == Backend::Cranelift
        && !options.codegen.optimized()
        && !options.debug_lines
        && options.output_kind == OutputKind::Executable
        && options.coverage.is_none()
        && entry_plan.runs_in_atom_executable()
        && (options.standalone || link_archives.has_archives())
        && hirsel_core_layout::Target::from_triple(&options.target).is_some_and(|t| {
            match t.object_format() {
                hirsel_core_layout::ObjectFormat::Elf => true,
                hirsel_core_layout::ObjectFormat::MachO => false,
            }
        })
        && recipe.uses_hirsel_launcher(&options.link)
        && !crate::resident_link::trace_full();
    let link_mode = if options.codegen.optimized() {
        "release-link-gc-icf-source-points"
    } else if slab.is_some() {
        "development-slab"
    } else if atom_executable {
        "development-atom-executable"
    } else {
        "development-link-gc-O0"
    };
    let identities: Vec<_> = objects.iter().map(|o| o.identity).collect();
    let archive_pins: Vec<_> = link_archives.pins().collect();
    let build = link::build_key(
        (toolchain, recipe.identity, &identities, &archive_pins),
        sources_digest,
        options,
        link_mode,
    )?;
    // Every link key is bound to the remote builders whose content it used.
    let bind = |key| crate::remote::bind(options, key);
    let link_key = match (&assembly, &slab) {
        (Some(assembly), _) => assembly.key(options)?,
        (None, Some(prefix)) => bind(key("hirsel.core-slab.v2", &(build, entry_plan, prefix))?),
        (None, None) => bind(key("hirsel.core-executable.v11", &(build, entry_plan))?),
    };
    let slot_key = options.slot_key(link_key)?;
    let already_missed = assembly.as_ref().and_then(|a| a.early_miss) == Some(slot_key);
    let assembly = assembly.map(|assembly| assembly.identity);
    if options.output_kind == OutputKind::Module {
        return module::pack(
            entry_plan,
            module_exports,
            objects,
            options,
            sources,
            build,
            &store,
            counters,
            address,
            revisions,
        );
    }
    if options.output_kind == OutputKind::StaticLibrary {
        return archive::pack(
            entry_plan,
            objects,
            link_archives,
            options,
            sources_digest,
            sources,
            build,
            link_key,
            &store,
            &recipe,
            counters,
            address,
            revisions,
            assembly,
        );
    }
    let coverage = options
        .coverage
        .is_some()
        .then(|| {
            crate::native_object::join_coverage(objects.iter().map(|o| (o.store.as_ref(), o.key)))
        })
        .transpose()?
        .map(Arc::new);
    use crate::native_debug::detached::{NativeImage, slots};
    use crate::reach::StandaloneLink;
    let standalone = options.standalone && !entry_plan.is_place();
    let link_store = options.keep_image.then_some(&store);
    let cached = match link_store {
        Some(store) if !already_missed => slots::load(store.root(), slot_key)?,
        _ => None,
    };
    let (binary, linked) = if let Some(binary) = cached {
        counters = counters.image_hit(standalone);
        (binary, false)
    } else if let Some(prefix) = &slab {
        let _phase = crate::meter::trace::span("executable link");
        let _timing = crate::meter::law_report::span("link");
        let compiled = objects.iter().filter(|o| o.compiled).count();
        let ids = (sources_digest, address, build);
        let (sources, revisions) = (sources()?, revisions()?);
        let script = match slab::link(
            prefix,
            entry_plan,
            objects,
            options,
            sources,
            revisions,
            ids,
            &mut counters,
        )? {
            Ok(script) => script,
            Err(refused) => return Ok(Linked::Damaged(refused, compiled, counters)),
        };
        let private_variants = objects.iter().map(|o| o.private_variants).sum();
        // A slab program has no detached debug file (CS-1).
        let mut binary = NativeImage::new(Arc::new(script), Vec::new(), private_variants);
        slots::keep(link_store, slot_key, &mut binary)?;
        (binary, true)
    } else {
        let _phase = crate::meter::trace::span("executable link");
        let _timing = crate::meter::law_report::span("link");
        let (sources, sources_key) = sources()?;
        let temp = store.scratch()?;
        let entry = temp.path().join("entry.o");
        // The entry's and the described instances' revisions are a function
        // of the objects, so of the key: they are made only for a miss.
        let revisions: Vec<_> = revisions()?
            .into_iter()
            .map(|(identity, revision)| {
                (
                    hirsel_core_ir::revision_symbol(identity.digest()),
                    revision.0,
                )
            })
            .collect();
        let output = temp.path().join("program");
        let compiled = objects.iter().filter(|o| o.compiled).count();
        let recipe = if crate::tool_inputs::missing_recipe_inputs(&recipe).is_empty() {
            recipe
        } else {
            recapture()?
        };
        // The image objects are linked as their unit, prelinked here when no
        // unit is stored under their key; the rest are linked one by one.
        #[cfg(any(test, feature = "native-test-fixtures"))]
        let image = image.filter(|_| !SEPARATE_IMAGE.get());
        let target = hirsel_core_layout::Target::from_triple(&options.target)
            .ok_or_else(|| NativeStop::Link(format!("no link target {}", options.target)))?;
        let format = target.object_format();
        let elf = match format {
            hirsel_core_layout::ObjectFormat::Elf => true,
            hirsel_core_layout::ObjectFormat::MachO => false,
        };
        let mut rows = if options.debug_lines && elf {
            match link::load_debug_rows(objects)? {
                Ok(rows) => Some(rows),
                Err(refused) => return Ok(Linked::Damaged(refused, compiled, counters)),
            }
        } else {
            None
        };
        let image = image.filter(|_| elf && !atom_executable);
        let (in_image, separate): (Vec<&ObjectProduct>, Vec<&ObjectProduct>) =
            objects.iter().partition(|o| {
                image.is_some_and(|image| o.store.as_ref().is_some_and(|s| s.same_entries(image)))
            });
        // The objects' checked bytes, bundled only for lld (`link_input::Members`).
        let mut members: Vec<std::sync::Arc<[u8]>> = Vec::new();
        let unit = match image.filter(|_| !in_image.is_empty()) {
            None => None,
            Some(image) => {
                let identities: Vec<_> = in_image.iter().map(|o| o.identity).collect();
                let unit_key =
                    crate::image_unit::key(toolchain, &recipe, &options.target, &identities)?;
                // The unit and whether this link prelinked it, which a test reads.
                let (_unit, bytes, _prelinked) = match crate::image_unit::load(image, unit_key)? {
                    Some((unit, bytes)) => (unit, bytes, false),
                    None => match crate::image_unit::prelink_members(
                        image,
                        unit_key,
                        &recipe.linker,
                        &in_image,
                        format,
                        &mut counters,
                    )? {
                        Ok((unit, bytes)) => (unit, bytes, true),
                        Err(r) => return Ok(Linked::Damaged(r, compiled, counters)),
                    },
                };
                #[cfg(any(test, feature = "native-test-fixtures"))]
                UNIT.set(Some(ImageUnitRead {
                    key: unit_key,
                    store: image.clone(),
                    unit: _unit,
                    prelinked: _prelinked,
                }));
                members.push(bytes.into());
                Some(unit_key)
            }
        };
        let members = match link_input::object_members(&separate, &mut counters)? {
            Ok(objects) => {
                link_input::Members::new(members.into_iter().chain(objects).collect(), format)
            }
            Err(refused) => return Ok(Linked::Damaged(refused, compiled, counters)),
        };
        let mut inputs = vec![entry.clone()];
        // Each member is named by the key its bytes are a function of: the
        // unit by its key, an object by its identity and read check.
        let keys: Vec<_> = unit
            .iter()
            .map(|key| (*key, 0))
            .chain(separate.iter().map(|o| (o.identity, o.check)))
            .collect();
        let (runtime_sources, uses) =
            crate::native_entry::runtime_sources(&sources, sources_key, &members, &keys)?;
        let linked_sites = elf && options.codegen.optimized();
        let write_entry = || -> Result<Vec<u8>, NativeStop> {
            let _phase = crate::meter::trace::span("entry object");
            let bytes = entry_plan
                .emit(
                    &options.target,
                    &runtime_sources,
                    sources_digest,
                    &hirsel_core_ir::code_revision(address).0,
                    &build.0,
                    &revisions,
                    (linked_sites, uses, (&members, &keys)),
                )
                .map_err(|error| NativeStop::Link(format!("entry object: {error}")))?;
            std::fs::write(&entry, &bytes)?;
            Ok(bytes)
        };
        if let Some(debug_rows) = rows.as_deref() {
            inputs.push(link::emit_debug_object(
                debug_rows,
                &sources,
                entry_plan,
                &options.target,
                temp.path(),
            )?);
        }
        let incremental = !options.codegen.optimized()
            && !options.debug_lines
            && options.coverage.is_none()
            && crate::working_sets::serving()
            && !(standalone && crate::resident_link::trace_full());
        let route = std::cell::Cell::new(StandaloneLink::Full);
        let entry_bytes = write_entry()?;
        let atom_image = if atom_executable {
            atom_executable::link(
                target,
                toolchain,
                options,
                &recipe,
                link_archives,
                &store,
                &entry,
                &entry_bytes,
                &members,
            )?
        } else {
            None
        };
        let bytes = if let Some(image) = atom_image {
            route.set(StandaloneLink::Atoms);
            Some(image)
        } else if !incremental && !link_archives.has_archives() {
            let bundle = if linked_sites {
                link_input::Bundle::release_points(
                    members.into_vec(),
                    &entry_bytes,
                    &runtime_sources,
                    target,
                )?
            } else {
                members.into_bundle()?
            };
            link::link_bundled_once(
                bundle,
                inputs,
                options,
                &output,
                &recipe,
                linked_sites,
                recapture,
            )?
        } else {
            let release_bundle = linked_sites
                .then(|| {
                    link_input::Bundle::release_points(
                        members.iter().cloned(),
                        &entry_bytes,
                        &runtime_sources,
                        target,
                    )
                })
                .transpose()?;
            let link = |recipe: &crate::tool_inputs::LinkRecipe| {
                let mut inputs = inputs.clone();
                link_archives.append_link_inputs(
                    &mut inputs,
                    &members,
                    &options.runtime,
                    recipe,
                )?;
                inputs.push(options.runtime.clone());
                let incremental = incremental
                    .then(|| {
                        crate::resident_link::frame(
                            &entry_bytes,
                            &keys,
                            &members,
                            recipe,
                            &archive_pins,
                            options,
                        )
                    })
                    .transpose()?;
                if let Some((frame, objects)) = &incremental
                    && let Some(image) = crate::resident_link::patch(
                        *frame,
                        objects,
                        &inputs[1..],
                        recipe,
                        format,
                        &route,
                    )
                {
                    return Ok(Some(image));
                }
                let _phase = crate::meter::trace::span("full link");
                let bundle = match &release_bundle {
                    Some(bundle) => bundle,
                    None => members.bundle()?,
                }
                .path()?;
                inputs.insert(1, bundle.clone());
                crate::resident_link::full(
                    recipe,
                    &inputs,
                    &bundle,
                    &output,
                    (
                        options.codegen.optimized(),
                        options.debug_lines,
                        linked_sites,
                    ),
                    incremental,
                )
            };
            let linked = match link(&recipe) {
                Ok(image) => image,
                Err(first) => {
                    if matches!(first, NativeStop::Archive(_))
                        || crate::tool_inputs::missing_recipe_inputs(&recipe).is_empty()
                    {
                        return Err(first);
                    }
                    link(&recapture()?)?
                }
            };
            drop(members);
            linked
        };
        counters.link_patched = u64::from(route.get() == StandaloneLink::Patch);
        counters.standalone_link = standalone.then(|| route.get());
        let bytes = match bytes {
            Some(patched) => patched,
            None => Arc::new(std::fs::read(output)?),
        };
        crate::native_entry::check_linked_sites(&bytes).map_err(NativeStop::Link)?;
        let rows = match rows.take() {
            Some(rows) => rows,
            None => match link::load_debug_rows(objects)? {
                Ok(rows) => rows,
                Err(refused) => return Ok(Linked::Damaged(refused, compiled, counters)),
            },
        };
        let private_variants = objects.iter().map(|o| o.private_variants).sum();
        let mut binary = link::finalize_image(
            options.codegen.optimized() && elf,
            assembly.is_some(),
            bytes,
            &rows,
            &sources,
            sources_key,
            entry_plan.release_debug_sites,
            entry_plan.remarks,
            private_variants,
        )?;
        slots::keep(link_store, slot_key, &mut binary)?;
        (binary, true)
    };
    // The reach record names the link key; an output failure leaves both reusable.
    match record(link_key)? {
        0 => {}
        written => counters.record_bytes = written,
    }
    link::deliver(
        &binary,
        options,
        link_key,
        address,
        assembly,
        link::Work {
            compiled: objects.iter().filter(|o| o.compiled).count(),
            linked,
            coverage,
            reach: counters,
        },
    )
    .map(Linked::Built)
}
