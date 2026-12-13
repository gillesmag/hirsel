//! CoreIR text emission without loading LLVM. The embedded native component is
//! mapped once, on the first object emission; its bytes participate in the
//! compiler executable's link identity. There is no external backend selection.
#![deny(unused_crate_dependencies)]

#[cfg(test)]
hirsel_guard::install!();

mod construction;
#[path = "../../hirsel-llvm/src/core/mod.rs"]
pub mod core;
mod host;
mod loader;
pub use loader::llvm_library;

/// Compile compiler-produced LLVM text through the same once-loaded component.
/// This is also the object-parity boundary used by the direct engine's tests.
pub fn compile_ir(ir: &str, speed: bool) -> Result<Vec<u8>, String> {
    compile_ir_for_target(ir, speed, hirsel_core_layout::Target::X86_64Linux)
}
/// Compile LLVM text using the same target as its producer's calling convention.
pub fn compile_ir_for_target(
    ir: &str,
    speed: bool,
    target: hirsel_core_layout::Target,
) -> Result<Vec<u8>, String> {
    loader::compile(
        ir,
        hirsel_core_ids::CodegenProfile::native_default(speed),
        target,
    )
}

/// A Core unit of the program, or foreign LLVM text. `Text` is for hand-written
/// engine composition cases and text differentials.
pub enum Unit<'a> {
    Core {
        module: &'a hirsel_core_ir::Module,
        facts: &'a hirsel_core_ir::roles::Facts,
        observe_charge: bool,
        debug_lines: bool,
    },
    Text(&'a str),
}
/// A release program, every part generated as one object: LLVM resolves
/// instance symbols, internalizes all owned definitions except `exports`, runs
/// the ordinary O3 pipeline over the whole program, then generates code once
/// ([`emit_program_parts`]). The object has a section per definition.
pub fn emit_program(units: &[Unit<'_>], exports: &[String]) -> Result<Vec<u8>, String> {
    emit_program_for_target(units, exports, hirsel_core_layout::Target::X86_64Linux)
}

/// [`emit_program`] for the requested native target.
pub fn emit_program_for_target(
    units: &[Unit<'_>],
    exports: &[String],
    target: hirsel_core_layout::Target,
) -> Result<Vec<u8>, String> {
    Ok(
        emit_program_parts(units, exports, target, 0, &mut Unheld, Lend::None)?
            .objects
            .pop()
            .expect("an unreused program is generated"),
    )
}

/// Checked operations folded by CounterRangePass in named functions, keyed by LLVM symbol bytes.
pub type CounterRangeFolds = std::collections::BTreeMap<Vec<u8>, usize>;

/// The composed release object and folds recorded during that compilation.
#[doc(hidden)]
pub fn emit_program_with_counter_range_folds_for_test(
    units: &[Unit<'_>],
    exports: &[String],
    target: hirsel_core_layout::Target,
) -> Result<(Vec<u8>, CounterRangeFolds), String> {
    let mut folds = CounterRangeFolds::new();
    let mut program = loader::program(
        hirsel_core_ids::CodegenProfile::Speed,
        lower_program_units(units, target)?,
        exports,
        target,
        0,
        &mut Unheld,
        Some(&mut folds),
        Lend::None,
    )?;
    Ok((
        program
            .objects
            .pop()
            .expect("an unreused program is generated"),
        folds,
    ))
}

/// A release program's parts after whole-program optimisation, in order, and
/// the objects generated for the parts not reused.
#[derive(Default)]
pub struct Program {
    pub parts: Vec<Part>,
    /// One object per part not reused, in part order, or one object with a
    /// section per such part; [`core::split_native_object`] cuts either per
    /// part. Empty when every part was reused.
    pub objects: Vec<Vec<u8>>,
    /// The bodies a library program lends ([`Lend::Lend`]), as bitcode.
    pub lent: Vec<u8>,
    /// A library program's parts ([`Lend::Defer`] or [`Lend::Lend`]), in part order, none
    /// generated: a program over the library generates the parts it links
    /// ([`generate_parts`]).
    pub deferred: Vec<Deferred>,
    /// Source-neutral decisions reported by the passes that made them.
    pub remarks: Vec<hirsel_core_ir::source::CodegenRemark>,
}

/// What a release program lends or borrows of a separately generated library.
#[derive(Clone, Copy)]
pub enum Lend<'a> {
    None,
    /// The program is over a library that lent these bodies: its inliner may
    /// copy one into a caller; each call it keeps reaches the library's part.
    Borrow(&'a [u8]),
    /// Stage the parts for separate generation while retaining weak definitions.
    Defer,
    /// The program is a library: [`Program::lent`] gets each body of at most
    /// `limit` instructions, under the name its part's object defines once
    /// each local definition's name has [`LENT_NAMESPACE`] after it, and
    /// [`Program::deferred`] its parts, which are not generated.
    Lend {
        limit: usize,
        namespace: &'a str,
    },
}

/// Join the bodies lent by independently optimized modules into one import.
pub fn join_lent(modules: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    loader::join_lent(modules)
}

/// What a library's link contract appends to each of its strong definitions
/// that it does not export.
pub const LENT_NAMESPACE: &str = "$std";
/// One out-of-line definition, by its content-derived symbol. The empty name
/// is a whole module that cannot be cut per definition: its only part.
pub struct Part {
    pub name: String,
    pub reused: bool,
    /// The part's key at the cut: what its bitcode records, as the engine
    /// walked it in memory. It reads no file of the engine, so a part's
    /// object aliases derive from it.
    pub ir: [u8; 32],
}

/// A library part not generated: its definition's symbol (empty for a whole
/// module that cannot be cut), whether its object defines that symbol strong,
/// and the bitcode [`generate_parts`] generates its object from.
pub struct Deferred {
    pub name: String,
    pub strong: bool,
    pub code: Vec<u8>,
}

/// The objects of deferred library parts ([`Deferred::code`]), in order.
/// Each is generated from its bitcode alone for `target`, on up to `jobs`
/// threads. [`core::split_native_object`] cuts it.
pub fn generate_parts(
    codes: &[&[u8]],
    target: hirsel_core_layout::Target,
    jobs: u32,
) -> Result<Vec<Vec<u8>>, String> {
    let mut objects = Vec::with_capacity(codes.len());
    loader::generate(
        hirsel_core_ids::CodegenProfile::Speed,
        loader::DeferredInput::Borrowed(codes),
        target,
        jobs,
        None,
        &mut |object| objects.push(object.to_vec()),
    )?;
    Ok(objects)
}

/// Deliver deferred parts in input order after checking backend errors.
/// Each object is borrowed for one call to `deliver`.
pub fn generate_parts_into(
    profile: hirsel_core_ids::CodegenProfile,
    lengths: &[usize],
    read: &(dyn Fn(usize, &mut [u8]) -> bool + Sync),
    target: hirsel_core_layout::Target,
    jobs: u32,
    directory: &std::path::Path,
    deliver: &mut dyn FnMut(&[u8]),
) -> Result<(), String> {
    loader::generate(
        profile,
        loader::DeferredInput::Read { lengths, read },
        target,
        jobs,
        Some(directory),
        deliver,
    )
}

/// What a release program's caller holds from earlier programs.
pub trait Held {
    /// The directory where the compiler may stage this request's LLVM parts.
    fn scratch_directory(&self) -> Option<&std::path::Path> {
        None
    }

    /// Consume the borrowed bytes of one finished object group.
    fn stage_object(&mut self, _object: &[u8]) -> bool {
        false
    }

    /// Consume the borrowed bitcode of one deferred library definition.
    fn stage_deferred(&mut self, _name: &str, _strong: bool, _code: &[u8]) -> bool {
        false
    }

    /// Whether the caller holds the object of the part named `name`, whose
    /// key (what its bitcode records) is `ir`, generated by the machine
    /// `machine` states.
    fn part(&mut self, _name: &str, _machine: &str, _ir: &[u8; 32]) -> bool {
        false
    }
    /// The definition's part after the release tail, when the caller holds
    /// it for `key` (the machine text and the linkage the part does not keep)
    /// and the key `ir` of the definition's part at the cut.
    fn tail(&mut self, _key: &[u8], _ir: &[u8; 32]) -> Option<Vec<u8>> {
        None
    }
    /// The part after the tail for `key` and `ir`, which `tail` did not hold.
    /// `input` is the part's bitcode at the cut when `witness` asked for it,
    /// and otherwise empty.
    fn keep_tail(&mut self, _key: &[u8], _ir: &[u8; 32], _input: &[u8], _tail: &[u8]) {}
    /// Whether `keep_tail` is to get the part's bitcode at the cut.
    fn witness(&self) -> bool {
        false
    }
}

/// A caller that holds nothing and keeps nothing.
pub struct Unheld;
impl Held for Unheld {}

/// A lowered partition's bindings for the program's source locations.
pub struct ReleaseSites {
    pub sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    pub debug_sites: Vec<hirsel_core_ir::source::ReleaseSite>,
}

/// A release unit's worker budget. Packed units start with the oversized
/// bodies in link order. Each entry in `grow_after` funds another worker
/// after that many oversized partitions have completed, in any order.
#[derive(Debug, PartialEq, Eq)]
pub struct ReleaseSchedule {
    pub workers: usize,
    pub codegen_jobs: usize,
    pub grow_after: Vec<usize>,
}

impl ReleaseSchedule {
    pub fn fixed(workers: usize, codegen_jobs: usize) -> Self {
        Self {
            workers,
            codegen_jobs,
            grow_after: Vec::new(),
        }
    }
}

/// Prepare the joined release `module` of package `own`, then hand each
/// partition to `each` on the scheduled threads and return what `each` made
/// of them in link order. A unit over `bound` Core instructions has
/// independently cached partitions. Calling `ReleasePartition::lower` on a
/// miss is the only LLVM lowering; a partition lowered on any thread is the
/// same, and `index` is its place in link order. For packed projections
/// `schedule` receives the number of indivisible bodies over the bound,
/// otherwise None. It returns partition workers and codegen jobs per worker.
#[allow(clippy::too_many_arguments)]
pub fn lower_release<R: Send, E: Send>(
    module: hirsel_core_ir::Module,
    own: &hirsel_core_ids::PackageId,
    facts: &hirsel_core_ir::roles::Facts,
    target: hirsel_core_layout::Target,
    observe_charge: bool,
    closed_executable: bool,
    bound: usize,
    schedule: impl FnOnce(Option<usize>) -> ReleaseSchedule,
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
    each: &(dyn Fn(ReleasePartition<'_>) -> Result<R, E> + Sync),
) -> Result<Vec<R>, ReleaseStop<E>> {
    let neutral = core::step_neutral_program(&[&module]);
    let number_sites = match target.arch() {
        hirsel_core_layout::Arch::X86_64 => closed_executable,
        hirsel_core_layout::Arch::Aarch64 => false,
    };
    core::emit_release_unit(
        module,
        own,
        facts,
        target,
        observe_charge,
        number_sites,
        &neutral,
        bound,
        schedule,
        scratch,
        &|visit, codegen_jobs| {
            each(ReleasePartition {
                index: visit.index,
                codegen_jobs,
                key: visit.key,
                symbols: visit.symbols,
                lower: visit.lower,
                target,
            })
        },
    )
    .map_err(|stop| match stop {
        core::Stop::Lower(error) => ReleaseStop::Lower(error.to_string()),
        core::Stop::Each(error) => ReleaseStop::Partition(error),
    })
}

/// The Wasm32 objects of a closed compute module whose functions are all D,
/// as `each` made them in link order.
#[doc(hidden)]
pub fn lower_compute<R: Send>(
    input: &core::compute::Input<'_>,
    bound: usize,
    workers: usize,
    each: &(dyn Fn(core::compute::ComputeVisit<'_>) -> Result<R, core::compute::Lowering> + Sync),
) -> Result<Vec<R>, core::compute::Lowering> {
    core::compute::emit_compute_unit(input, bound, workers, each)
}

/// Lower one whole std unit from its prepared body file.
pub fn lower_std(
    module: hirsel_core_ir::Module,
    facts: &hirsel_core_ir::roles::Facts,
    target: hirsel_core_layout::Target,
    observe_charge: bool,
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
) -> Result<Lowered, String> {
    let neutral = core::step_neutral_program(&[&module]);
    let module = core::emit_std_unit(
        module,
        facts,
        target,
        observe_charge,
        false,
        &neutral,
        scratch,
    )
    .map_err(|error| error.to_string())?;
    Ok(Lowered {
        units: vec![loader::ProgramUnit::Native(module)],
        target,
    })
}

/// Lower one deferred non-lending library partition with partition-bounded
/// `always_inline` limits, matching partitioned release compilation.
pub fn lower_std_partition(
    module: hirsel_core_ir::Module,
    facts: &hirsel_core_ir::roles::Facts,
    target: hirsel_core_layout::Target,
    observe_charge: bool,
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
) -> Result<Lowered, String> {
    let neutral = core::step_neutral_program(&[&module]);
    let module = core::emit_std_unit(
        module,
        facts,
        target,
        observe_charge,
        true,
        &neutral,
        scratch,
    )
    .map_err(|error| error.to_string())?;
    Ok(Lowered {
        units: vec![loader::ProgramUnit::Native(module)],
        target,
    })
}

/// Why [`lower_release`] stopped: preparing the unit or keying a partition,
/// or the first partition in link order whose `each` stopped.
pub enum ReleaseStop<E> {
    Lower(String),
    Partition(E),
}

/// A release partition prepared in CoreIR.
pub struct ReleasePartition<'a> {
    /// Maximum nested parallelism from the unit schedule.
    pub codegen_jobs: usize,
    /// Its place in the unit's link order.
    pub index: usize,
    /// The lowering input's key, present when this unit was partitioned and
    /// the printed oracle does not need to inspect fresh modules.
    pub key: Option<hirsel_core_ids::ContentHash>,
    symbols: Option<Vec<String>>,
    lower: core::LowerPartition<'a>,
    target: hirsel_core_layout::Target,
}

impl ReleasePartition<'_> {
    /// Whether this partition lowers from a projection with its inlining
    /// bodies already included. The partition optimizer needs no lent std.
    pub fn uses_projected_imports(&self) -> bool {
        self.symbols.is_some()
    }

    /// The `exports` (sorted) that name a function of the partition's module:
    /// the only ones its emission reads, by name ([`Lowered::emit`]).
    pub fn exported<'e>(&self, exports: &'e [String]) -> Vec<&'e str> {
        exports
            .iter()
            .filter(|export| {
                self.symbols
                    .as_ref()
                    .is_none_or(|symbols| symbols.binary_search(*export).is_ok())
            })
            .map(String::as_str)
            .collect()
    }

    pub fn lower(self) -> Result<(Lowered, ReleaseSites), String> {
        let (module, sites) = (self.lower)().map_err(|error| error.to_string())?;
        let lowered = Lowered {
            units: vec![loader::ProgramUnit::Native(module)],
            target: self.target,
        };
        Ok((lowered, sites))
    }

    /// Lower and print the partition's LLVM module before optimisation.
    pub fn print(self) -> Result<String, String> {
        let (module, _) = (self.lower)().map_err(|error| error.to_string())?;
        module.print()
    }
}

/// Compose a release program for `target` and generate it in parts, one per
/// out-of-line definition after whole-program optimisation. `held` is asked
/// for each definition's release tail and each part's object ([`Held`]). Each
/// part not held is generated from its bitcode alone on up to `jobs` threads;
/// with `jobs` 0 they are generated together as one object.
pub fn emit_program_parts(
    units: &[Unit<'_>],
    exports: &[String],
    target: hirsel_core_layout::Target,
    jobs: u32,
    held: &mut dyn Held,
    lend: Lend<'_>,
) -> Result<Program, String> {
    lower_program(units, target)?.emit(
        hirsel_core_ids::CodegenProfile::Speed,
        exports,
        jobs,
        held,
        lend,
    )
}

/// A release program's units built as LLVM modules for `target`. They no
/// longer read the Core modules and facts they were built from, so a caller
/// may drop those before [`Lowered::emit`] runs the optimiser and the code
/// generator, which [`emit_program_parts`] runs at once.
pub struct Lowered {
    units: Vec<loader::ProgramUnit>,
    target: hirsel_core_layout::Target,
}

pub fn lower_program(
    units: &[Unit<'_>],
    target: hirsel_core_layout::Target,
) -> Result<Lowered, String> {
    Ok(Lowered {
        units: lower_program_units(units, target)?,
        target,
    })
}

impl Lowered {
    /// Optimise the whole program and generate it in parts, as
    /// [`emit_program_parts`] does.
    pub fn emit(
        self,
        profile: hirsel_core_ids::CodegenProfile,
        exports: &[String],
        jobs: u32,
        held: &mut dyn Held,
        lend: Lend<'_>,
    ) -> Result<Program, String> {
        loader::program(
            profile,
            self.units,
            exports,
            self.target,
            jobs,
            held,
            None,
            lend,
        )
    }
}

fn lower_program_units(
    units: &[Unit<'_>],
    target: hirsel_core_layout::Target,
) -> Result<Vec<loader::ProgramUnit>, String> {
    let context = units
        .iter()
        .any(|unit| matches!(unit, Unit::Core { .. }))
        .then(|| construction::Context::new().map(std::rc::Rc::new))
        .transpose()?;
    let modules = units
        .iter()
        .filter_map(|unit| match unit {
            Unit::Core { module, .. } => Some(*module),
            Unit::Text(_) => None,
        })
        .collect::<Vec<_>>();
    let neutral = core::step_neutral_program(&modules);
    let versions = match target.arch() {
        hirsel_core_layout::Arch::X86_64 => Some(core::versioned_program(&modules)),
        hirsel_core_layout::Arch::Aarch64 => None,
    };
    let mut lowered = Vec::with_capacity(units.len());
    for unit in units {
        match unit {
            Unit::Core {
                module,
                facts,
                observe_charge,
                debug_lines,
            } => lowered.push(loader::ProgramUnit::Native(
                core::emit_native_module_in_context(
                    module,
                    target,
                    context.as_ref().unwrap().clone(),
                    facts,
                    *observe_charge,
                    *debug_lines,
                    &neutral,
                    versions.as_ref(),
                )
                .map_err(|e| e.to_string())?,
            )),
            Unit::Text(ir) => lowered.push(loader::ProgramUnit::Text((*ir).to_owned())),
        }
    }
    Ok(lowered)
}

#[cfg(test)]
mod tests {
    use crate::core;

    #[test]
    fn deferred_parts_keep_spawn_entries_and_share_callable_descriptors() {
        let ir = r#"
@"task$spawn_entry" = weak constant ptr @task
@"entry$static" = weak_odr constant { i64 } {
    i64 sub (i64 ptrtoint (ptr @entry to i64), i64 ptrtoint (ptr @"entry$static" to i64))
}
define internal void @task() { ret void }
define ptr @entry(i1 %spawn) {
    %descriptor = select i1 %spawn, ptr @"task$spawn_entry", ptr @"entry$static"
    ret ptr %descriptor
}
"#;
        let target = hirsel_core_layout::Target::X86_64Linux;
        let program = super::emit_program_parts(
            &[super::Unit::Text(ir)],
            &["entry".into()],
            target,
            1,
            &mut super::Unheld,
            super::Lend::Defer,
        )
        .unwrap();
        assert!(program.objects.is_empty());
        assert!(program.lent.is_empty());
        let parts: Vec<_> = program
            .deferred
            .iter()
            .map(|part| part.code.as_slice())
            .collect();
        let objects = super::generate_parts(&parts, target, 1).unwrap();
        let names: Vec<_> = objects
            .iter()
            .flat_map(|object| core::native_names(object).unwrap().defined)
            .collect();
        assert!(names.iter().any(|name| name == b"task$spawn_entry"));
        assert!(names.iter().any(|name| name == b"entry$static"));
        assert!(objects.iter().all(|object| {
            !core::strong_definitions(object)
                .unwrap()
                .iter()
                .any(|name| name == b"entry$static")
        }));
    }

    #[test]
    fn deferred_library_uses_large_partition_pipeline_and_lending_uses_full_release() {
        use hirsel_core_ir::source::{LlvmReleasePipeline, RemarkKind};

        let module = hirsel_core_ir::text::parse(
            r#"core v1
item i0 = app@1/main/scale
sig g0 = (u64) -> (u64)
inst n0 = app@1/main/scale [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 3
  v2: u64 = mul v0, v1 at i0 18..23
  return v2
}
"#,
        )
        .unwrap();
        let export = core::symbol(&module, hirsel_core_ir::FuncId(0));
        let facts = hirsel_core_ir::roles::Facts::new(&module);
        let target = hirsel_core_layout::Target::X86_64Linux;
        let run = |lend| {
            super::emit_program_parts(
                &[super::Unit::Core {
                    module: &module,
                    facts: &facts,
                    observe_charge: false,
                    debug_lines: true,
                }],
                std::slice::from_ref(&export),
                target,
                1,
                &mut super::Unheld,
                lend,
            )
            .unwrap()
        };
        let deferred = run(super::Lend::Defer);
        assert!(
            deferred
                .remarks
                .iter()
                .any(|r| r.kind == RemarkKind::LlvmPipeline(LlvmReleasePipeline::LargePartition)),
            "expected LargePartition remark for Lend::Defer, got {:?}",
            deferred.remarks
        );
        assert!(
            !deferred
                .remarks
                .iter()
                .any(|r| r.kind == RemarkKind::LlvmPipeline(LlvmReleasePipeline::FullRelease)),
            "Lend::Defer must not run FullRelease pipeline"
        );
        let lent = run(super::Lend::Lend {
            limit: 2000,
            namespace: super::LENT_NAMESPACE,
        });
        assert!(
            lent.remarks
                .iter()
                .any(|r| r.kind == RemarkKind::LlvmPipeline(LlvmReleasePipeline::FullRelease)),
            "expected FullRelease remark for Lend::Lend, got {:?}",
            lent.remarks
        );
    }

    #[test]
    fn a_parked_return_supplies_registers_without_reading_its_destination() {
        use hirsel_core_ir::{BlockId, FuncId, text};

        let mut module = text::parse(
            r#"core v1
type t0 = own "core@1/core/Result[u64,u8]" | Ok { value: u64 } | Error { code: u8 }
type t1 = own "Word" { value: u64 }
sig g0 = () -> () dest t0
sig g1 = () -> () dest t1
inst n0 = app@1/main/outcome [] []
inst n1 = app@1/main/record [] []
fn f0 = n0 g0 {
b0(v0: ptr(place t0)):
    return
}
fn f1 = n1 g1 {
b0(v0: ptr(place t1)):
    return
}
"#,
        )
        .unwrap();
        // This is the returnable-lowering contract at a park: the caller has a
        // continuation to resume, and the callee has produced no result bytes.
        for function in &mut module.functions {
            function
                .body
                .as_mut()
                .unwrap()
                .parked_returns
                .insert(BlockId(0));
        }
        let ir = core::emit_ir(&module).unwrap();
        for (function, suffix, returned) in [
            (FuncId(0), ".ok", "ret { i64, i8 } zeroinitializer"),
            (FuncId(1), ".infallible", "ret i64 zeroinitializer"),
        ] {
            let name = format!("@{}{suffix}(", core::symbol(&module, function));
            let body = ir
                .split("define ")
                .find(|body| body.lines().next().is_some_and(|line| line.contains(&name)))
                .and_then(|body| body.split_once("\n}"))
                .unwrap()
                .0;
            assert!(!body.contains("load "), "{body}");
            assert!(body.contains(returned), "{body}");
        }
    }

    #[test]
    fn release_generated_caller_keeps_inlined_source_locations() {
        let module = hirsel_core_ir::text::parse(
            r#"core v1
item i0 = app@1/main/scale
sig g0 = (u64) -> (u64)
inst n0 = app@1/main/adapter [] []
inst n1 = app@1/main/scale [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = call f1 g0 (v0)
  return v1
}
fn f1 = n1 g0 {
b0(v0: u64):
  v1: u64 = const 3
  v2: u64 = mul v0, v1 at i0 18..23
  return v2
}
"#,
        )
        .unwrap();
        let program = super::emit_program_parts(
            &[super::Unit::Core {
                module: &module,
                facts: &hirsel_core_ir::roles::Facts::new(&module),
                observe_charge: false,
                debug_lines: true,
            }],
            &[core::symbol(&module, hirsel_core_ir::FuncId(0))],
            hirsel_core_layout::Target::X86_64Linux,
            1,
            &mut super::Unheld,
            super::Lend::None,
        )
        .unwrap();
        let [bytes] = program.objects.try_into().unwrap();
        let object = core::finish_native_object(
            bytes,
            hirsel_core_ids::ContentHash::of_bytes(b"release line table"),
            true,
            None,
        )
        .unwrap();
        let debug = object.debug.unwrap();
        let scale = hirsel_core_ids::DefPath::from_full("app@1/main/scale").unwrap();
        assert!(
            debug.sequences.iter().flat_map(|s| &s.rows).any(|row| {
                row.source.is_some_and(|location| {
                    debug.items[location.item as usize] == scale && location.start == 18
                })
            }),
            "release code lost the inlined multiplication at byte 18"
        );
    }

    #[test]
    fn elf_release_places_only_link_resolved_constants_in_read_only_storage() {
        use object::{Object, ObjectSection, ObjectSymbol};

        let ir = r#"
            @site = external hidden global i8, !absolute_symbol !0
            @external = external hidden global i8
            @sites = hidden constant [1 x i64] [i64 ptrtoint (ptr @site to i64)]
            @descriptor = hidden constant i64 sub (i64 ptrtoint (ptr @external to i64), i64 ptrtoint (ptr @descriptor to i64))
            @pointer = hidden constant ptr @external
            define ptr @site_table() { ret ptr @sites }
            define ptr @describe() { ret ptr @descriptor }
            define ptr @load_pointer() { ret ptr @pointer }
            !0 = !{i64 0, i64 4294967296}
        "#;
        let exports = [
            "site_table",
            "describe",
            "load_pointer",
            "sites",
            "descriptor",
            "pointer",
        ]
        .map(String::from);
        let program = super::emit_program_parts(
            &[super::Unit::Text(ir)],
            &exports,
            hirsel_core_layout::Target::X86_64Linux,
            1,
            &mut super::Unheld,
            super::Lend::None,
        )
        .unwrap();
        let mut found = std::collections::BTreeSet::new();
        for bytes in &program.objects {
            let file = object::File::parse(bytes.as_slice()).unwrap();
            for symbol in file.symbols() {
                let Some(index) = symbol.section_index() else {
                    continue;
                };
                let name = symbol.name().unwrap();
                if !matches!(name, "sites" | "descriptor" | "pointer") {
                    continue;
                }
                let section = file.section_by_index(index).unwrap();
                let object::SectionFlags::Elf { sh_flags, .. } = section.flags() else {
                    unreachable!()
                };
                assert_eq!(
                    sh_flags.0 & object::elf::SHF_WRITE.0 != 0,
                    name == "pointer",
                    "{name}"
                );
                found.insert(name.to_owned());
            }
        }
        assert_eq!(
            found,
            ["sites", "descriptor", "pointer"].map(String::from).into()
        );
    }

    #[test]
    fn native_llvm_compilation_rejects_malformed_ir_in_debug_and_test() {
        let ir = r#"
            define i64 @bad(i1 %c) {
            entry:
              br i1 %c, label %a, label %b
            a:
              %x = add i64 1, 2
              br label %b
            b:
              ret i64 %x
            }
        "#;
        let standalone = super::compile_ir(ir, false)
            .expect_err("standalone LLVM compilation must verify IR in debug/test builds");
        assert!(
            standalone.to_lowercase().contains("dominate"),
            "expected verifier dominance diagnostic, got: {standalone}"
        );
        let program = super::emit_program_parts(
            &[super::Unit::Text(ir)],
            &["bad".into()],
            hirsel_core_layout::Target::X86_64Linux,
            1,
            &mut super::Unheld,
            super::Lend::None,
        )
        .err()
        .expect("program LLVM compilation must verify IR in debug/test builds");
        assert!(
            program.to_lowercase().contains("dominate"),
            "expected verifier dominance diagnostic, got: {program}"
        );
    }

    #[test]
    fn take_output_guards_null_and_empty_buffers() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static FREED: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn counting_free(ptr: *mut u8) {
            assert!(!ptr.is_null(), "free must never be called on null");
            FREED.fetch_add(1, Ordering::Relaxed);
            // SAFETY: test allocates every non-null buffer with `libc::malloc`.
            unsafe { libc::free(ptr.cast()) };
        }

        let before = FREED.load(Ordering::Relaxed);
        for output in [
            super::loader::Output {
                data: std::ptr::null_mut(),
                len: 0,
                failed: 0,
            },
            super::loader::Output {
                data: std::ptr::null_mut(),
                len: 0,
                failed: 1,
            },
            super::loader::Output {
                data: std::ptr::null_mut(),
                len: 8,
                failed: 0,
            },
        ] {
            // SAFETY: null pointers are rejected before reading or freeing.
            assert!(unsafe { super::loader::take_output(output, counting_free) }.is_err());
        }
        assert_eq!(FREED.load(Ordering::Relaxed), before);

        // SAFETY: allocates a 1-byte buffer freed exactly once by `counting_free`.
        let empty = unsafe { libc::malloc(1).cast::<u8>() };
        // SAFETY: `empty` is a valid malloc allocation paired with `counting_free`.
        let empty_res = unsafe {
            super::loader::take_output(
                super::loader::Output {
                    data: empty,
                    len: 0,
                    failed: 0,
                },
                counting_free,
            )
        };
        assert_eq!(empty_res, Ok(Vec::new()));

        let msg = b"verifier failed";
        // SAFETY: allocates `msg.len()` bytes initialized immediately below.
        let buf = unsafe { libc::malloc(msg.len()).cast::<u8>() };
        // SAFETY: `buf` has space for `msg.len()` non-overlapping bytes.
        unsafe { std::ptr::copy_nonoverlapping(msg.as_ptr(), buf, msg.len()) };
        // SAFETY: `buf` is initialized for `msg.len()` bytes and paired with `counting_free`.
        let err_res = unsafe {
            super::loader::take_output(
                super::loader::Output {
                    data: buf,
                    len: msg.len(),
                    failed: 1,
                },
                counting_free,
            )
        };
        assert_eq!(err_res, Err("verifier failed".into()));
        assert_eq!(FREED.load(Ordering::Relaxed), before + 2);
    }
}
