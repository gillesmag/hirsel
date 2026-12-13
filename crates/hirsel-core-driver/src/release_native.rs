//! Release emission for a program over its separately lowered std.
//! The release unit holds the program's own bodies and the library instances
//! the std side does not hold; the std side's exports stay declarations, with
//! their small bodies lent `available_externally` so the whole-program pipeline
//! can inline them. After cleanup, each definition's release tail runs alone
//! and is held in the content store under the key of its part at that cut
//! (`module_key`, a walk of the part's IR in memory, with the linkage facts the
//! part does not keep), so an edit reruns only the tails whose input changed.
//! Each out-of-line definition is then a part keyed by its own IR and the code
//! generator's settings; one code generation covers every part not already
//! held, and its object is cut per part. An unchanged definition is generated
//! once, whichever program and build reached it.
use super::*;
use hirsel_core_ids::dev_diag::DevDiag;
#[path = "release_partitioning.rs"]
mod partitioning;
#[path = "release_native/parts.rs"]
mod parts;
use super::{recipe_build::Unit, std_release::StdSide};
use hirsel_core_ir::FuncId;
#[cfg(any(test, feature = "native-test-fixtures"))]
pub use partitioning::{
    PARTITION_PEAK, RELEASE_BUDGET, RELEASE_JOBS, RELEASE_LOWERED, RELEASE_PARTITION, RELEASE_PEAK,
};
pub(crate) use partitioning::{compute_partition_workers, std_module_workers};
use partitioning::{partition_bound, program_workers};
#[cfg(any(test, feature = "native-test-fixtures"))]
use parts::PARTS_SCHEMA;
#[cfg(any(test, feature = "native-test-fixtures"))]
pub use parts::TAIL_FIXTURES;
use parts::{Generation, Held, Joined, Parts, load_parts};
use serde::{Deserialize, Serialize};

/// The release unit's key: its inputs and the role facts each unit consumed.
fn unit_key(
    inputs: &impl serde::Serialize,
    consumed: &[&[hirsel_core_ir::roles::BodyFacts]],
) -> io::Result<ContentHash> {
    use sha2::{Digest, Sha256};

    struct DigestWriter(Sha256);

    impl io::Write for DigestWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // Hash the canonical record once, then frame its fixed-size digest.
    // The buffer stays the same size regardless of the encoded unit's size.
    let mut writer = io::BufWriter::new(DigestWriter(Sha256::new()));
    let fields = (hirsel_core_ir::roles::FACTS_SCHEMA, consumed, inputs);
    encoding::write_fixed(&mut writer, &fields)?;
    let digest = writer
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .0
        .finalize();
    Ok(ContentHash::of_parts(
        "hirsel.core-release-unit.v9",
        [digest.as_slice()],
    ))
}

/// The checked release unit selected by a publication's code-generation inputs.
/// Link-only settings (including the standalone Place allowance) do not change it.
#[derive(Serialize, Deserialize)]
struct ReleaseUnit {
    parts: ContentHash,
    closed_image: bool,
    launch_digest_unused: bool,
    private_variants: usize,
}

/// Whether a stored payload is a release unit's record.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn is_unit_record(payload: &[u8]) -> bool {
    decode::<Parts>(payload).is_some_and(|r| r.schema == PARTS_SCHEMA)
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn join_modules(
    entry: &Identity,
    reached: &[Identity],
    modules: Vec<Cow<'_, Module>>,
    root: impl Fn(&Identity) -> FuncId,
) -> Result<(Module, FuncId), NativeStop> {
    let roots = modules
        .iter()
        .enumerate()
        .map(|(unit, module)| {
            if let Some(identity) = reached.get(unit) {
                return (identity.clone(), root(identity));
            }
            let (i, f) = module
                .functions
                .iter()
                .enumerate()
                .find(|(_, f)| f.body.is_some())
                .expect("reached variant");
            (module.identity(f.instance), FuncId(i as u32))
        })
        .collect::<Vec<_>>();
    let units = modules
        .into_iter()
        .zip(&roots)
        .map(|(module, (identity, function))| (identity, module, *function))
        .collect::<Vec<_>>();
    hirsel_core_materialize::join_units(units, entry).map_err(|message| NativeStop::Emit {
        definition: entry.definition.clone(),
        message,
    })
}

