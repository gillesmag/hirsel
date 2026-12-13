//! The compute link: a closed module lowered through LLVM, one object per
//! partition and the closing unit last, linked with the kit's runtime archive
//! and admitted by the C and engine stack bounds.
use super::attribution::{self, RetainedSymbol};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{CodeRow, FuncId, Identity, Module, code_addresses, code_revision};
use hirsel_llvm_lazy::core::compute;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;

#[cfg(test)]
mod stack_law;
#[cfg(test)]
mod tests;

pub type Revisions = BTreeMap<Identity, ContentHash>;

#[derive(Default)]
pub struct Units {
    units: BTreeMap<Identity, Unit>,
    rows: BTreeMap<Identity, CodeRow>,
}

struct Unit {
    module: Module,
    root: FuncId,
    children: Vec<Identity>,
}

impl Units {
    pub fn retain(
        &mut self,
        id: &Identity,
        module: Module,
        root: FuncId,
        children: &[Identity],
        row: CodeRow,
    ) {
        self.rows.insert(id.clone(), row);
        self.units.insert(
            id.clone(),
            Unit {
                module,
                root,
                children: children.to_vec(),
            },
        );
    }

    /// The admission proof also checks boundary codecs. Only a caller that
    /// encodes or decodes frames needs to include those codecs as link roots.
    pub fn join(&self, exports: &[Identity]) -> io::Result<Module> {
        let mut pending = exports.to_vec();
        let mut reached = BTreeMap::new();
        while let Some(id) = pending.pop() {
            if reached.contains_key(&id) {
                continue;
            }
            let unit = self.units.get(&id).ok_or_else(|| {
                io::Error::other(format!("missing compute body {}", id.definition))
            })?;
            pending.extend(unit.children.iter().cloned());
            reached.insert(id, (&unit.module, unit.root));
        }
        let inputs = reached
            .iter()
            .map(|(id, (module, root))| (id, std::borrow::Cow::Borrowed(*module), *root))
            .collect();
        let (mut module, _) =
            hirsel_core_materialize::join_units(inputs, &exports[0]).map_err(io::Error::other)?;
        let exports: BTreeSet<_> = exports.iter().collect();
        let roots = module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.body.is_some() && exports.contains(&module.identity(f.instance)))
            .map(|(i, _)| FuncId(i as u32))
            .collect();
        hirsel_core_ir::called::retain(&mut module, roots);
        Ok(module)
    }

    pub fn revisions(&mut self, public: &[Identity]) -> io::Result<Revisions> {
        let roots = self.units.values().flat_map(|unit| {
            let module = &unit.module;
            module
                .functions
                .iter()
                .filter_map(|f| f.body.as_ref())
                .flat_map(|b| &b.insts)
                .filter_map(move |inst| match inst {
                    hirsel_core_ir::Inst::DescriptorRef { function, .. } => {
                        match module.revision_root(*function) {
                            hirsel_core_ir::RevisionRoot::Item(root) => Some(root),
                            hirsel_core_ir::RevisionRoot::Intrinsic(_) => None,
                        }
                    }
                    _ => None,
                })
        });
        let revisions = code_addresses(roots.chain(public.iter().cloned()), |id| {
            self.rows.remove(id)
        })
        .ok_or_else(|| io::Error::other("incomplete compute code revision"))?
        .into_iter()
        .map(|(id, address)| (id, code_revision(address)))
        .collect();
        Ok(revisions)
    }
}

/// An installed compute kit: the runtime archive built for this compiler's
/// runtime surface, beside the installation's linker.
#[derive(Clone)]
pub struct ComputeKit {
    root: PathBuf,
    prefix: PathBuf,
}

impl ComputeKit {
    pub fn open(directory: &Path) -> io::Result<Self> {
        let root = directory.canonicalize()?;
        let prefix = directory
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        if !root.starts_with(&prefix) {
            return Err(io::Error::other(format!(
                "compute kit {} escapes the installation",
                directory.display()
            )));
        }
        // The kit's runtime was built for exactly this compiler's surface.
        let surface = Self::contained_input(&root, "compute-rt.json")?;
        let digest = |bytes: &[u8]| <sha2::Sha256 as sha2::Digest>::digest(bytes);
        if digest(&std::fs::read(&surface)?)
            != digest(hirsel_core_layout::compute_rt::json().as_bytes())
        {
            return Err(io::Error::other(format!(
                "compute kit {} was built for another runtime surface than this compiler's",
                directory.display()
            )));
        }
        Ok(Self { root, prefix })
    }

    pub fn directory(&self) -> &Path {
        &self.root
    }

