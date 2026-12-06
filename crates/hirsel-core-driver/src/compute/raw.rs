//! Internal raw invocation of a selected, checked compute product.
use super::attribution::{self, RetainedSymbol};
use hirsel_core_ir::{CodeRow, Identity, Module, code_addresses, code_revision};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

mod emit;
pub(super) use emit::{Frames, sites};
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Units {
    units: BTreeMap<Identity, Unit>,
    rows: BTreeMap<Identity, CodeRow>,
}

type Revisions = BTreeMap<Identity, hirsel_core_ids::ContentHash>;

struct Unit {
    module: Module,
    root: hirsel_core_ir::FuncId,
    children: Vec<Identity>,
}

impl Units {
    pub(super) fn retain(
        &mut self,
        id: &Identity,
        module: Module,
        root: hirsel_core_ir::FuncId,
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
    pub(super) fn join(&self, exports: &[Identity]) -> io::Result<Module> {
        let mut pending = exports.to_vec();
        let mut reached = std::collections::BTreeMap::new();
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
        let exports: std::collections::BTreeSet<_> = exports.iter().collect();
        let roots = module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| f.body.is_some() && exports.contains(&module.identity(f.instance)))
            .map(|(i, _)| hirsel_core_ir::FuncId(i as u32))
            .collect();
        hirsel_core_ir::called::retain(&mut module, roots);
        Ok(module)
    }

    pub(super) fn revisions(&mut self, public: &[Identity]) -> io::Result<Revisions> {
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
        // V2 R3: the kit's runtime was built for exactly this compiler's surface.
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

    fn linker(&self) -> io::Result<PathBuf> {
        Self::contained_input(&self.prefix, crate::tool_inputs::INSTALLED_LINKER)
    }

    pub(super) fn identity(&self) -> io::Result<hirsel_core_ids::ContentHash> {
        let mut inputs = vec!["bin/clang", "compute-c-rt.a"];
        inputs.extend(self.frontend_libraries());
        let mut files = inputs
            .into_iter()
            .map(|name| self.input(name))
            .collect::<io::Result<Vec<_>>>()?;
        let headers = self.input("include")?;
        for header in std::fs::read_dir(headers)? {
            let name = header?.file_name();
            files.push(self.input(&format!("include/{}", name.to_string_lossy()))?);
        }
        files.sort_unstable();
        let digest = |path: &Path| crate::tool_inputs::recipe_file(path).map(|file| file.content);
        let kit = files
            .iter()
            .map(|path| digest(path))
            .collect::<io::Result<Vec<_>>>()?;
        let linker = digest(&self.linker()?)?;
        let library = hirsel_host_tools::INSTALLED_LINKER_LIBRARY
            .map(|name| Self::contained_input(&self.prefix, name).and_then(|path| digest(&path)))
            .transpose()?;
        crate::native::key("hirsel.compute.kit.v2", &(kit, linker, library))
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = crate::tool_inputs::tool_command(program);
        if !self.frontend_libraries().is_empty() {
            command.env("LD_LIBRARY_PATH", self.root.join("lib"));
        }
        command
    }

    fn frontend_libraries(&self) -> &'static [&'static str] {
        use hirsel_core_layout::Os;
        match crate::host::HOST_TARGET.os() {
            Os::Linux => &["lib/libLLVM.so.23.1", "lib/libclang-cpp.so.23.1"],
            Os::Macos | Os::Ios => &[],
        }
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
/// Activations of the abort renderer's recursion: `HIRSEL_ABORT_DEPTH` levels
/// below the call at depth 0. The emitted program asserts the renderer agrees.
pub(super) const ABORT_DEPTH: u32 = 6;

pub(super) const FEATURES: &[&str] = &["sign-ext", "bulk-memory", "nontrapping-fptoint"];
const CLANG_PROFILE: &[&str] = &[
    "--no-default-config",
    "--target=wasm32-unknown-unknown",
    "-mcpu=mvp",
    "-std=c11",
    "-nostdinc",
    "-ffp-contract=off",
    "-ffreestanding",
    "-fno-strict-aliasing",
    "-fvisibility=hidden",
    "-Oz",
    "-flto=full",
    "-fno-crash-diagnostics",
    "-c",
];
const LINK_PROFILE: &[&str] = &[
    "--no-entry",
    "--gc-sections",
    "--strip-all",
    "--compress-relocations",
    "--export-memory",
    "--lto-O2",
    "--stack-first",
    "-z",
    concat!("stack-size=", c_stack_bytes!()),
];

pub(super) fn preset() -> (&'static [&'static str], &'static [&'static str], u32) {
    (CLANG_PROFILE, LINK_PROFILE, ABORT_DEPTH)
}