#[allow(clippy::too_many_arguments)]
fn emit_release_image(
    instance: &Identity,
    reached: &[Identity],
    body_identities: &[ContentHash],
    (mut joined, entry_function): (Module, FuncId),
    entered: &[Identity],
    options: &NativeOptions,
    runtime: ContentHash,
    store: &Store,
    closed_executable: bool,
    std: &StdSide,
    memory: Option<(crate::assembly_memory::Probe, u64)>,
    spool: &super::object_product::Spool,
) -> Result<(ReleaseUnit, Parts, Vec<Held>), NativeStop> {
    let phase = crate::meter::trace::span("release plan program partitions");
    joined.external_call_sites = !options.foreign_grants.is_empty();
    joined.law_observation = options.recording;
    joined.track_pack_owners = options.output_kind != hirsel_core_layout::OutputKind::Executable;
    joined.pack_module = options.output_kind == hirsel_core_layout::OutputKind::Module;
    joined.store_teardown = options.store_teardown;
    joined.coverage = options.coverage.clone();
    let _context = hirsel_guard::process_memory_context(format_args!(
        "building the release image of {}",
        instance.definition.0.name
    ));
    // The bodies a program imports shape its code, so they key its parts.
    let lent_key = std.lent_key();
    let std_key = std.key;
    let summaries = &std.summaries;
    let entry = &instance.definition;
    let compiler = options.compiler.0;
    let llvm = crate::tool_inputs::llvm_library()?;
    // A program beside its separately lowered std does not hold every body
    // that writes a blob's `W`, so its widths stay dynamic (the width
    // contract).
    // In a launched executable every code pointer comes from a function or
    // descriptor reference in the image: the launcher supplies only
    // capabilities, and spawn, flow, cleanup and the task entry adapters
    // call back into the same image. Drop glue calls finalizers by type.
    // The std's step summaries stand for the bodies the program calls in it.
    // A Place executable's launcher also enters its activation and factory,
    // and a contained module's guest its import targets.
    let mut roots = vec![entry_function];
    for identity in entered {
        let function = joined
            .functions
            .iter()
            .position(|f| f.body.is_some() && &joined.identity(f.instance) == identity)
            .ok_or_else(|| NativeStop::Emit {
                definition: identity.definition.clone(),
                message: "the image lacks a function its launcher or a guest enters".into(),
            })?;
        roots.push(FuncId(function as u32));
    }
    let planner_roots = (closed_executable && !joined.external_call_sites).then_some(&roots[..]);
    hirsel_core_ir::residue::specialize(&mut joined, planner_roots);
    let recipes = {
        let _ice = hirsel_core_ids::ice::enter(hirsel_core_ids::ice::Phase::Layout, Some(entry));
        hirsel_core_layout::compute(&joined.types).map_err(|e| NativeStop::Emit {
            definition: entry.clone(),
            message: format!("{e:?}"),
        })?
    };
    hirsel_core_ir::extent::specialize_view_results(&mut joined, &recipes);
    if closed_executable && !joined.external_call_sites && joined.coverage.is_none() {
        hirsel_core_ir::called::retain(&mut joined, roots.clone());
    }
    let contained =
        closed_executable && hirsel_core_ir::step_contexts::self_contained_over(&joined, summaries);
    if contained {
        hirsel_core_ir::step_contexts::specialize_over(&mut joined, &roots, summaries);
    }
    // Owned network waits give their task's stack back where every frame
    // down to them, from a spawned task's entry, is represented
    // (returnable.rs). The rule reads only the unit's bodies: the variants are
    // called only from represented frames and the rewritten spawn entries,
    // and every other caller, foreign or not, keeps the stackful bodies, so it
    // holds however the image is linked or launched.
    // A capture build keeps every wait stackful (docs/capture-build.md).
    if !options.capture && !DevDiag::DisableReturnable.is_set() {
        let applied = hirsel_core_ir::returnable::apply(&mut joined);
        if DevDiag::ReturnableReport.is_set() {
            eprint!("{}", hirsel_core_ir::returnable::report(&joined, &applied));
        }
    }
    // The separate result cleanup is considered when selecting the entry plan.
    let launch_digest_unused =
        contained && !hirsel_core_ir::step_contexts::uses_launch_digest(&joined, &roots, summaries);
    let private_variants = joined
        .code_variants
        .keys()
        .filter(|f| joined.functions[f.index()].body.is_some())
        .count();
    #[cfg(any(test, feature = "native-test-fixtures"))]
    if let Some(pass) = super::RELEASE_PASS.get() {
        pass(&mut joined);
    }
    hirsel_core_ir::residue::version(&mut joined);
    // The capture rewrite is the last pass: its sites and homes are named in
    // the bodies every other pass has finished (docs/capture-build.md). The
    // revision was taken before any of them, over the checked code.
    if options.capture {
        hirsel_core_ir::capture::apply(&mut joined).map_err(|message| NativeStop::Emit {
            definition: entry.clone(),
            message,
        })?;
    }
    let modules = [joined];
    let refs = [&modules[0]];
    // The checked body keys identify the source-neutral published modules.
    // All shape-owner modules used by generic materialization are in this
    // ordered closure. Entry and compiler identify the deterministic callable
    // preparation above, including appended private units.
    let facts_key = crate::native_facts::key(
        compiler,
        entry,
        body_identities,
        reached,
        std::slice::from_ref(&std_key),
        contained,
    )?;
    // The facts are read off the rewritten bodies.
    let facts_key = if options.capture {
        crate::native::key(
            "hirsel.native-program-facts.v2",
            &(facts_key, hirsel_core_ir::capture::KEY_TAG),
        )?
    } else {
        facts_key
    };
    let crate::native_facts::ProgramFacts { facts, consumed } =
        crate::native_facts::get(store, facts_key, &refs, &[])?;
    let target =
        hirsel_core_layout::Target::from_triple(&options.target).expect("supported native target");
    let generator = (
        options.codegen,
        compiler,
        llvm,
        &options.target,
        runtime,
        options.logical_charge_report.is_some(),
    );
    let module = &modules[0];
    // The checked module's codec omits fields added by native preparation.
    let parked_returns = module
        .functions
        .iter()
        .enumerate()
        .filter_map(|(index, function)| {
            let body = function.body.as_ref()?;
            (!body.parked_returns.is_empty()).then_some((index, &body.parked_returns))
        })
        .collect::<Vec<_>>();
    let bound = partition_bound(module.pack_module);
    let inputs = (
        &generator,
        !hirsel_llvm_lazy::core::facts_enabled(),
        bound,
        (instance, entered),
        closed_executable,
        options.output_kind,
        std_key,
        lent_key,
        module,
        (
            module.external_call_sites,
            module.law_observation,
            module.store_teardown,
            &module.descriptor_revisions,
            parked_returns,
        ),
        (
            &module.coverage,
            module.coverage_rebound.as_deref(),
            &module.coverage_moved,
        ),
    );
    let consumed_facts = consumed.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let unit = unit_key(&inputs, &consumed_facts)?;
    drop(consumed_facts);
    // The map fragment of the module, which a coverage build generates whole.
    let fragment = hirsel_core_ir::coverage::fragment(module).map_err(NativeStop::Coverage)?;
    drop(consumed);
    // The Core modules and facts are read only until the unit is lowered.
    let mut core = Some((modules, facts));
    // Every part, whichever program reached it, is in the content store.
    let shared = store;
    let remote = crate::remote::for_build(options);
    let emit = |message: String| NativeStop::Emit {
        definition: entry.clone(),
        message,
    };
    let generation = Generation {
        generator: &generator,
        coverage: (fragment.as_ref())
            .map(|f| crate::native::key("hirsel.core-release-part-coverage.v1", f))
            .transpose()?,
        fragment,
        shared,
        spool,
        remote: remote.as_deref(),
    };
    // A set: the order entries were reached in, or which of them is the
    // root, changes no partition's bytes, so it changes no key.
    let exports: Vec<String> = std::iter::once(instance)
        .chain(entered)
        .map(Identity::symbol)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let printed = DevDiag::LlvmPrintedOracle.is_set();
    let cached = if printed {
        None
    } else {
        load_parts(store, spool, unit, false)?
    };
    drop(phase);
    let _phase = crate::meter::trace::span("release generate program partitions");
    let (record, held) = match cached {
        Some(hit) => hit,
        None => {
            let ([module], facts) = core.take().expect("the Core unit is not yet lowered");
            // A partition's bytes are a function of its lowering input, the
            // generator, whether the image is closed, and which of its
            // functions the image exports (which keep default visibility). The
            // root entry reaches a partition only through `exports`, and
            // another Place's partition of the same bodies has the same key.
            let partition_key = |partition: &hirsel_llvm_lazy::ReleasePartition<'_>| {
                partition
                    .key
                    .map(|input| {
                        crate::native::key(
                            "hirsel.core-release-partition.v6",
                            &(
                                &generator,
                                partition.exported(&exports),
                                closed_executable,
                                input,
                            ),
                        )
                    })
                    .transpose()
            };
            crate::working_sets::release_unused_pages();
            let hirsel_jobs = hirsel_guard::jobs();
            let schedule = program_workers(bound);
            // The partitions lowering now, which share the jobs.
            let running = std::sync::atomic::AtomicUsize::new(0);
            let peak = std::sync::atomic::AtomicUsize::new(0);
            let lent = std::sync::Mutex::new(None::<std::sync::Arc<Vec<u8>>>);
            let reused_partitions = std::sync::atomic::AtomicUsize::new(0);
            let lowered_partitions = std::sync::atomic::AtomicUsize::new(0);
            let trace = module.pack_module && crate::meter::trace::enabled();
            let partition = |partition: hirsel_llvm_lazy::ReleasePartition<'_>| {
                let start = trace.then(std::time::Instant::now);
                let index = partition.index;
                let key = partition_key(&partition)?;
                if let Some(key) = key
                    && let Some(hit) = load_parts(store, spool, key, true)?
                {
                    if let Some(start) = start {
                        eprintln!(
                            "hirsel-llvm-partition {index} hit {}",
                            start.elapsed().as_nanos()
                        );
                    }
                    reused_partitions.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return Ok::<_, NativeStop>(hit);
                }
                lowered_partitions.fetch_add(
                    usize::from(key.is_some()),
                    std::sync::atomic::Ordering::Relaxed,
                );
                // Only the whole-program pipeline consumes lent bodies. The
                // partition pipeline inlines its own projected imports.
                let projected = partition.uses_projected_imports();
                let bytes = if projected {
                    None
                } else {
                    // Coverage partitions lower from the whole unit. Share
                    // the buffer across them as in a whole-program build.
                    let mut lent = lent.lock().unwrap_or_else(|e| e.into_inner());
                    Some(match &*lent {
                        Some(bytes) => bytes.clone(),
                        None => lent.insert(std::sync::Arc::new(std.lent_bytes()?)).clone(),
                    })
                };
                let lend = match bytes.as_deref() {
                    Some(bytes) if !bytes.is_empty() => hirsel_llvm_lazy::Lend::Borrow(bytes),
                    _ => hirsel_llvm_lazy::Lend::None,
                };
                let beside = running.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let new_peak = (cfg!(test) || memory.is_some())
                    && peak.fetch_max(beside, std::sync::atomic::Ordering::SeqCst) < beside;
                // Share CPUs among the pipelines actually running. A cache
                // hit never takes a share, even when the plan is wide.
                let jobs = (hirsel_jobs / beside).max(1);
                let jobs = if projected || options.coverage.is_some() {
                    jobs.min(partition.codegen_jobs)
                } else {
                    jobs
                } as u32;
                let generated = partition
                    .lower()
                    .map_err(emit)
                    .and_then(|(lowered, sites)| {
                        if new_peak && let Some((probe, bytes)) = &memory {
                            let active = running.load(std::sync::atomic::Ordering::SeqCst);
                            probe.sample("lowering", active, *bytes);
                        }
                        generation
                            .parts(
                                |held| lowered.emit(options.codegen, &exports, jobs, held, lend),
                                &emit,
                            )
                            .map(|parts| (parts, sites))
                    });
                running.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                let ((mut record, held), sites) = generated?;
                if let Some(start) = start {
                    eprintln!(
                        "hirsel-llvm-partition {index} miss {} {} {}",
                        start.elapsed().as_nanos(),
                        held.len(),
                        held.iter().filter(|part| part.compiled).count()
                    );
                }
                record.sites = sites.sites;
                record.debug_sites = sites.debug_sites;
                if let Some(key) = key {
                    store.put_keyed_value(key, &record)?;
                }
                Ok((record, held))
            };
            let made = hirsel_llvm_lazy::lower_release(
                module,
                &instance.definition.0.package,
                &facts[0],
                target,
                options.logical_charge_report.is_some(),
                closed_executable,
                bound,
                schedule,
                || tempfile::tempfile_in(store.root()),
                &partition,
            );
            let lowered = lowered_partitions.into_inner();
            crate::meter::trace::count("LLVM partitions lowered", lowered as u64);
            crate::meter::trace::count(
                "LLVM partitions reused",
                reused_partitions.into_inner() as u64,
            );
            #[cfg(any(test, feature = "native-test-fixtures"))]
            RELEASE_LOWERED.set(RELEASE_LOWERED.get() + lowered);
            #[cfg(any(test, feature = "native-test-fixtures"))]
            RELEASE_PEAK.set(RELEASE_PEAK.get().max(peak.into_inner()));
            let mut joined = Joined::default();
            for (record, held) in made.map_err(|stop| match stop {
                hirsel_llvm_lazy::ReleaseStop::Lower(message) => emit(message),
                hirsel_llvm_lazy::ReleaseStop::Partition(stop) => stop,
            })? {
                joined.add(record, held);
            }
            let (mut record, held) = joined.finish();
            record.remarks.sort_unstable();
            store.put_keyed_value(unit, &record)?;
            (record, held)
        }
    };
    Ok((
        ReleaseUnit {
            parts: unit,
            closed_image: contained,
            launch_digest_unused,
            private_variants,
        },
        record,
        held,
    ))
}