    fn contained_input(root: &Path, name: &str) -> io::Result<PathBuf> {
        let path = root.join(name);
        let resolved = path.canonicalize().map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
        if !resolved.starts_with(root) {
            return Err(io::Error::other(format!(
                "compute input {} escapes the target kit or installation",
                path.display()
            )));
        }
        Ok(path)
    }

    fn input(&self, name: &str) -> io::Result<PathBuf> {
        Self::contained_input(&self.root, name)
    }

    fn linker(&self, name: &str) -> io::Result<PathBuf> {
        Self::contained_input(&self.prefix, name)
    }

    /// The runtime archive, the linker and the linker's library.
    pub fn identity(
        &self,
        linker: &str,
        library: Option<&str>,
        digest: impl Fn(&Path) -> io::Result<ContentHash>,
    ) -> io::Result<ContentHash> {
        let runtime = digest(&self.input("compute-rt.a")?)?;
        let linker = digest(&self.linker(linker)?)?;
        let library = library
            .map(|name| Self::contained_input(&self.prefix, name).and_then(|path| digest(&path)))
            .transpose()?;
        hirsel_core_ids::encoding::key("hirsel.compute.kit.v3", &(runtime, linker, library))
    }
}

/// The machine stack wasm-ld places first, below static data. The contained
/// check holds the linked stack pointer to the same number.
macro_rules! c_stack_bytes {
    () => {
        65536
    };
}
const C_STACK_BYTES: u32 = c_stack_bytes!();
const _: () = assert!(C_STACK_BYTES == hirsel_core_contained::compile::C_STACK_BYTES);

/// The link of every compute module. Partition objects are compiled already,
/// so the link runs no LTO.
pub const LINK_PROFILE: &[&str] = &[
    "--no-entry",
    "--gc-sections",
    "--strip-all",
    "--compress-relocations",
    "--export-memory",
    "--stack-first",
    "-z",
    concat!("stack-size=", c_stack_bytes!()),
];

#[derive(Clone, Copy, serde::Serialize)]
pub struct ComputeProfile {
    pub memory_pages: u32,
    pub stack_bytes: u32,
    pub cleanup_bytes: u32,
}

impl ComputeProfile {
    /// Refuse declared extents that cannot fit the declared memory. Each message
    /// starts with the package manifest field to change.
    pub fn admit(self, wire: Option<u32>) -> io::Result<()> {
        let pages = self.memory_pages;
        if !(1..=65536).contains(&pages) {
            return Err(io::Error::other(format!(
                "compute.memory_pages: {pages} is outside 1 through 65536"
            )));
        }
        let wire = match wire {
            Some(wire) => {
                if !(1..=crate::MAX_WIRE_BYTES).contains(&wire) {
                    return Err(io::Error::other(format!(
                        "compute.wire_bytes: {wire} is outside 1 through {}",
                        crate::MAX_WIRE_BYTES
                    )));
                }
                wire
            }
            None => 0,
        };
        let (stack, cleanup) = (self.stack_bytes, self.cleanup_bytes);
        let needed =
            u64::from(C_STACK_BYTES) + u64::from(stack) + u64::from(cleanup) + u64::from(wire);
        let bytes = u64::from(pages) * 65536;
        if needed > bytes {
            return Err(io::Error::other(format!(
                "compute.memory_pages: {pages} pages hold {bytes} bytes, fewer than the {C_STACK_BYTES}-byte machine stack + compute.stack_bytes {stack} + compute.cleanup_bytes {cleanup} + compute.wire_bytes {wire} need"
            )));
        }
        Ok(())
    }
}

/// Runs a compute link after refusing any argument that widens the export set
/// past the names given one by one: `--export-dynamic`, `--export-all`, `-E`,
/// `--export-table`, `--export-if-defined` and every other `export*` flag but
/// `--export-memory` and `--export=NAME`, in any dash spelling, and any `@file`
/// response file, which could carry them unseen.
fn execute_link(
    linker: &Path,
    command: &mut Command,
    failure: fn(&Path, &Output) -> String,
) -> io::Result<()> {
    for arg in command.get_args() {
        let arg = arg.to_string_lossy();
        let flag = arg.trim_start_matches('-');
        let widening = arg.starts_with('-')
            && (flag == "E"
                || (flag.starts_with("export")
                    && flag != "export-memory"
                    && !flag
                        .strip_prefix("export=")
                        .is_some_and(|name| !name.is_empty())));
        if widening || arg.starts_with('@') {
            return Err(io::Error::other(format!(
                "compute link refuses `{arg}`: a module exports only its ABI by name"
            )));
        }
    }
    if !linker.is_absolute() {
        return Err(io::Error::other(format!(
            "compute tool must have an absolute path: {}",
            linker.display()
        )));
    }
    let output = command
        .output()
        .map_err(|e| io::Error::other(format!("{}: {e}", linker.display())))?;
    if !output.status.success() {
        return Err(io::Error::other(failure(linker, &output)));
    }
    Ok(())
}

