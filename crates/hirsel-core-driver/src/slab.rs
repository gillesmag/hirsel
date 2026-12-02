//! Development slab programs (Gavel CS-3, part 1; CS-1).
//!
//! A pure development program on its own Linux host without an assembly record
//! needs no link editor. `module_link` places its objects and entry object into one slab
//! image of two bands, binding every name the objects do not define to the slab
//! host by name. The delivered file is a script whose `#!` line names the host:
//! executing it runs `HOST SCRIPT ARGS...`, and the host maps the image, binds its
//! imports and runs its `main` (`hirsel_pack::slab_host`). Under CS-1 a slab
//! program owes an executable's observable behaviour, not its bytes.
//!
//! The host is the runtime archive and a generated entry that tables every name
//! the runtime defines. It is linked once per compiler, toolchain, recipe and
//! target, and kept in the store's `slab/` directory under that key, outside the
//! collected directories: a stored script names its host by that path, so the
//! path enters the script's key.
//!
//! Only a runtime archive that defines the host's start
//! (`native_entry::slab_host::MAIN`) hosts slabs. The shipped runtime does; a
//! runtime built from `hirsel-core-rt` alone (the native test fixtures, such as
//! the scripted recording runtime) does not, and its programs keep the
//! executable link.
//!
//! A `hirsel build` executable (`NativeOptions::standalone`) is delivered to run
//! without this store, so it keeps the executable link and its detached debug
//! file. Part 2 (ROC-R1) prelinks this host into such an executable and links
//! foreign archives into it; [`runs`] is where those programs leave the
//! executable link.
use super::{NativeOptions, NativeStop, link_input, object_product::ObjectProduct};
use crate::Store;
use crate::tool_inputs::LinkRecipe;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{Identity, source::SourceMap};
use hirsel_core_layout::Target;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The C library names the entry object calls (`native_entry`): its start, its
/// argument and error paths, and its report writer.
const ENTRY_LIBC: &[&str] = &[
    "calloc", "fclose", "fopen", "fputs", "free", "fwrite", "perror", "stderr", "strlen",
];

/// Whether Cranelift's `call` is a C library routine. The rest are Cranelift's
/// own helpers, which no development object reaches: stack probes are inline,
/// no code takes a TLS model, and every x86-64 level has SSSE3's `pshufb`.
fn libc_libcall(call: cranelift_codegen::ir::LibCall) -> bool {
    use cranelift_codegen::ir::LibCall::*;
    match call {
        CeilF32 | CeilF64 | FloorF32 | FloorF64 | TruncF32 | TruncF64 | NearestF32 | NearestF64
        | FmaF32 | FmaF64 | Memcpy | Memset | Memmove | Memcmp => true,
        Probestack | ElfTlsGetAddr | ElfTlsGetOffset | X86Pshufb => false,
    }
}

/// The libc names a development object reaches besides the runtime's: the
/// native import table's rows outside the runtime (the lowering's own C calls),
/// Cranelift's C library libcalls under the names the objects import them by,
/// and the entry object's calls.
fn libc() -> impl Iterator<Item = String> {
    let libcall = cranelift_module::default_libcall_names();
    hirsel_mod::ROWS
        .iter()
        .map(|&(name, _)| name)
        .filter(|name| !name.starts_with("hirsel_"))
        .chain(ENTRY_LIBC.iter().copied())
        .map(str::to_owned)
        .chain(
            cranelift_codegen::ir::LibCall::all_libcalls()
                .iter()
                .filter(|&&call| libc_libcall(call))
                .map(move |&call| libcall(call)),
        )
}

/// Whether a slab host runs programs for `target`: only this Linux host's own.
pub(super) fn hosts(target: Option<Target>) -> bool {
    target == Some(crate::host::HOST_TARGET)
        && match crate::host::HOST_TARGET {
            Target::X86_64Linux | Target::Aarch64Linux => true,
            Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => false,
        }
}

/// Whether the program `plan` enters runs in a slab host: a Cranelift
/// development build for this host that is not a standalone `hirsel build`
/// executable, without detached debug lines, of a program that links no
/// foreign archive (`Plan::runs_in_slab`).
pub(super) fn runs(
    options: &NativeOptions,
    plan: &crate::native_entry::Plan<'_>,
    archives: &crate::foreign_archive::LinkArchives,
) -> bool {
    options.output_kind == hirsel_core_layout::OutputKind::Executable
        && !options.standalone
        && !options.optimize
        && !options.debug_lines
        && options.coverage.is_none()
        && options.backend == super::Backend::Cranelift
        && hosts(Target::from_triple(&options.target))
        && archives.pins().next().is_none()
        && plan.runs_in_slab()
}