fn emitted(
    instance: &Identity,
    shared: &Store,
    unit: ReleaseUnit,
    record: Parts,
    held: Vec<Held>,
) -> Emitted {
    let mut private_variants = unit.private_variants;
    let Parts {
        sites,
        debug_sites,
        remarks,
        ..
    } = record;
    let objects = held
        .into_iter()
        .map(|part| {
            let mut object = ObjectProduct::staged(
                (instance.clone(), part.key),
                shared,
                part.bare,
                part.range,
                part.debug,
                part.compiled,
            );
            object.private_variants = std::mem::take(&mut private_variants);
            object
        })
        .collect();
    Emitted {
        objects,
        closed_image: unit.closed_image,
        launch_digest_unused: unit.launch_digest_unused,
        release_sites: sites,
        release_debug_sites: debug_sites,
        remarks,
    }
}

/// The release objects of `units`, which hold `entry`'s closure apart from
/// the exports of `std`, over `std`: the program's image parts and the std's
/// objects. `closed_executable`: the hirsel launcher alone enters the image,
/// at `entry` and, for a Place, at each of `entered`.
pub(super) fn release_objects(
    units: BTreeMap<Identity, Unit>,
    entry: &Identity,
    std: StdSide,
    options: &NativeOptions,
    (runtime, codegen, entered): (ContentHash, Option<ContentHash>, &[Identity]),
    store: &Store,
    closed_executable: bool,
) -> Result<Emitted, NativeStop> {
    let phase = crate::meter::trace::span("release program preparation and emission");
    let spool = super::object_product::Spool::new(store);
    let selection = codegen
        .filter(|_| options.coverage.is_none() && !DevDiag::LlvmPrintedOracle.is_set())
        .map(|codegen| {
            key(
                "hirsel.release-unit-selection.v1",
                &(
                    codegen,
                    entry,
                    closed_executable,
                    partition_bound(options.output_kind == OutputKind::Module),
                ),
            )
        })
        .transpose()?;
    let selected = match selection {
        Some(key) => store
            .get(crate::remote::bind(options, key))?
            .and_then(|bytes| decode::<ReleaseUnit>(&bytes)),
        None => None,
    };
    let cached = match selected {
        Some(unit) => {
            load_parts(store, &spool, unit.parts, false)?.map(|(parts, held)| (unit, parts, held))
        }
        None => None,
    };
    let (unit, parts, held) = match cached {
        Some(hit) => {
            drop(units);
            hit
        }
        None => {
            let prepared = prepare_release_unit(
                units,
                (entry, entered),
                &std,
                options,
                runtime,
                store,
                closed_executable,
                &spool,
            )?;
            if let Some(selection) = selection {
                store.put_keyed_value(crate::remote::bind(options, selection), &prepared.0)?;
            }
            prepared
        }
    };
    let mut emitted = emitted(entry, store, unit, parts, held);
    drop(phase);
    let _phase = crate::meter::trace::span("release std object collection");
    let linked = std.objects(&emitted.objects, options, (store, &spool))?;
    emitted.objects.extend(linked);
    Ok(emitted)
}