/// Where a link finds the objects it compiled before.
#[derive(Clone, Copy)]
pub enum ObjectCache<'a> {
    Memory(&'a Mutex<BTreeMap<ContentHash, Vec<u8>>>),
    Store(&'a hirsel_store::Store),
}

impl ObjectCache<'_> {
    fn get(self, key: ContentHash) -> io::Result<Option<Vec<u8>>> {
        match self {
            Self::Memory(objects) => Ok(objects.lock().unwrap().get(&key).cloned()),
            Self::Store(store) => store.get(key),
        }
    }

    fn put(self, key: ContentHash, object: &[u8]) -> io::Result<()> {
        match self {
            Self::Memory(objects) => {
                objects.lock().unwrap().insert(key, object.to_vec());
                Ok(())
            }
            Self::Store(store) => store.put_keyed(key, object),
        }
    }
}

/// How a link cuts its module, what compiles it, and which objects it holds.
pub struct ModuleBuild<'a> {
    pub pipeline: compute::Pipeline,
    /// The partition bound in Core instructions
    /// ([`compute::COMPUTE_PARTITION_INSTRUCTIONS`]).
    pub bound: usize,
    /// The partitions constructed and compiled at once.
    pub workers: usize,
    /// The identity of the compiler that lowers the module, which every
    /// object's key names.
    pub compiler: ContentHash,
    /// Objects by key: a held key is not compiled again.
    pub cache: Option<ObjectCache<'a>>,
    /// Every resource drop records the cleanup trace; product builds
    /// carry none.
    pub trace: bool,
}

impl ModuleBuild<'_> {
    /// The release bound and the build's worker count, with no cache.
    pub fn new(compiler: ContentHash, workers: usize) -> Self {
        Self {
            pipeline: compute::PIPELINE,
            bound: compute::COMPUTE_PARTITION_INSTRUCTIONS,
            workers,
            compiler,
            cache: None,
            trace: false,
        }
    }
}

/// A linked and stack-admitted module, and the objects it linked, in
/// link order.
pub struct ModuleLink {
    pub wasm: Vec<u8>,
    /// The functions lowered: those the exports reach.
    pub lowered: BTreeSet<FuncId>,
    /// Where a harness reads what a call left in memory and its cleanup trace.
    pub observe: Observe,
    /// Each D function's proven engine depth beside the classifier's
    /// estimate, for the functions the classifier estimated.
    pub depths: Vec<EngineDepth>,
    /// Each object's key; the closing unit's is last.
    pub keys: Vec<ContentHash>,
    /// The objects compiled rather than taken from the cache.
    pub compiled: usize,
}

/// Addresses in a linked module, from its linker map, of the runtime state a
/// harness compares with Eval's `used` and `trace` after each call.
#[derive(Clone)]
pub struct Observe {
    /// The root payer `{parent: u32, holds: u32, room: u64}`.
    pub root_bytes: u32,
    /// The result sequence `{data: u32, pad: u32, length: u64, capacity: u64}`.
    pub result_bytes: u32,
    /// `compute::TRACE_CAP` words and their count; `None` when no drop
    /// function records one, so the linker kept neither.
    pub trace: Option<(u32, u32)>,
    pub trace_cap: u64,
}

pub struct EngineDepth {
    pub function: FuncId,
    pub proven: u64,
    pub estimate: u64,
}

/// Host-supplied LLVM identity and captured linker policy.
pub struct LinkTools {
    pub linker: &'static str,
    pub llvm_library: fn() -> io::Result<ContentHash>,
    pub command: fn(&Path) -> Command,
    pub failure: fn(&Path, &Output) -> String,
}

/// Link a closed module as its own program behind the words boundary: each
/// entry takes its argument words as its wire input and returns its result
/// words. For the gate harnesses, which feed modules from Core text and from
/// compute admission.
pub fn link_module(
    module: &Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
    build: &ModuleBuild<'_>,
    tools: &LinkTools,
) -> io::Result<ModuleLink> {
    profile.admit(None)?;
    let revisions = compute::revisions(module);
    link(
        module,
        exports,
        kit,
        profile,
        compute::Boundary::Words,
        &revisions,
        build,
        None,
        tools,
    )
}

