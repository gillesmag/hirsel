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
#[path = "release_partitioning.rs"]
mod partitioning;
use super::{recipe_build::Unit, std_release::StdSide};
use hirsel_core_ir::{Callee, FuncId, RtOp};
#[cfg(test)]
pub(crate) use partitioning::{
    PARTITION_PEAK, RELEASE_BUDGET, RELEASE_JOBS, RELEASE_LOWERED, RELEASE_PARTITION, RELEASE_PEAK,
};
use partitioning::{partition_bound, partition_workers};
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
        "hirsel.core-release-unit.v8",
        [digest.as_slice()],
    ))
}

/// A part's key: the compiler, libLLVM and target
/// (`generator`), the target machine's settings as libLLVM states them
/// (`machine`: CPU, features, relocation and code model, codegen options), and
/// the part's key (`ir`: what its bitcode records), which is all a part's
/// object is a function of. A coverage part also takes its unit's map
/// fragment (`coverage`), which the shared store keeps with the object: the
/// bitcode names only the record ids, not the places a fragment gives its
/// sites, so an edit can move a place and keep the part's bitcode.
fn part_key(
    generator: &impl serde::Serialize,
    machine: &str,
    ir: &[u8; 32],
    coverage: Option<ContentHash>,
) -> io::Result<ContentHash> {
    let part = (generator, machine, ContentHash(*ir));
    match coverage {
        None => crate::native::key("hirsel.core-release-part.v3", &part),
        Some(fragment) => crate::native::key("hirsel.core-release-part.v3", &(part, fragment)),
    }
}

/// A release tail's key: the compiler, libLLVM and target
/// (`generator`), the machine text and the linkage the definition's part
/// does not keep (`key`), and the key of the part at the cut (`ir`), which is
/// all the tail's output is a function of.
fn tail_key(
    generator: &impl serde::Serialize,
    key: &[u8],
    ir: &[u8; 32],
) -> io::Result<ContentHash> {
    crate::native::key(
        "hirsel.core-release-tail.v3",
        &(generator, ContentHash::of_bytes(key), ContentHash(*ir)),
    )
}

/// What the content store holds for a release program: each part's
/// object and each definition's release tail. A store error stops the
/// program after generation; until then nothing more is loaded or kept.
struct SharedParts<'a, G> {
    generator: &'a G,
    /// The digest of a coverage unit's map fragment ([`part_key`]).
    coverage: Option<ContentHash>,
    shared: &'a Store,
    /// The remote cache a part this host lacks is read from.
    remote: Option<&'a crate::store::remote::Remote>,
    parts: &'a mut Vec<ContentHash>,
    held: &'a mut Vec<Held>,
    failure: &'a mut Option<io::Error>,
}

#[cfg(test)]
pub(super) struct TailFixture {
    pub key: Vec<u8>,
    pub ir: [u8; 32],
    pub input: Vec<u8>,
    pub cached: Vec<u8>,
}

#[cfg(test)]
std::thread_local! {
    pub(super) static TAIL_FIXTURES: std::cell::RefCell<Option<Vec<TailFixture>>> = const { std::cell::RefCell::new(None) };
}