#[derive(Clone, Copy, serde::Serialize)]
pub struct ComputeProfile {
    pub memory_pages: u32,
    pub stack_bytes: u32,
    pub cleanup_bytes: u32,
}

#[derive(Clone, Copy, serde::Serialize)]
pub(super) enum Boundary<'a> {
    Words,
    /// The framed ABI: the wire cap, and each entry's role in entry order.
    Frame {
        input_bytes: u32,
        roles: &'a [u8],
        map_key: bool,
        packet_fixture: bool,
    },
}

impl ComputeProfile {
    /// Refuse declared extents that cannot fit the declared memory. Each message
    /// starts with the package manifest field to change.
    pub(super) fn admit(self, wire: u32) -> io::Result<()> {
        let pages = self.memory_pages;
        if !(1..=65536).contains(&pages) {
            return Err(io::Error::other(format!(
                "compute.memory_pages: {pages} is outside 1 through 65536"
            )));
        }
        let (stack, cleanup) = (self.stack_bytes, self.cleanup_bytes);
        let needed =
            u64::from(C_STACK_BYTES) + u64::from(stack) + u64::from(cleanup) + u64::from(wire);
        let bytes = u64::from(pages) * 65536;
        if needed > bytes {
            return Err(io::Error::other(format!(
                "compute.memory_pages: {pages} pages hold {bytes} bytes, fewer than the {C_STACK_BYTES}-byte machine stack + compute.stack_bytes {stack} + compute.cleanup_bytes {cleanup} + the {wire}-byte wire buffer need"
            )));
        }
        Ok(())
    }
}

fn execute(program: &Path, command: &mut Command) -> io::Result<()> {
    if !program.is_absolute() {
        return Err(io::Error::other(format!(
            "compute tool must have an absolute path: {}",
            program.display()
        )));
    }
    let output = command
        .output()
        .map_err(|e| io::Error::other(format!("{}: {e}", program.display())))?;
    if !output.status.success() {
        return Err(io::Error::other(crate::tool_inputs::tool_failure(
            program.display(),
            program.as_os_str(),
            &output,
        )));
    }
    Ok(())
}

/// Runs a compute link after refusing any argument that widens the export set
/// past the names given one by one: `--export-dynamic`, `--export-all`, `-E`,
/// `--export-table`, `--export-if-defined` and every other `export*` flag but
/// `--export-memory` and `--export=NAME`, in any dash spelling, and any `@file`
/// response file, which could carry them unseen.
fn execute_link(linker: &Path, command: &mut Command) -> io::Result<()> {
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
    execute(linker, command)
}

/// Lower a fully linked CoreIR module. Source builds obtain this module through
/// compute admission. The raw FW harness also feeds verified instruction fixtures.
pub fn link_module(
    module: &Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> io::Result<Vec<u8>> {
    profile.admit(0)?;
    let frames = Frames::new(module, profile)?;
    let mut revisions = Revisions::new();
    for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
        for inst in &body.insts {
            if let hirsel_core_ir::Inst::DescriptorRef { function, .. } = *inst
                && let hirsel_core_ir::RevisionRoot::Item(root) = module.revision_root(function)
            {
                revisions
                    .entry(root)
                    .or_insert_with(|| module.code_identity(function));
            }
        }
    }
    link(
        module,
        exports,
        kit,
        profile,
        Boundary::Words,
        &revisions,
        &frames,
        None,
    )
}