/// Whether any function of `module` is F.
pub fn has_f(module: &Module) -> bool {
    compute::has_f(module)
}

/// Validate the exact export set for the selected framed ABI.
pub fn validate_abi(
    wasm: &[u8],
    pages: u32,
    packet_grants: bool,
) -> io::Result<hirsel_core_contained::compile::CallGraph> {
    use hirsel_core_contained::compile::{check_compute_abi, check_compute_packet_fixture_abi};
    let check = if packet_grants {
        check_compute_packet_fixture_abi
    } else {
        check_compute_abi
    };
    check(wasm, pages).map_err(io::Error::other)
}

/// Lower `module` and link it behind `boundary`. A module the path does not
/// lower is refused whole, naming the function and what it needs.
#[allow(clippy::too_many_arguments)]
pub fn link(
    module: &Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
    boundary: compute::Boundary<'_>,
    revisions: &Revisions,
    build: &ModuleBuild<'_>,
    symbols: Option<&mut Vec<RetainedSymbol>>,
    tools: &LinkTools,
) -> io::Result<ModuleLink> {
    let recipes = hirsel_core_layout::PhysicalLayout::Wasm32
        .recipes(&module.types)
        .map_err(|e| io::Error::other(format!("wasm32 layout: {e:?}")))?;
    let failures = hirsel_core_ir::failure::Failures::with_recipes(
        module,
        &recipes,
        super::operations::may_return_failure,
    );
    let roots = exports
        .iter()
        .map(|root| {
            module
                .functions
                .iter()
                .position(|f| module.identity(f.instance) == *root && f.body.is_some())
                .map(|i| FuncId(i as u32))
                .ok_or_else(|| {
                    io::Error::other(format!("missing compute export {}", root.definition))
                })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let bytes = u64::from(profile.memory_pages) * 65536;
    let packet_grants = matches!(
        boundary,
        compute::Boundary::Frame {
            packet_fixture: true,
            ..
        }
    );
    let input = compute::Input {
        pipeline: build.pipeline,
        module,
        recipes: &recipes,
        failures: &failures,
        exports: &roots,
        profile: compute::Profile {
            memory_bytes: bytes,
            stack_bytes: profile.stack_bytes,
            cleanup_bytes: profile.cleanup_bytes,
            trace: build.trace,
            packet_fixture: packet_grants,
        },
        boundary,
        revisions,
        toolchain: compute::Toolchain {
            compiler: build.compiler,
            engine: (tools.llvm_library)()?,
        },
    };
    let lowered = compute::lowered(&input);
    let dir = tempfile::tempdir()?;
    // Each object is written as it is made, so a build holds no more than
    // its workers' objects.
    let objects = hirsel_llvm_lazy::lower_compute(
        &input,
        build.bound,
        build.workers,
        &|visit: compute::ComputeVisit<'_>| {
            let held = match build.cache {
                Some(cache) => cache.get(visit.key)?,
                None => None,
            };
            let compiled = held.is_none();
            let object = match held {
                Some(object) => object,
                None => {
                    let object = (visit.compile)().map_err(compute::Lowering)?;
                    if let Some(cache) = build.cache {
                        cache.put(visit.key, &object)?;
                    }
                    object
                }
            };
            let path = dir.path().join(format!("p{}.o", visit.index));
            std::fs::write(&path, object)?;
            Ok((path, visit.key, compiled))
        },
    )
    .map_err(|e| io::Error::other(e.to_string()))?;
    let binary = dir.path().join("compute.wasm");
    let map = dir.path().join("compute.map");
    let linker = kit.linker(tools.linker)?;
    let mut command = (tools.command)(&linker);
    command
        .args(["-flavor", "wasm"])
        .args(LINK_PROFILE)
        .args(
            hirsel_core_layout::compute_rt::EXPORTS
                .iter()
                .filter(|f| packet_grants || f.name != "hc_fixture_grants")
                .map(|f| format!("--export={}", f.name)),
        )
        .arg(format!("--initial-memory={bytes}"))
        .arg(format!("--max-memory={bytes}"))
        .args(objects.iter().map(|(path, _, _)| path))
        .arg(kit.input("compute-rt.a")?)
        .arg("-o")
        .arg(&binary)
        .arg("--Map")
        .arg(&map);
    execute_link(&linker, &mut command, tools.failure)
    // The linker places static data, so it is the one that knows the bytes needed.
    .map_err(|error| {
        match error.to_string().split_once("initial memory too small, ") {
            Some((_, needed)) => io::Error::other(format!(
                "compute.memory_pages: {} pages hold {bytes} bytes, fewer than the machine stack, activation stack, wire buffer and static data need: {}",
                profile.memory_pages,
                needed.trim()
            )),
            None => error,
        }
    })?;
    let wasm = std::fs::read(binary)?;
    let graph = validate_abi(&wasm, profile.memory_pages, packet_grants)?;
    let map = std::fs::read_to_string(map)?;
    let names = attribution::code_functions(&map)?;
    if packet_grants
        && !names
            .iter()
            .any(|name| name == "hirsel_runtime_stage_packet_open")
    {
        return Err(io::Error::other(
            "compute kit lacks the browser packet-open runtime",
        ));
    }
    if names.len() != graph.functions() {
        return Err(io::Error::other(
            "compute linker map differs from the linked code",
        ));
    }
    let data = attribution::data_addresses(&map)?;
    let at = |name: &str| {
        data.get(name)
            .copied()
            .ok_or_else(|| io::Error::other(format!("compute linker map has no {name}")))
    };
    let observe = Observe {
        root_bytes: at("root_bytes")?,
        result_bytes: at("result_bytes")?,
        trace: at(compute::TRACE).ok().zip(at(compute::TRACE_COUNT).ok()),
        trace_cap: compute::TRACE_CAP,
    };
    let functions = attribution::Functions::new(module);
    let refused = |refusal| io::Error::other(stack_refusal(refusal, &names, module, &functions));
    graph.deepest(abort(&names)).map_err(refused)?;
    let engine = graph.engine(abort(&names)).map_err(refused)?;
    let estimate = compute::classify::classify(module, compute::g0_options()).depth;
    let depths = names
        .iter()
        .zip(engine.depth)
        .filter_map(|(name, proven)| {
            let function = functions.function(name)?;
            Some(EngineDepth {
                function,
                proven,
                estimate: *estimate.get(&function)?,
            })
        })
        .collect();
    if let Some(symbols) = symbols {
        *symbols = attribution::symbols(&map, module, &functions, wasm.len())?;
    }
    Ok(ModuleLink {
        wasm,
        lowered,
        observe,
        depths,
        keys: objects.iter().map(|(_, key, _)| *key).collect(),
        compiled: objects.iter().filter(|(_, _, compiled)| *compiled).count(),
    })
}

/// Activations of the runtime abort renderer's recursion: `HIRSEL_ABORT_DEPTH`
/// levels below the call at depth 0.
const ABORT_DEPTH: u32 = 6;

/// The one recursion a compute module may hold: the runtime abort renderer,
/// which stops at [`ABORT_DEPTH`] levels. No D function recurses.
fn abort(names: &[String]) -> impl Fn(&[u32]) -> Option<u32> + '_ {
    |members: &[u32]| {
        members
            .iter()
            .all(|&f| matches!(names[f as usize].as_str(), "abort_value" | "abort_parts"))
            .then_some(ABORT_DEPTH + 1)
    }
}