impl<G: serde::Serialize> hirsel_llvm_lazy::Held for SharedParts<'_, G> {
    fn part(&mut self, _: &str, machine: &str, ir: &[u8; 32]) -> bool {
        let loaded = part_key(self.generator, machine, ir, self.coverage).and_then(|key| {
            self.parts.push(key);
            let local = crate::native_object::load(self.shared, key)?;
            let loaded = match (local, self.remote) {
                (None, Some(remote)) => remote.object(self.shared, key)?,
                (local, _) => local,
            };
            Ok(loaded.map(|loaded| (key, loaded)))
        });
        match loaded {
            Ok(Some((key, (bare, object)))) => {
                self.held.push((key, bare, object, false));
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.failure.get_or_insert(error);
                true
            }
        }
    }

    fn tail(&mut self, key: &[u8], ir: &[u8; 32]) -> Option<Vec<u8>> {
        if self.failure.is_some() {
            return None;
        }
        tail_key(self.generator, key, ir)
            .and_then(|key| self.shared.get(key))
            .unwrap_or_else(|error| {
                self.failure.get_or_insert(error);
                None
            })
    }

    fn keep_tail(&mut self, key: &[u8], ir: &[u8; 32], input: &[u8], tail: &[u8]) {
        if self.failure.is_some() {
            return;
        }
        #[cfg(test)]
        TAIL_FIXTURES.with(|fixtures| {
            if let Some(fixtures) = fixtures.borrow_mut().as_mut() {
                fixtures.push(TailFixture {
                    key: key.to_vec(),
                    ir: *ir,
                    input: input.to_vec(),
                    cached: tail.to_vec(),
                });
            }
        });
        if let Err(error) =
            tail_key(self.generator, key, ir).and_then(|key| self.shared.put_keyed(key, tail))
        {
            self.failure.get_or_insert(error);
        }
    }

    /// A test that collects tail fixtures replays each tail from its input.
    #[cfg(test)]
    fn witness(&self) -> bool {
        TAIL_FIXTURES.with(|fixtures| fixtures.borrow().is_some())
    }
}

/// The release unit's record: its parts' keys in link order. A program whose
/// module cannot be cut is one part.
#[derive(Serialize, Deserialize)]
struct Parts {
    schema: u32,
    parts: Vec<ContentHash>,
    sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    debug_sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    remarks: Vec<hirsel_core_ir::source::CodegenRemark>,
}
const PARTS_SCHEMA: u32 = 7;

/// The checked release unit selected by a publication's code-generation inputs.
/// Link-only settings (including the standalone Place allowance) do not change it.
#[derive(Serialize, Deserialize)]
struct ReleaseUnit {
    parts: ContentHash,
    closed_image: bool,
    launch_digest_unused: bool,
    private_variants: usize,
}

type Held = (
    ContentHash,
    crate::store::Bare,
    hirsel_core_ir::source::NativeObject,
    bool,
);

/// Where a release program's parts are generated and kept.
struct Generation<'a, G> {
    generator: &'a G,
    /// The digest of a coverage unit's map fragment ([`part_key`]).
    coverage: Option<ContentHash>,
    fragment: Option<hirsel_core_ir::coverage::Fragment>,
    shared: &'a Store,
    remote: Option<&'a crate::store::remote::Remote>,
}

impl<G: serde::Serialize> Generation<'_, G> {
    /// Generate `program`'s parts, each the store holds reused, and publish
    /// each part generated. Returns its record, without sites, and its
    /// objects in link order.
    fn parts(
        &self,
        program: impl FnOnce(
            &mut dyn hirsel_llvm_lazy::Held,
        ) -> Result<hirsel_llvm_lazy::Program, String>,
        emit: &dyn Fn(String) -> NativeStop,
    ) -> Result<(Parts, Vec<Held>), NativeStop> {
        let mut parts = Vec::new();
        let mut held = Vec::new();
        let mut failure = None;
        let mut reuse = SharedParts {
            generator: self.generator,
            coverage: self.coverage,
            shared: self.shared,
            remote: self.remote,
            parts: &mut parts,
            held: &mut held,
            failure: &mut failure,
        };
        let program = program(&mut reuse).map_err(emit)?;
        if let Some(error) = failure {
            return Err(error.into());
        }
        // Each missed part's object, or the one object of a module
        // generated whole, is cut to the part's finished object; those
        // parts join the hits in part order. The cut names a part's debug
        // alias by what its bitcode records, never the cache key: that key
        // names the libLLVM file, and the alias must not.
        let missed = program
            .parts
            .iter()
            .filter(|part| !part.reused)
            .map(|part| (part.name.as_str(), crate::native::debug_alias(&part.ir)))
            .collect::<Vec<_>>();
        let cut = |object: &[u8], parts: &[(&str, ContentHash)]| {
            hirsel_llvm_lazy::core::split_native_object(object, parts, true, self.fragment.clone())
                .map_err(emit)
        };
        let mut made = match program.objects.as_slice() {
            [object] => cut(object, &missed)?,
            objects => {
                let mut made = Vec::with_capacity(missed.len());
                for (object, part) in objects.iter().zip(&missed) {
                    made.extend(cut(object, std::slice::from_ref(part))?);
                }
                made
            }
        }
        .into_iter();
        let mut hits = std::mem::take(&mut held).into_iter();
        for (part, &key) in program.parts.iter().zip(&parts) {
            held.push(match part.reused {
                true => hits.next().expect("a reused part was loaded"),
                false => {
                    let object = made.next().expect("a missed part was generated");
                    let bare = crate::native_object::publish(self.shared, key, &object)?;
                    if let Some(remote) = self.remote {
                        remote.offer(crate::store::remote::Kind::Object, self.shared, key);
                    }
                    (key, bare, object, true)
                }
            });
        }
        let mut remarks = program.remarks;
        remarks.sort_unstable();
        let record = Parts {
            schema: PARTS_SCHEMA,
            parts,
            sites: Vec::new(),
            debug_sites: Vec::new(),
            remarks,
        };
        Ok((record, held))
    }
}