/// How [`link_dform`] cuts a module and which objects it already holds.
#[doc(hidden)]
pub struct DformBuild<'a> {
    /// The partition bound in Core instructions
    /// ([`hirsel_llvm_lazy::core::compute::COMPUTE_PARTITION_INSTRUCTIONS`]).
    pub bound: usize,
    /// The partitions constructed and compiled at once
    /// ([`DformBuild::new`] takes the build's jobs and memory).
    pub workers: usize,
    /// Objects by key: a held key is not compiled again (V2 P7).
    pub cache: Option<&'a std::sync::Mutex<BTreeMap<hirsel_core_ids::ContentHash, Vec<u8>>>>,
}

impl DformBuild<'_> {
    /// The release bound and worker count, with no cache.
    pub fn new() -> Self {
        Self {
            bound: hirsel_llvm_lazy::core::compute::COMPUTE_PARTITION_INSTRUCTIONS,
            workers: crate::native::release::compute_partition_workers(),
            cache: None,
        }
    }
}

impl Default for DformBuild<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// A module the D path linked and S1 and S2 admitted, and the objects it
/// linked, in link order.
#[doc(hidden)]
pub struct DformLink {
    pub wasm: Vec<u8>,
    /// The functions lowered: those the exports reach.
    pub lowered: std::collections::BTreeSet<hirsel_core_ir::FuncId>,
    /// Where G1 reads what a call left in memory and its cleanup trace.
    pub observe: Observe,
    /// S4: each D function's proven engine depth beside the classifier's W2.3
    /// estimate, for the functions the classifier estimated.
    pub depths: Vec<EngineDepth>,
    /// Each object's key; the closing unit's is last.
    pub keys: Vec<hirsel_core_ids::ContentHash>,
    /// The objects compiled rather than taken from the cache.
    pub compiled: usize,
}

/// Addresses in a linked D-path module, from its linker map, of the runtime
/// state G1 compares with Eval's `used` and `trace` after each call.
#[doc(hidden)]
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

#[doc(hidden)]
pub struct EngineDepth {
    pub function: hirsel_core_ir::FuncId,
    pub proven: u64,
    pub estimate: u64,
}