fn stack_refusal(
    refusal: hirsel_core_contained::compile::StackRefusal,
    names: &[String],
    module: &Module,
    functions: &attribution::Functions,
) -> String {
    use hirsel_core_contained::compile::{ENGINE_STACK_BUDGET, StackRefusal};
    let name = |f: u32| {
        let name = &names[f as usize];
        match functions.definition(name, module) {
            Some(definition) => definition,
            None if name == "hirsel_drop_dispatch" => "the drop glue".into(),
            None => format!("runtime {name}"),
        }
    };
    let names = |functions: &[u32]| {
        functions
            .iter()
            .map(|&f| name(f))
            .collect::<Vec<_>>()
            .join(" and ")
    };
    let steps = |path: &[hirsel_core_contained::compile::StackStep]| {
        path.iter()
            .map(|step| format!("{} ({} bytes)", names(&step.functions), step.bytes))
            .collect::<Vec<_>>()
            .join(" -> ")
    };
    match refusal {
        StackRefusal::Deep { bytes, path } => format!(
            "compute needs {bytes} bytes of Wasm32 machine stack, more than its fixed {C_STACK_BYTES}: {}",
            steps(&path)
        ),
        StackRefusal::Cycle(members) => format!(
            "compute recursion has no stack bound: {} call each other",
            names(&members)
        ),
        StackRefusal::Engine { bytes, path } => format!(
            "compute.engine_stack: compute needs {bytes} bytes of engine stack, more than its {ENGINE_STACK_BUDGET}: {}",
            steps(&path)
        ),
    }
}