fn prepare_release_unit(
    units: BTreeMap<Identity, Unit>,
    (entry, entered): (&Identity, &[Identity]),
    std: &StdSide,
    options: &NativeOptions,
    runtime: ContentHash,
    store: &Store,
    closed_executable: bool,
    spool: &super::object_product::Spool,
) -> Result<(ReleaseUnit, Parts, Vec<Held>), NativeStop> {
    let phase = crate::meter::trace::span("release bind and specialize program");
    let memory = crate::assembly_memory::Probe::enabled()
        .map(|probe| (probe, units.values().map(|unit| unit.code.body.len).sum()));
    let bind = crate::meter::trace::span("release bind and stage bodies");
    let reached = units.keys().cloned().collect::<Vec<_>>();
    let mut units = units;
    // A coverage build's unit decisions, by the symbol its anchors name.
    let rebound: hirsel_core_ir::coverage::Rebound = units
        .iter_mut()
        .filter_map(|(identity, unit)| {
            let decisions = unit.coverage.take()?;
            Some((hirsel_core_ir::symbol(identity.digest()), decisions))
        })
        .collect();
    // Load packed bodies in chunk order, then restore identity order for codegen.
    let mut ordered: Vec<_> = units.into_iter().enumerate().collect();
    ordered.sort_by_key(|(_, (_, unit))| unit.pack());
    let mut prepared = crate::callable_variants::OrderedUnits::new(
        tempfile::tempfile_in(store.root())?,
        ordered.len(),
    );
    let mut owners = vec![None; ordered.len()];
    // Packed members arrive in pack order. Bound each worker's decoded
    // batch and retain its shared type rows across batches. Only the caller
    // writes the frame file, restoring the original encounter slots.
    let width = if options.output_kind == OutputKind::Module {
        crate::callable_variants::preparation_width()
    } else {
        1
    };
    if width == 1 {
        let mut rows = std::collections::HashSet::new();
        for (index, (identity, unit)) in ordered {
            owners[index] = Some(unit.owner()?);
            prepared.insert(index, unit.into_bound(&identity, &mut rows))?;
        }
    } else {
        let mut rows: Vec<_> = (0..width)
            .map(|_| std::collections::HashSet::new())
            .collect();
        let mut ordered = ordered.into_iter().peekable();
        while ordered.peek().is_some() {
            let groups = crate::callable_variants::batch(&mut ordered, width, |(_, (_, unit))| {
                unit.code.body.len
            });
            let tasks = groups.into_iter().zip(&mut rows).collect();
            let bound = hirsel_guard::in_order(tasks, |(group, rows)| {
                group
                    .into_iter()
                    .map(|(index, (identity, unit))| {
                        let owner = unit.owner()?;
                        let module = unit.into_bound(&identity, rows);
                        // Specialization visits the same generic instances at their
                        // definitions and call sites. Hash their closures once.
                        let identities = module
                            .functions
                            .iter()
                            .map(|f| module.identity(f.instance))
                            .collect();
                        Ok((index, owner, module, identities))
                    })
                    .collect::<io::Result<Vec<_>>>()
            })?;
            for (index, owner, module, identities) in bound.into_iter().flatten() {
                owners[index] = Some(owner);
                prepared.insert_bound(index, module, identities)?;
            }
        }
    }
    let mut owners = owners.into_iter();
    let variant_roots: Vec<Identity>;
    let roots = if entered.is_empty() {
        crate::callable_variants::Roots::Entry(&entry.definition)
    } else {
        variant_roots = std::iter::once(entry.clone())
            .chain(entered.iter().filter(|id| *id != entry).cloned())
            .collect();
        crate::callable_variants::Roots::All(&variant_roots)
    };
    drop(bind);
    let specialize = crate::meter::trace::span("release specialize callable variants");
    let body_keys = prepared.specialize(&reached, roots, options.instances(), |identity| {
        let owner = owners
            .next()
            .flatten()
            .expect("an owner for each reached module");
        Ok((
            FuncId(0),
            owner,
            !identity.closures.is_empty() || !identity.dictionaries.is_empty(),
        ))
    })?;
    drop(specialize);
    let join = crate::meter::trace::span("release join specialized bodies");
    let mut joined = prepared.join_with_width(entry, &reached, width)?;
    drop(join);
    joined.0.coverage_rebound = options
        .coverage
        .is_some()
        .then(|| std::sync::Arc::new(rebound));
    drop(phase);
    emit_release_image(
        entry,
        &reached,
        &body_keys,
        joined,
        entered,
        options,
        runtime,
        store,
        closed_executable,
        std,
        memory,
        spool,
    )
}