/// A partitioned release unit's parts, in partition order. A part two
/// partitions both define (a descriptor, a weak revision) is linked once.
#[derive(Default)]
struct Joined {
    parts: Vec<ContentHash>,
    held: Vec<Held>,
    remarks: Vec<hirsel_core_ir::source::CodegenRemark>,
    sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    debug_sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    seen: std::collections::HashSet<ContentHash>,
}

impl Joined {
    fn add(&mut self, record: Parts, held: Vec<Held>) {
        self.remarks.extend(record.remarks);
        self.sites.extend(record.sites);
        self.debug_sites.extend(record.debug_sites);
        for (key, held) in record.parts.into_iter().zip(held) {
            if self.seen.insert(key) {
                self.parts.push(key);
                self.held.push(held);
            }
        }
    }

    fn finish(self) -> (Parts, Vec<Held>) {
        let record = Parts {
            schema: PARTS_SCHEMA,
            parts: self.parts,
            sites: self.sites,
            debug_sites: self.debug_sites,
            remarks: self.remarks,
        };
        (record, self.held)
    }
}

fn load_parts(
    store: &Store,
    key: ContentHash,
    partition: bool,
) -> io::Result<Option<(Parts, Vec<Held>)>> {
    let Some(record) = store.get(key)?.and_then(|bytes| decode::<Parts>(&bytes)) else {
        return Ok(None);
    };
    if record.schema != PARTS_SCHEMA || (!partition && record.parts.is_empty()) {
        return Ok(None);
    }
    let mut held = Vec::with_capacity(record.parts.len());
    for &key in &record.parts {
        let Some((bare, object)) = crate::native_object::load(store, key)? else {
            return Ok(None);
        };
        held.push((key, bare, object, false));
    }
    Ok(Some((record, held)))
}
/// Whether a stored payload is a release unit's record.
#[cfg(test)]
pub(crate) fn is_unit_record(payload: &[u8]) -> bool {
    decode::<Parts>(payload).is_some_and(|r| r.schema == PARTS_SCHEMA)
}