/// The `#!` line of every script this build delivers: the path of its slab host,
/// linked first when the store holds none under its key. None when the runtime
/// archive defines no host start, so this build links an executable.
pub(super) fn host(
    store: &Store,
    options: &NativeOptions,
    toolchain: ContentHash,
    recipe: &LinkRecipe,
) -> Result<Option<Vec<u8>>, NativeStop> {
    let key = super::key(
        "hirsel.slab-host.v1",
        &(
            options.compiler.0,
            toolchain,
            recipe.identity,
            &options.target,
        ),
    )?;
    let path = store.root().join("slab").join(key.to_string());
    let line =
        hirsel_mod::slab::script_line(path.as_os_str().as_encoded_bytes()).ok_or_else(|| {
            NativeStop::Link(format!(
                "the slab host path {} does not fit a #! line",
                path.display()
            ))
        })?;
    // One link per host and process; another process's link of the same host
    // writes the same bytes by the same rename. The set holds the keys whose
    // runtime defines no host start, read once per process.
    static LINKING: std::sync::Mutex<std::collections::BTreeSet<ContentHash>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut startless = LINKING.lock().unwrap_or_else(|e| e.into_inner());
    if path.is_file() {
        return Ok(Some(line));
    }
    if startless.contains(&key) {
        return Ok(None);
    }
    let _phase = crate::meter::trace::span("slab host link");
    let target = Target::from_triple(&options.target)
        .ok_or_else(|| NativeStop::Link(format!("no link target {}", options.target)))?;
    let names = runtime_names(&std::fs::read(&options.runtime)?)
        .map_err(|e| NativeStop::Link(format!("slab host runtime: {e}")))?;
    if !names
        .iter()
        .any(|name| name == crate::native_entry::slab_host::MAIN)
    {
        startless.insert(key);
        return Ok(None);
    }
    let entry = crate::native_entry::slab_host::emit(target, &names)
        .map_err(|e| NativeStop::Link(format!("slab host entry: {e}")))?;
    let temp = store.scratch()?;
    let object = temp.path().join("host.o");
    std::fs::write(&object, entry)?;
    let output = temp.path().join("host");
    super::link::direct_link(
        recipe,
        &[object, options.runtime.clone()],
        None,
        &output,
        false,
        false,
        false,
    )?;
    let bytes = std::fs::read(&output)?;
    std::fs::create_dir_all(path.parent().expect("a host has a directory"))?;
    crate::executable::write(&path, &bytes, 0o755)?;
    Ok(Some(line))
}

/// Every global the runtime archive `archive` defines under the runtime's
/// `hirsel_` prefix, and the libc names of [`libc`].
pub(super) fn runtime_names(archive: &[u8]) -> Result<Vec<String>, String> {
    let archive = object::read::archive::ArchiveFile::parse(archive).map_err(|e| e.to_string())?;
    let symbols = archive
        .symbols()
        .map_err(|e| e.to_string())?
        .ok_or("the runtime archive has no symbol index")?;
    let mut names: Vec<String> = libc().collect();
    for symbol in symbols {
        let name = symbol.map_err(|e| e.to_string())?.name();
        if name.starts_with(b"hirsel_") {
            names.push(String::from_utf8(name.to_vec()).map_err(|e| e.to_string())?);
        }
    }
    Ok(names)
}

/// The script of the program `entry` starts: the host's `line`, then the slab
/// image of `entry` and `members`.
fn script(
    line: &[u8],
    target: &str,
    entry: &[u8],
    members: &link_input::Members,
) -> Result<Vec<u8>, NativeStop> {
    let _phase = crate::meter::trace::span("slab link");
    let target = Target::from_triple(target)
        .ok_or_else(|| NativeStop::Link(format!("no link target {target}")))?;
    let launch = {
        use object::{Object as _, ObjectSection as _};
        let file = object::File::parse(entry).map_err(|e| NativeStop::Link(e.to_string()))?;
        match file.section_by_name(hirsel_launch::ELF_SECTION) {
            Some(section) => section
                .data()
                .map_err(|e| NativeStop::Link(e.to_string()))?
                .to_vec(),
            None => Vec::new(),
        }
    };
    let read = |bytes: &[u8]| {
        hirsel_native_link::module_link::LinkMember::read(bytes)
            .map(Arc::new)
            .map_err(|e| NativeStop::Link(format!("slab member: {e}")))
    };
    let mut objects = Vec::with_capacity(members.len() + 1);
    objects.push(read(entry)?);
    for member in members.iter() {
        objects.push(read(member)?);
    }
    let image = hirsel_native_link::module_link::link_slab(target, &objects, launch)
        .map_err(|e| NativeStop::Link(format!("slab link: {e}")))?;
    let mut script = line.to_vec();
    script.extend_from_slice(&image.encode());
    Ok(script)
}

/// The script of the development program `entry_plan` starts, from `objects`, run
/// by the slab host `line`. `Err` names the objects whose stored bytes failed their
/// check.
#[allow(clippy::too_many_arguments)]
pub(super) fn link(
    line: &[u8],
    entry_plan: &crate::native_entry::Plan<'_>,
    objects: &[ObjectProduct],
    options: &NativeOptions,
    (sources, sources_key): (Arc<SourceMap>, Option<ContentHash>),
    revisions: BTreeMap<Identity, ContentHash>,
    (sources_digest, address, build): (ContentHash, ContentHash, ContentHash),
    counters: &mut crate::reach::ReachCounters,
) -> Result<Result<Vec<u8>, Vec<Identity>>, NativeStop> {
    let all: Vec<&ObjectProduct> = objects.iter().collect();
    let members = match link_input::object_members(&all, counters)? {
        Ok(held) => link_input::Members::new(held, hirsel_core_layout::ObjectFormat::Elf),
        Err(refused) => return Ok(Err(refused)),
    };
    let revisions: Vec<_> = revisions
        .into_iter()
        .map(|(identity, revision)| {
            (
                hirsel_core_ir::revision_symbol(identity.digest()),
                revision.0,
            )
        })
        .collect();
    let keys: Vec<_> = objects.iter().map(|o| (o.identity, o.check)).collect();
    let (runtime_sources, uses) =
        crate::native_entry::runtime_sources(&sources, sources_key, &members, &keys)?;
    let entry = {
        let _phase = crate::meter::trace::span("entry object");
        entry_plan
            .emit(
                &options.target,
                &runtime_sources,
                sources_digest,
                &hirsel_core_ir::code_revision(address).0,
                &build.0,
                &revisions,
                (None, uses, (&*members, &keys)),
            )
            .map_err(|error| NativeStop::Link(format!("entry object: {error}")))?
    };
    script(line, &options.target, &entry, &members).map(Ok)
}