#[cfg(any(test, feature = "native-test-fixtures"))]
mod tests {
    use super::*;

    #[test]
    fn packed_members_reuse_a_partition_across_std_sides() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = NativeOptions::development(
            hirsel_compiler_id::IDENTITY,
            crate::host::HOST_TARGET.triple().to_owned(),
            PathBuf::new(),
            Link::Driver(PathBuf::new()),
            dir.path().join("place"),
            dir.path().to_path_buf(),
        );
        options.backend = Backend::Llvm;
        options.output_kind = OutputKind::Module;
        options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        let assemble = |name: &str, value: u64| {
            let store = Store::cas(&options.cas).unwrap();
            let spool = super::super::object_product::Spool::new(&store);
            let mut module = hirsel_core_ir::text::parse(&format!(
                "core v1
type t0 = own \"Item\" codec f2 {{ value: u64 }}
type t1 = own \"Codec[Item]\" {{ value: u64 }}
sig g0 = () -> (u64)
sig g1 = () -> () dest t1
inst n0 = {name}@1/main/serve [] []
inst n1 = shared@1/main/value [t0] []
inst n2 = shared@1/main/codec [] []
fn f0 = n0 g0 {{
b0:
  {steps}
  v0: u64 = call f1 g0 ()
  return v0
}}
fn f1 = n1 g0 {{
b0:
  v0: u64 = const {value}
  return v0
}}
fn f2 = n2 g1 {{
  addr a0 = v0 field 0 : u64
b0(v0: ptr(place t1)):
  step
  address a0
  v1: u64 = const 1
  store a0, v1
  return
}}
",
                // Force the large-unit path while both library definitions
                // would fit in the same chunk. Only the plain one moves to
                // the installed library on the second build.
                steps = "step\n  ".repeat(128)
            ))
            .unwrap();
            // The Hub gets the maker from its installed library. The shared
            // body's type names the maker but the body never calls it.
            if name == "hub" {
                module.functions[2].body = None;
            }
            let entry = module.identity(module.functions[0].instance);
            let value_symbol = module.identity(module.functions[1].instance).symbol();
            let std = StdSide {
                key: ContentHash::of_bytes(name.as_bytes()),
                roots: BTreeSet::new(),
                summaries: BTreeMap::new(),
                points: BTreeMap::new(),
                parts: Default::default(),
                lent: Vec::new(),
                lowered: 0,
            };
            let parts = emit_release_image(
                &entry,
                &[],
                &[],
                (module, FuncId(0)),
                &[],
                &options,
                hirsel_mod::abi(),
                &store,
                false,
                &std,
                None,
                &spool,
            )
            .unwrap();
            store.commit().unwrap();
            // A step helper can also be common to both applications. Observe
            // the object defining the generic, regardless of link order.
            use object::{Object, ObjectSymbol};
            let value_part = parts
                .2
                .iter()
                .find(|part| {
                    let bytes = part.range.read().unwrap();
                    let file = object::File::parse(bytes.as_slice()).unwrap();
                    file.symbols().any(|symbol| {
                        symbol.is_definition()
                            && symbol
                                .name()
                                .is_ok_and(|name| name.trim_start_matches('_') == value_symbol)
                    })
                })
                .expect("the shared generic has an out-of-line definition");
            (value_part.key, value_part.compiled, parts.2)
        };
        RELEASE_PARTITION.set(Some(128));
        RELEASE_LOWERED.set(0);
        let (actor, compiled, _) = assemble("actor", 43);
        assert!(compiled);
        assert_eq!(RELEASE_LOWERED.replace(0), 3);
        let (hub, compiled, _) = assemble("hub", 43);
        assert_eq!(actor, hub);
        assert!(!compiled);
        assert_eq!(RELEASE_LOWERED.replace(0), 1);
        let (edited, compiled, changed) = assemble("hub", 44);
        assert_ne!(edited, hub);
        assert!(compiled);
        assert!(RELEASE_LOWERED.replace(0) >= 1);
        RELEASE_PARTITION.set(None);
        assert!(changed.iter().all(|part| part.key != hub));
    }

    #[test]
    fn streamed_release_unit_key_matches_encoded_record() {
        use hirsel_core_ir::roles::{BodyFacts, ParamFacts};
        use sha2::{Digest, Sha256};

        let inputs = vec![b"literal release input".to_vec(); 1024];
        let consumed = [BodyFacts {
            code: ContentHash([7; 32]),
            params: vec![ParamFacts {
                sealed: true,
                place_blind: false,
            }],
        }];
        let consumed = [consumed.as_slice(), &[]];
        let encoded = encoding::encode_fixed(&(
            hirsel_core_ir::roles::FACTS_SCHEMA,
            consumed.as_slice(),
            &inputs,
        ))
        .unwrap();
        let digest = Sha256::digest(encoded);
        assert_eq!(
            unit_key(&inputs, &consumed).unwrap(),
            ContentHash::of_parts("hirsel.core-release-unit.v9", [digest.as_slice()])
        );
    }

    #[test]
    fn consumed_role_facts_invalidate_the_release_unit_key() {
        use hirsel_core_ir::roles::{BodyFacts, ParamFacts};
        let original = vec![BodyFacts {
            code: ContentHash::of_bytes(b"callee code identity"),
            params: vec![ParamFacts {
                sealed: true,
                place_blind: true,
            }],
        }];
        let before = unit_key(&"unchanged body and signature", &[&original]).unwrap();
        assert_eq!(
            before,
            unit_key(&"unchanged body and signature", &[&original.clone()]).unwrap()
        );
        for field in 0..2 {
            let mut changed = original.clone();
            if field == 0 {
                changed[0].params[0].sealed = false;
            } else {
                changed[0].params[0].place_blind = false;
            }
            assert_ne!(
                before,
                unit_key(&"unchanged body and signature", &[&changed]).unwrap()
            );
        }
    }
}