pub(super) fn join_modules(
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
) -> Result<(ReleaseUnit, Parts, Vec<Held>), NativeStop> {
    joined.external_call_sites = !options.foreign_grants.is_empty();
    joined.law_observation = options.recording;
    joined.track_pack_owners = options.output_kind != hirsel_core_layout::OutputKind::Executable;
    joined.pack_module = options.output_kind == hirsel_core_layout::OutputKind::Module;
    joined.store_teardown = options.store_teardown;
    joined.coverage = options.coverage.clone();
    let _context = hirsel_guard::process_memory_context(format!(
        "building the release image of {}",
        instance.definition.0.name
    ));
    // The bodies a program imports shape its code, so they key its parts.
    let lent_key = std.lent_key();
    let std_key = std.key;
    let summaries = &std.summaries;
    let jobs = hirsel_guard::jobs() as u32;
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
    // A Place executable's launcher also enters its activation and factory.
    let mut roots = vec![entry_function];
    for identity in entered {
        let function = joined
            .functions
            .iter()
            .position(|f| f.body.is_some() && &joined.identity(f.instance) == identity)
            .ok_or_else(|| NativeStop::Emit {
                definition: identity.definition.clone(),
                message: "a Place executable's image lacks this entry".into(),
            })?;
        roots.push(FuncId(function as u32));
    }
    let planner_roots = (closed_executable && !joined.external_call_sites).then_some(&roots[..]);
    hirsel_core_ir::residue::specialize(&mut joined, planner_roots);
    let recipes = hirsel_core_layout::compute(&joined.types).map_err(|e| NativeStop::Emit {
        definition: entry.clone(),
        message: format!("{e:?}"),
    })?;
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
    if !options.capture && std::env::var_os(hirsel_core_ir::returnable::DISABLE).is_none() {
        let applied = hirsel_core_ir::returnable::apply(&mut joined);
        if std::env::var_os("HIRSEL_RETURNABLE_REPORT").is_some() {
            eprint!("{}", hirsel_core_ir::returnable::report(&joined, &applied));
        }
    }
    // The separate result cleanup is considered when selecting the entry plan.
    let launch_digest_unused = contained
        && !joined.functions.iter().enumerate().any(|(f, function)| {
            function.body.is_none()
                && summaries
                    .get(&joined.code_identity(FuncId(f as u32)))
                    .is_some_and(|summary| summary.launches)
        })
        && !joined
            .functions
            .iter()
            .filter_map(|f| f.body.as_ref())
            .any(|body| {
                body.calls
                    .iter()
                    .any(|call| call.callee == Callee::Runtime(RtOp::LaunchWord))
            });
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
    let inputs = (
        &generator,
        !hirsel_llvm_lazy::core::facts_enabled(),
        partition_bound(),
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
    let remote = crate::store::remote::for_build(options);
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
    let printed = std::env::var_os("HIRSEL_LLVM_PRINTED_ORACLE").is_some();
    let cached = if printed {
        None
    } else {
        load_parts(store, unit, false)?
    };
    let (record, held) = match cached {
        Some(hit) => hit,
        None => {
            let ([module], facts) = core.take().expect("the Core unit is not yet lowered");
            // A partition's bytes are a function of its lowering input, the
            // generator, the std it is lowered over, whether the image is
            // closed, and which of its functions the image exports (`exports`
            // keep default visibility; every other body is hidden). The
            // root entry reaches a partition only through `exports`, and
            // another Place's partition of the same bodies has the same key.
            let partition_key = |partition: &hirsel_llvm_lazy::ReleasePartition<'_>| {
                partition
                    .key
                    .map(|input| {
                        crate::native::key(
                            "hirsel.core-release-partition.v4",
                            &(
                                &generator,
                                partition.exported(&exports),
                                exports.is_empty(),
                                std_key,
                                lent_key,
                                closed_executable,
                                input,
                            ),
                        )
                    })
                    .transpose()
            };
            let workers = partition_workers();
            // The partitions lowering now, which share the jobs.
            let running = std::sync::atomic::AtomicUsize::new(0);
            let peak = std::sync::atomic::AtomicUsize::new(0);
            let lent = std::sync::Mutex::new(None::<std::sync::Arc<Vec<u8>>>);
            #[cfg(test)]
            let lowered_partitions = std::sync::atomic::AtomicUsize::new(0);
            let partition = |partition: hirsel_llvm_lazy::ReleasePartition<'_>| {
                let key = partition_key(&partition)?;
                if let Some(key) = key
                    && let Some(hit) = load_parts(store, key, true)?
                {
                    return Ok::<_, NativeStop>(hit);
                }
                #[cfg(test)]
                lowered_partitions.fetch_add(
                    usize::from(key.is_some()),
                    std::sync::atomic::Ordering::Relaxed,
                );
                let bytes = {
                    let mut lent = lent.lock().unwrap_or_else(|e| e.into_inner());
                    match &*lent {
                        Some(bytes) => bytes.clone(),
                        None => lent.insert(std::sync::Arc::new(std.lent_bytes()?)).clone(),
                    }
                };
                let lend = if bytes.is_empty() {
                    hirsel_llvm_lazy::Lend::None
                } else {
                    hirsel_llvm_lazy::Lend::Borrow(&bytes)
                };
                let beside = running.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let new_peak = (cfg!(test) || memory.is_some())
                    && peak.fetch_max(beside, std::sync::atomic::Ordering::SeqCst) < beside;
                // The partitions lowered beside this one share the jobs.
                let jobs = (jobs / beside as u32).max(1);
                let generated = partition
                    .lower()
                    .map_err(emit)
                    .and_then(|(lowered, sites)| {
                        if new_peak && let Some((probe, bytes)) = &memory {
                            let active = running.load(std::sync::atomic::Ordering::SeqCst);
                            probe.sample("lowering", active, *bytes);
                        }
                        generation
                            .parts(|held| lowered.emit(&exports, jobs, held, lend), &emit)
                            .map(|parts| (parts, sites))
                    });
                running.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                let ((mut record, held), sites) = generated?;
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
                partition_bound(),
                workers,
                || tempfile::tempfile_in(store.root()),
                &partition,
            );
            #[cfg(test)]
            RELEASE_LOWERED.set(RELEASE_LOWERED.get() + lowered_partitions.into_inner());
            #[cfg(test)]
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
        .map(|(key, bare, object, compiled)| ObjectProduct {
            definitions: vec![],
            key,
            private_variants: std::mem::take(&mut private_variants),
            instance: instance.clone(),
            store: Some(shared.clone()),
            identity: bare.address,
            check: bare.check,
            bytes: Some(object.bytes.into()),
            debug: object.debug.map(std::sync::Arc::new),
            debug_record: None,
            compiled,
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
    let selection = codegen
        .filter(|_| {
            options.coverage.is_none() && std::env::var_os("HIRSEL_LLVM_PRINTED_ORACLE").is_none()
        })
        .map(|codegen| {
            key(
                "hirsel.release-unit-selection.v1",
                &(codegen, entry, closed_executable, partition_bound()),
            )
        })
        .transpose()?;
    let selected = match selection {
        Some(key) => store
            .get(crate::store::remote::bind(options, key))?
            .and_then(|bytes| decode::<ReleaseUnit>(&bytes)),
        None => None,
    };
    let cached = match selected {
        Some(unit) => {
            load_parts(store, unit.parts, false)?.map(|(parts, held)| (unit, parts, held))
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
            )?;
            if let Some(selection) = selection {
                store
                    .put_keyed_value(crate::store::remote::bind(options, selection), &prepared.0)?;
            }
            prepared
        }
    };
    let mut emitted = emitted(entry, store, unit, parts, held);
    let linked = std.objects(&emitted.objects, options)?;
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
) -> Result<(ReleaseUnit, Parts, Vec<Held>), NativeStop> {
    let memory = crate::assembly_memory::Probe::enabled()
        .map(|probe| (probe, units.values().map(|unit| unit.code.body.len).sum()));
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
    let mut prepared = Vec::new();
    prepared.resize_with(ordered.len(), || None);
    let mut rows = std::collections::HashSet::new();
    for (index, (identity, unit)) in ordered {
        let owner = unit.owner()?;
        let module = Cow::Owned(unit.into_bound(&identity, &mut rows));
        prepared[index] = Some((module, owner));
    }
    drop(rows);
    let (mut modules, owners): (Vec<_>, Vec<_>) = prepared
        .into_iter()
        .map(|unit| unit.expect("each release unit was prepared"))
        .unzip();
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
    let body_keys = crate::callable_variants::prepare_inputs(
        &mut modules,
        &reached,
        roots,
        options.instance_limit,
        |identity| {
            let owner = owners.next().expect("an owner for each reached module");
            Ok((
                FuncId(0),
                owner,
                !identity.closures.is_empty() || !identity.dictionaries.is_empty(),
            ))
        },
    )?;
    let mut joined = join_modules(entry, &reached, modules, |_| FuncId(0))?;
    joined.0.coverage_rebound = options
        .coverage
        .is_some()
        .then(|| std::sync::Arc::new(rebound));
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
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