/// V2: lower a closed module through LLVM, one object per partition and the
/// closing unit last (W3, W4, P1-P6), and link them with the V2 runtime
/// archive. Only the gate harnesses reach it until it replaces
/// [`link_module`]. A module the D path does not lower yet is refused whole:
/// the error starts `refused L3x:`, naming the owning lane.
#[doc(hidden)]
pub fn link_dform(
    module: &Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
    build: &DformBuild<'_>,
) -> io::Result<DformLink> {
    use hirsel_llvm_lazy::core::compute;
    profile.admit(0)?;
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
                .map(|i| hirsel_core_ir::FuncId(i as u32))
                .ok_or_else(|| {
                    io::Error::other(format!("missing compute export {}", root.definition))
                })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let bytes = u64::from(profile.memory_pages) * 65536;
    let input = compute::Input {
        module,
        recipes: &recipes,
        failures: &failures,
        exports: &roots,
        profile: compute::Profile {
            memory_bytes: bytes,
            stack_bytes: profile.stack_bytes,
            cleanup_bytes: profile.cleanup_bytes,
            trace: true,
        },
    };
    let engine = crate::tool_inputs::llvm_library()?;
    let lowered = compute::lowered(&input);
    let dir = tempfile::tempdir()?;
    // Each object is written as it is made, so a build holds no more than
    // its workers' objects (P3).
    let objects = hirsel_llvm_lazy::lower_compute(
        &input,
        build.bound,
        build.workers,
        &|visit: hirsel_llvm_lazy::core::compute::ComputeVisit<'_>| {
            let key = crate::native::key("hirsel.compute-partition.v1", &(engine, visit.key))?;
            let held = build
                .cache
                .and_then(|cache| cache.lock().unwrap().get(&key).cloned());
            let compiled = held.is_none();
            let object = match held {
                Some(object) => object,
                None => {
                    let object = (visit.compile)().map_err(compute::Lowering::Error)?;
                    if let Some(cache) = build.cache {
                        cache.lock().unwrap().insert(key, object.clone());
                    }
                    object
                }
            };
            let path = dir.path().join(format!("p{}.o", visit.index));
            std::fs::write(&path, object)?;
            Ok((path, key, compiled))
        },
    )
    .map_err(|e| io::Error::other(e.to_string()))?;
    let binary = dir.path().join("compute.wasm");
    let linker = kit.linker()?;
    let mut command = kit.command(&linker);
    command
        .args(["-flavor", "wasm"])
        .args(
            LINK_PROFILE
                .iter()
                .filter(|flag| !flag.starts_with("--lto")),
        )
        .args(
            hirsel_core_layout::compute_rt::EXPORTS
                .iter()
                .filter(|f| f.name != "hc_fixture_grants")
                .map(|f| format!("--export={}", f.name)),
        )
        .arg(format!("--initial-memory={bytes}"))
        .arg(format!("--max-memory={bytes}"))
        .args(objects.iter().map(|(path, _, _)| path))
        .arg(kit.input("compute-rt.a")?)
        .arg("-o")
        .arg(&binary);
    let map = dir.path().join("compute.map");
    command.arg("--Map").arg(&map);
    execute_link(&linker, &mut command)?;
    let wasm = std::fs::read(binary)?;
    let graph = hirsel_core_contained::compile::check_compute_abi(&wasm, profile.memory_pages)
        .map_err(io::Error::other)?;
    let map = std::fs::read_to_string(map)?;
    let names = attribution::code_functions(&map)?;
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
    if names.len() != graph.functions() {
        return Err(io::Error::other(
            "compute linker map differs from the linked code",
        ));
    }
    // A D function is its link symbol; its step entry or thunk adds a suffix
    // (V2 P2), which `base` drops.
    let symbols = hirsel_core_ir::capture::link_symbols(module);
    let by_symbol: BTreeMap<&str, usize> = symbols
        .iter()
        .enumerate()
        .map(|(i, symbol)| (symbol.as_str(), i))
        .collect();
    let function = |name: &str| by_symbol.get(name).copied();
    let refused = |refusal| io::Error::other(stack_refusal(refusal, &names, module, &function));
    // S1 on the machine stack, then S2 on the engine's.
    graph.deepest(abort(&names)).map_err(refused)?;
    let engine = graph.engine(abort(&names)).map_err(refused)?;
    let estimate = compute::classify::classify(module, compute::g0_options()).depth;
    let depths = names
        .iter()
        .zip(engine.depth)
        .filter_map(|(name, proven)| {
            let function = hirsel_core_ir::FuncId(function(name)? as u32);
            Some(EngineDepth {
                function,
                proven,
                estimate: *estimate.get(&function)?,
            })
        })
        .collect();
    Ok(DformLink {
        wasm,
        lowered,
        observe,
        depths,
        keys: objects.iter().map(|(_, key, _)| *key).collect(),
        compiled: objects.iter().filter(|(_, _, compiled)| *compiled).count(),
    })
}

