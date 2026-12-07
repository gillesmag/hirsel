//! Development slab programs (Gavel CS-3, part 1; CS-1).
//!
//! A pure development program on its own Linux host without an assembly record
//! needs no link editor. `module_link` places its objects and entry object into one slab
//! image of two bands, binding every name the objects do not define to the slab
//! host by name. The delivered script uses a fixed shell interpreter and execs
//! `HOST SCRIPT ARGS...`. The host maps the image, binds its
//! imports and runs its `main` (`hirsel_native_host::slab_host`). Under CS-1 a slab
//! program owes an executable's observable behaviour, not its bytes.
//!
//! The host is the runtime archive and a generated entry that tables every name
//! the runtime defines. It is linked once per compiler, toolchain, recipe and
//! target, and kept in the store's `slab/` directory under that key: a stored
//! script names its host by that path, so the path enters the script's key.
//! `cache gc` evicts a host no process holds (`store::collect`); every build
//! that delivers a script, a link slot's included, names its host here first,
//! which links it again and holds it for as long as the process runs.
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

/// The launcher prefix of every script this build delivers, naming its slab host,
/// linked first when the store holds none under its key. None when the runtime
/// archive defines no host start, so this build links an executable.
pub(super) fn host(
    store: &Store,
    options: &NativeOptions,
    toolchain: ContentHash,
    recipe: &LinkRecipe,
) -> Result<Option<Vec<u8>>, NativeStop> {
    let key = super::key(
        "hirsel.slab-host.v2",
        &(
            options.compiler.0,
            toolchain,
            recipe.identity,
            &options.target,
        ),
    )?;
    let path = store.root().join("slab").join(key.to_string());
    let prefix = hirsel_mod::slab::script_prefix(path.as_os_str().as_encoded_bytes());
    // One link per host and process; another process's link of the same host
    // writes the same bytes by the same rename. The process holds each host
    // it named (`collect::pin_file`) until it exits, so `gc` never evicts a
    // host a script it delivered still names; the pins are by path, since
    // one process may build into more than one store. The set holds the keys
    // whose runtime defines no host start, read once per process.
    type Hosts = (
        std::collections::BTreeSet<ContentHash>,
        BTreeMap<std::path::PathBuf, std::fs::File>,
    );
    static HOSTS: std::sync::Mutex<Hosts> =
        std::sync::Mutex::new((std::collections::BTreeSet::new(), BTreeMap::new()));
    let mut hosts = HOSTS.lock().unwrap_or_else(|e| e.into_inner());
    let (startless, held) = &mut *hosts;
    if held.contains_key(&path) {
        return Ok(Some(prefix));
    }
    if startless.contains(&key) {
        return Ok(None);
    }
    let mut linked = None;
    let mut wrote_new = false;
    loop {
        if let Some(pin) = crate::store::collect::pin_file(&path)? {
            if wrote_new {
                crate::store::collect::commit_entry(&path)?;
            }
            held.insert(path, pin);
            return Ok(Some(prefix));
        }
        // Absent, or evicted between its write and its pin: write it again,
        // never over a host another process wrote and may hold meanwhile.
        let bytes = match &linked {
            Some(bytes) => bytes,
            None => match link_host(store, options, recipe)? {
                Some(bytes) => linked.insert(bytes),
                None => {
                    startless.insert(key);
                    return Ok(None);
                }
            },
        };
        let slab_dir = path.parent().expect("a slab host lives in slab/");
        let _slab_lock = crate::store::collect::hold_slab_dir(slab_dir)?;
        wrote_new = crate::executable::write_new(&path, bytes, 0o755)?;
    }
}

/// The slab host's bytes, linked from the runtime archive and an entry that
/// tables its names; none when the archive defines no host start.
fn link_host(
    store: &Store,
    options: &NativeOptions,
    recipe: &LinkRecipe,
) -> Result<Option<Vec<u8>>, NativeStop> {
    let _phase = crate::meter::trace::span("slab host link");
    let target = Target::from_triple(&options.target)
        .ok_or_else(|| NativeStop::Link(format!("no link target {}", options.target)))?;
    let names = runtime_names(&std::fs::read(&options.runtime)?)
        .map_err(|e| NativeStop::Link(format!("slab host runtime: {e}")))?;
    if !names
        .iter()
        .any(|name| name == crate::native_entry::slab_host::MAIN)
    {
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
    Ok(Some(std::fs::read(&output)?))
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

/// The script of the program `entry` starts: the host's launcher prefix, then the slab
/// image of `entry` and `members`.
fn script(
    prefix: &[u8],
    target: &str,
    entry: &[u8],
    members: Vec<Arc<[u8]>>,
    instances: &[ObjectProduct],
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
    let mut raw = Vec::with_capacity(members.len() + 1);
    raw.push(Arc::from(entry));
    raw.extend(members);
    let objects = hirsel_native_link::module_link::LinkMember::read_all_shared(raw)
        .map_err(|e| NativeStop::Link(format!("slab member: {e}")))?;
    let mut image = hirsel_native_link::module_link::link_slab(target, &objects, launch)
        .map_err(|e| NativeStop::Link(format!("slab link: {e}")))?;
    drop(objects);
    // An instance's C bridge is its identity's link name and its body that name
    // plus `.body`. A slab has no detached debug file, so these names are how a
    // profiler finds definitions.
    let definitions: std::collections::HashMap<String, String> = instances
        .iter()
        .map(|o| (o.instance.symbol(), o.instance.definition.to_string()))
        .collect();
    for symbol in &mut image.symbols {
        let link = symbol.name.strip_suffix(".body").unwrap_or(&symbol.name);
        if let Some(definition) = definitions.get(link) {
            symbol.definition.clone_from(definition);
        }
    }
    crate::working_sets::release_unused_pages();
    Ok(image.encode_with_prefix(prefix))
}

/// The script of the development program `entry_plan` starts, from `objects`, run
/// by the slab host named in `prefix`. `Err` names the objects whose stored bytes failed their
/// check.
#[allow(clippy::too_many_arguments)]
pub(super) fn link(
    prefix: &[u8],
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
    script(prefix, &options.target, &entry, members.into_vec(), objects).map(Ok)
}