/// Whether any function of `module` is F (W2): G1 gates the D path on the
/// programs with none.
#[doc(hidden)]
pub fn dform_has_f(module: &Module) -> bool {
    hirsel_llvm_lazy::core::compute::has_f(module)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn link(
    module: &Module,
    exports: &[Identity],
    kit: &ComputeKit,
    profile: ComputeProfile,
    boundary: Boundary<'_>,
    revisions: &Revisions,
    frames: &Frames,
    symbols: Option<&mut Vec<RetainedSymbol>>,
) -> io::Result<Vec<u8>> {
    let bytes = u64::from(profile.memory_pages) * 65536;
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("compute.c");
    let bitcode = dir.path().join("compute.bc");
    let binary = dir.path().join("compute.wasm");
    let text = emit::program(module, exports, profile, boundary, revisions, frames)?;
    std::fs::write(&source, text)?;
    let clang = kit.input("bin/clang")?;
    execute(
        &clang,
        kit.command(&clang)
            .args(CLANG_PROFILE)
            .args(FEATURES.iter().map(|feature| format!("-m{feature}")))
            .arg("-isystem")
            .arg(kit.input("include")?)
            .arg(source)
            .arg("-o")
            .arg(&bitcode),
    )?;
    let linker = kit.linker()?;
    let exports: &[&str] = match boundary {
        Boundary::Words => &["raw_words", "raw_call"],
        Boundary::Frame { .. } => emit::ABI_FUNCTIONS,
    };
    let mut command = kit.command(&linker);
    command
        .args(["-flavor", "wasm"])
        .args(LINK_PROFILE)
        .args(exports.iter().map(|name| format!("--export={name}")))
        .arg(format!("--initial-memory={bytes}"))
        .arg(format!("--max-memory={bytes}"))
        .arg(bitcode)
        .arg(kit.input("compute-c-rt.a")?)
        .arg("-o")
        .arg(&binary);
    if matches!(
        boundary,
        Boundary::Frame {
            packet_fixture: true,
            ..
        }
    ) {
        command.arg("--export=hc_fixture_grants");
    }
    let map = dir.path().join("compute.map");
    command.arg("--Map").arg(&map);
    execute_link(&linker, &mut command)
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
    use hirsel_core_contained::compile::{
        check_compute, check_compute_abi, check_compute_packet_fixture_abi,
    };
    let graph = match boundary {
        Boundary::Words => check_compute(&wasm, profile.memory_pages),
        Boundary::Frame {
            packet_fixture: true,
            ..
        } => check_compute_packet_fixture_abi(&wasm, profile.memory_pages),
        Boundary::Frame { .. } => check_compute_abi(&wasm, profile.memory_pages),
    }
    .map_err(io::Error::other)?;
    let map = std::fs::read_to_string(map)?;
    let names = attribution::code_functions(&map)?;
    if names.len() != graph.functions() {
        return Err(io::Error::other(
            "compute linker map differs from the linked code",
        ));
    }
    graph.deepest(abort(&names)).map_err(|refusal| {
        io::Error::other(stack_refusal(
            refusal,
            &names,
            module,
            &attribution::function,
        ))
    })?;
    if let Some(symbols) = symbols {
        *symbols = attribution::symbols(&map, module, wasm.len())?;
    }
    Ok(wasm)
}

/// The one recursion a compute module may hold: the runtime abort renderer,
/// which stops at `HIRSEL_ABORT_DEPTH` levels.
fn abort(names: &[String]) -> impl Fn(&[u32]) -> Option<u32> + '_ {
    |members: &[u32]| {
        members
            .iter()
            .all(|&f| matches!(base(&names[f as usize]), "abort_value" | "abort_parts"))
            .then_some(ABORT_DEPTH + 1)
    }
}

/// A linked function's source name, without the suffix LTO gives a copy.
fn base(name: &str) -> &str {
    name.split_once('.').map_or(name, |(base, _)| base)
}

/// Name a refused stack path in the words of the program that grew it.
/// `function` gives the module function a linked name lowers.
fn stack_refusal(
    refusal: hirsel_core_contained::compile::StackRefusal,
    names: &[String],
    module: &Module,
    function: &dyn Fn(&str) -> Option<usize>,
) -> String {
    use hirsel_core_contained::compile::{ENGINE_STACK_BUDGET, StackRefusal};
    let name = |f: u32| {
        let base = base(&names[f as usize]);
        let definition = function(base)
            .and_then(|index| module.functions.get(index))
            .map(|f| module.instances[f.instance.index()].definition.to_string());
        match definition {
            Some(definition) => definition,
            None if base == "drop_step" => "the drop glue".into(),
            None => format!("runtime {base}"),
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
