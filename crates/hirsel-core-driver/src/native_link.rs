//! Final ELF link of the checked native inputs.
use super::{BuildProduct, NativeOptions, NativeStop, key};
use crate::native_debug::detached::NativeImage;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_native_link::incremental_link::Collection;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

#[derive(Clone, Copy, serde::Serialize)]
pub(super) struct AssemblyIdentity {
    pub recipe: ContentHash,
    pub recipe_len: u64,
    /// Admitting envelope's `decoded_bytes`: stored on the assembly record, not in the
    /// final ELF link cache key.
    #[serde(skip)]
    pub decoded_bytes: u64,
    pub toolchain: ContentHash,
    pub link_closure: ContentHash,
}

pub(super) struct Assembly {
    pub identity: AssemblyIdentity,
    /// The key that missed before object loading. Remote object loads can
    /// add builder identities and change the final key.
    pub early_miss: Option<ContentHash>,
}

impl Assembly {
    pub fn key(&self, options: &NativeOptions) -> std::io::Result<ContentHash> {
        key(
            "hirsel.recipe-final-link.v7",
            &(self.identity, options.output_kind),
        )
        .map(|key| crate::store::remote::bind(options, key))
    }
}

#[derive(Default)]
pub(super) struct Work {
    pub compiled: usize,
    pub linked: bool,
    pub coverage: Option<Arc<hirsel_core_ir::coverage::Fragment>>,
    pub reach: crate::reach::ReachCounters,
}

pub(super) fn deliver(
    binary: &NativeImage,
    options: &NativeOptions,
    identity: ContentHash,
    address: ContentHash,
    assembly: Option<AssemblyIdentity>,
    work: Work,
) -> Result<BuildProduct, NativeStop> {
    let product = BuildProduct {
        private_variants: binary.private_variants,
        executable: options.output.clone(),
        identity,
        address,
        recipe: assembly.map(|identity| identity.recipe),
        assembly: assembly.map(|identity| {
            super::recipe_build::AssemblyRecord::new(
                ObjectRef {
                    hash: identity.recipe,
                    len: identity.recipe_len,
                },
                identity.toolchain,
                identity.link_closure,
                identity.decoded_bytes,
                &binary.bytes,
                options.recording,
            )
        }),
        placement: None,
        revision: hirsel_core_ir::code_revision(address),
        compiled: work.compiled,
        linked: work.linked,
        observation_mode: options.logical_charge_report.is_some(),
        debug_lines: options.debug_lines,
        reach: work.reach,
        coverage: work.coverage,
    };
    // Copy from integrity-checked bytes even on a hit.
    match binary.deliver(&options.output) {
        Ok(()) => Ok(product),
        Err(error) => Err(NativeStop::Output {
            product: Box::new(product),
            error,
        }),
    }
}

pub(crate) fn command(command: &mut Command) -> Result<Vec<u8>, NativeStop> {
    let result = command
        .output()
        .map_err(|e| NativeStop::Link(format!("launch {command:?}: {e}")))?;
    if !result.status.success() {
        return Err(NativeStop::Link(crate::tool_inputs::tool_failure(
            format_args!("{command:?}"),
            command.get_program(),
            &result,
        )));
    }
    Ok(result.stdout)
}

/// Recapture a vanished link input only if the resulting recipe names the
/// same link frame and remains eligible for closed process entry.
pub(super) fn recapture_checked(
    options: &NativeOptions,
    expected_link: ContentHash,
    closed_image: bool,
    assembling: bool,
) -> Result<crate::tool_inputs::LinkRecipe, NativeStop> {
    let recipe = crate::tool_inputs::recapture_link_recipe(&options.link, &options.target)
        .map_err(|error| NativeStop::Link(format!("direct link refused: {error}")))?;
    if recipe.identity != expected_link {
        let reason = if assembling {
            "link inputs changed during recipe assembly".into()
        } else {
            "link inputs changed during native build".into()
        };
        return Err(NativeStop::Link(reason));
    }
    if closed_image && !recipe.uses_hirsel_launcher(&options.link) {
        return Err(NativeStop::Link(
            "direct link refused: process entry inputs changed".into(),
        ));
    }
    let missing = crate::tool_inputs::missing_recipe_inputs(&recipe);
    if !missing.is_empty() {
        return Err(NativeStop::Link(format!(
            "direct link refused: missing recipe inputs: {}",
            missing
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(recipe)
}

/// The build a recording and its replay share: the executable key without
/// the entry plan, whose launch policy (grants, directories, replay plan) is
/// the only difference between the two links of one build. The image objects
/// are linked as their image unit; the source map enters by its digest, the
/// runtime headers by the compiler identity, which embeds them.
pub(super) fn build_key(
    (toolchain, recipe, objects, archives): (
        ContentHash,
        ContentHash,
        &[ContentHash],
        &[ContentHash],
    ),
    sources: ContentHash,
    options: &NativeOptions,
    link_mode: &str,
) -> std::io::Result<ContentHash> {
    key(
        "hirsel.core-build.v2",
        &(
            options.compiler.0,
            toolchain,
            recipe,
            objects,
            archives,
            sources,
            &options.target,
            options.backend,
            options.optimize,
            options.debug_lines,
            link_mode,
            options.output_kind,
        ),
    )
}

/// The symbol every ELF link keeps: the offline code revision.
const KEPT_REVISION: &str = "hirsel_code_revision";

pub(crate) fn direct_link(
    recipe: &crate::tool_inputs::LinkRecipe,
    inputs: &[PathBuf],
    whole: Option<&Path>,
    output: &Path,
    optimize: bool,
    debug_lines: bool,
    emit_relocations: bool,
) -> Result<(), NativeStop> {
    let options = (optimize, debug_lines, emit_relocations);
    link_editor(recipe, inputs, whole, output, options, false).map(drop)
}

/// [`direct_link`] for a resident compiler, which patches later edits into
/// the executable: also what the link collected, by the slots of
/// `resident_link::slots` (the entry object is the first input and the
/// bundle `whole`). `None` when a recipe argument is not one the link
/// closure knows, so the names the link keeps are not known either.
pub(crate) fn direct_link_collecting(
    recipe: &crate::tool_inputs::LinkRecipe,
    inputs: &[PathBuf],
    whole: &Path,
    output: &Path,
    options: (bool, bool, bool),
) -> Result<Option<Collection>, NativeStop> {
    let report = link_editor(recipe, inputs, Some(whole), output, options, true)?;
    match hirsel_core_layout::Target::from_triple(&recipe.target).map(|t| t.object_format()) {
        Some(hirsel_core_layout::ObjectFormat::Elf) => {}
        // A development Mach-O link strips nothing.
        Some(hirsel_core_layout::ObjectFormat::MachO) => return Ok(Some(Collection::default())),
        None => return Ok(None),
    }
    let Some(mut roots) = hirsel_native_link::link_closure::kept_names(
        &recipe.args,
        crate::tool_inputs::INPUT_MARKER,
    ) else {
        return Ok(None);
    };
    roots.push(KEPT_REVISION.into());
    // lld names an object as the command line does, and a bundle member as
    // `<bundle>(<member>)`; a member's name is its index (`link_input`).
    let entry = std::path::absolute(&inputs[0])?;
    let (entry, bundle) = (entry.as_os_str().as_bytes(), whole.as_os_str().as_bytes());
    let slot = |file: &[u8]| {
        if file == entry {
            return Some(0);
        }
        let member = file.strip_prefix(bundle)?.strip_prefix(b"(")?;
        let member = std::str::from_utf8(member.strip_suffix(b")")?).ok()?;
        Some(member.parse::<usize>().ok()? + 1)
    };
    Ok(Some(Collection::of(&report, &slot, roots)))
}

/// Run the link editor; its standard output, where ld.lld reports each
/// section it removes when `report_collected`.
fn link_editor(
    recipe: &crate::tool_inputs::LinkRecipe,
    inputs: &[PathBuf],
    whole: Option<&Path>,
    output: &Path,
    (optimize, debug_lines, emit_relocations): (bool, bool, bool),
    report_collected: bool,
) -> Result<Vec<u8>, NativeStop> {
    // The editor runs under an empty environment, in an empty directory of
    // its own: a script's relative name finds nothing there
    // (crate::link_closure). It writes a fixed relative name there, since
    // the output's name enters the executable (a version script's base
    // definition), and the executable is then moved to `output`.
    let parent = crate::executable::output_directory(output)?;
    let directory = tempfile::tempdir_in(parent)?;
    let mut process = recipe.linker.command();
    process.current_dir(directory.path());
    let format = hirsel_core_layout::Target::from_triple(&recipe.target)
        .ok_or_else(|| NativeStop::Link(format!("no link target {}", recipe.target)))?
        .object_format();
    match format {
        hirsel_core_layout::ObjectFormat::Elf => {}
        hirsel_core_layout::ObjectFormat::MachO => {
            macho_link(process, directory, recipe, inputs, whole, output, optimize)?;
            return Ok(Vec::new());
        }
    }
    // Both profiles discard unreferenced runtime sections and keep the offline revision.
    process.arg("--gc-sections");
    process.arg(format!("--threads={}", hirsel_guard::jobs().max(1)));
    process.arg(format!("--undefined={KEPT_REVISION}"));
    if report_collected {
        process.arg("--print-gc-sections");
    }
    if optimize {
        process.args(["--icf=safe", "-z", "keep-text-section-prefix"]);
    }
    // Keep the table independently readable in stripped images. It shares
    // a page with the unwind metadata where the segment layout permits.
    let sites = hirsel_core_layout::source_positions::ELF_SECTION;
    let layout = tempfile::NamedTempFile::new_in(parent)?;
    std::fs::write(
        layout.path(),
        format!("SECTIONS {{\n{sites} : {{ *({sites}) }}\n}} INSERT AFTER .eh_frame;\n"),
    )?;
    process.arg("-T").arg(std::path::absolute(layout.path())?);
    if !debug_lines {
        process.arg("--strip-debug");
    }
    if emit_relocations {
        process.arg("--emit-relocs");
    }
    let mut inserted = false;
    for argument in &recipe.args {
        if argument == crate::tool_inputs::INPUT_MARKER {
            for input in inputs {
                // The bundle of the link's objects loads every member.
                if whole == Some(input.as_path()) {
                    process
                        .args(["--push-state", "--whole-archive"])
                        .arg(input)
                        .arg("--pop-state");
                } else {
                    process.arg(std::path::absolute(input)?);
                }
            }
            inserted = true;
        } else {
            process.arg(argument);
        }
    }
    if !inserted {
        return Err(NativeStop::Link(
            "direct link recipe has no input marker".into(),
        ));
    }
    if !optimize {
        process.arg("-O0");
    }
    process.arg("-o").arg("program");
    let report = command(&mut process)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "linker scratch; publishes nothing a reader trusts after a crash (executable::write publishes)"
    )]
    std::fs::rename(directory.path().join("program"), output)?;
    Ok(report)
}

/// The Mach-O link: ld64 takes the objects through a file
/// list, the bundle with `-force_load`, and dead-strips per atom. It writes no
/// debug map (`-S`): the detached debug file holds the image's DWARF. The
/// fixed name "program" is also the code signature's identifier, so a cross
/// and a native link sign alike. Every link keeps ld64's `LC_UUID`, a digest
/// of the image: dyld refuses an arm64 executable without one ("missing
/// LC_UUID load command", macOS 26), so a dev link's debug file is its dSYM,
/// as a release link's is.
fn macho_link(
    mut process: std::process::Command,
    directory: tempfile::TempDir,
    recipe: &crate::tool_inputs::LinkRecipe,
    inputs: &[PathBuf],
    whole: Option<&Path>,
    output: &Path,
    optimize: bool,
) -> Result<(), NativeStop> {
    let mut inserted = false;
    for argument in &recipe.args {
        if argument == crate::tool_inputs::INPUT_MARKER {
            let mut list = String::new();
            for input in inputs {
                // The bundle of the link's objects loads every member.
                let bundle = whole == Some(input.as_path());
                let input = std::path::absolute(input)?;
                if bundle {
                    process.arg("-force_load").arg(&input);
                } else {
                    let name = input.to_str().ok_or_else(|| {
                        NativeStop::Link(format!("non-UTF-8 link input {}", input.display()))
                    })?;
                    list.push_str(name);
                    list.push('\n');
                }
            }
            let path = directory.path().join("inputs");
            std::fs::write(&path, list)?;
            process.arg("-filelist").arg(path);
            inserted = true;
        } else {
            process.arg(argument);
        }
    }
    if !inserted {
        return Err(NativeStop::Link(
            "direct link recipe has no input marker".into(),
        ));
    }
    if optimize {
        process.arg("-dead_strip");
    }
    if crate::working_sets::in_link_batch() {
        process.arg("--threads=1");
    }
    process.arg("-S");
    process.arg("-o").arg("program");
    command(&mut process)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "linker scratch; publishes nothing a reader trusts after a crash (executable::write publishes)"
    )]
    std::fs::rename(directory.path().join("program"), output)?;
    Ok(())
}

/// Load every object's native debug rows, returning any damaged instances.
pub(super) fn load_debug_rows(
    objects: &[super::ObjectProduct],
) -> Result<
    Result<Vec<Arc<hirsel_core_ir::source::NativeDebug>>, Vec<hirsel_core_ir::Identity>>,
    NativeStop,
> {
    let mut rows = Vec::with_capacity(objects.len());
    let mut refused = Vec::new();
    for object in objects {
        match (&object.debug, &object.debug_record) {
            (Some(debug), _) => rows.push(Arc::clone(debug)),
            (None, Some((store, address))) => {
                match crate::native_object::load_debug_shared(store, *address)? {
                    Some(debug) => rows.push(debug),
                    None => refused.push(object.instance.clone()),
                }
            }
            (None, None) => rows.extend(object.staged_debug()?.map(Arc::new)),
        }
    }
    if !refused.is_empty() {
        return Ok(Err(refused));
    }
    Ok(Ok(rows))
}

/// Emit an embedded ELF debug object next to `entry.o` when `--debug-lines` is enabled.
pub(super) fn emit_debug_object(
    rows: &[Arc<hirsel_core_ir::source::NativeDebug>],
    sources: &hirsel_core_ir::source::SourceMap,
    entry_plan: &crate::native_entry::Plan<'_>,
    target: &str,
    dir: &Path,
) -> Result<PathBuf, NativeStop> {
    let debug = hirsel_native_link::native_debug::bind(
        rows.iter().map(|d| &**d),
        sources,
        entry_plan.release_debug_sites,
        entry_plan.remarks,
        target,
    )
    .map_err(|error| NativeStop::Link(format!("native debug binding: {error}")))?;
    let path = dir.join("debug.o");
    std::fs::write(&path, debug)?;
    Ok(path)
}

/// One-shot full link with no foreign archives: stream `members` into a sealed
/// bundle while dropping their heap copies, settle mapped packs, and run lld.
pub(super) fn link_bundled_once(
    members: super::link_input::Members,
    mut inputs: Vec<PathBuf>,
    options: &NativeOptions,
    output: &Path,
    recipe: &crate::tool_inputs::LinkRecipe,
    recapture: impl FnOnce() -> Result<crate::tool_inputs::LinkRecipe, NativeStop>,
) -> Result<Option<Arc<Vec<u8>>>, NativeStop> {
    let bundle = members.into_bundle()?;
    crate::working_sets::settle_for_link();
    let bundle_path = bundle.path()?;
    inputs.insert(1, bundle_path.clone());
    inputs.push(options.runtime.clone());
    let run_once = |recipe: &crate::tool_inputs::LinkRecipe| {
        let _phase = crate::meter::trace::span("full link");
        crate::resident_link::full(
            recipe,
            &inputs,
            &bundle_path,
            output,
            (options.optimize, options.debug_lines, false),
            None,
        )
    };
    let linked = match run_once(recipe) {
        Ok(image) => image,
        Err(first) => {
            if matches!(first, NativeStop::Archive(_))
                || crate::tool_inputs::missing_recipe_inputs(recipe).is_empty()
            {
                return Err(first);
            }
            run_once(&recapture()?)?
        }
    };
    drop(bundle);
    Ok(linked)
}

/// Bind detached DWARF against the linked executable and, on ELF `--release`
/// builds, strip `.symtab` and its linked `.strtab` from the delivered image
/// while keeping every program header, allocatable section, `.note.gnu.build-id`,
/// `.eh_frame`, `.rodata.hirsel_sites`, and any embedded `.debug_*` sections.
#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_image<'a>(
    strip_elf: bool,
    bytes: Arc<Vec<u8>>,
    rows: impl IntoIterator<Item = &'a Arc<hirsel_core_ir::source::NativeDebug>>,
    sources: &hirsel_core_ir::source::SourceMap,
    sources_key: Option<ContentHash>,
    release_debug_sites: &[hirsel_core_ir::source::ReleaseSite],
    remarks: &[hirsel_core_ir::source::CodegenRemark],
    private_variants: usize,
) -> Result<NativeImage, NativeStop> {
    let mut debug = {
        let _phase = crate::meter::trace::span("detached DWARF");
        crate::native_debug::positions::bind_detached(
            rows,
            sources,
            sources_key,
            release_debug_sites,
            remarks,
            &bytes,
        )
        .map_err(|error| NativeStop::Link(format!("native debug binding: {error}")))?
    };
    let bytes = if strip_elf {
        let stripped = Arc::new(strip_elf_symtab(&bytes)?);
        retarget_detached_digest(&mut debug, &stripped)?;
        stripped
    } else {
        bytes
    };
    Ok(NativeImage::new(bytes, debug, private_variants))
}

/// If the detached debug object identifies the image by exact byte digest
/// (no GNU build ID), update its `.note.hirsel.image-digest` payload in place
/// to match `stripped`.
fn retarget_detached_digest(debug: &mut [u8], stripped: &[u8]) -> Result<(), NativeStop> {
    use object::{Object as _, ObjectSection as _};

    const IMAGE_NOTE: &str = ".note.hirsel.image-digest";
    const HEADER_LEN: usize = 20; // 12-byte Nhdr + b"Hirsel\0" padded to 4 bytes

    let range = {
        let parsed = object::File::parse(&*debug)
            .map_err(|error| NativeStop::Link(format!("parse detached debug: {error}")))?;
        let Some(section) = parsed.section_by_name(IMAGE_NOTE) else {
            return Ok(());
        };
        let Some((offset, size)) = section.file_range() else {
            return Ok(());
        };
        let start = usize::try_from(offset)
            .ok()
            .and_then(|o| o.checked_add(HEADER_LEN))
            .ok_or_else(|| NativeStop::Link("detached image-digest note offset overflow".into()))?;
        let end = start
            .checked_add(32)
            .ok_or_else(|| NativeStop::Link("detached image-digest note end overflow".into()))?;
        if usize::try_from(size)
            .ok()
            .is_none_or(|s| s < HEADER_LEN + 32)
            || end > debug.len()
        {
            return Err(NativeStop::Link(
                "detached image-digest note is truncated".into(),
            ));
        }
        start..end
    };
    let digest = hirsel_native_link::native_debug::ImageDigest::Detached.hash(stripped);
    debug[range].copy_from_slice(&digest.0);
    Ok(())
}

/// Strip `.symtab` (and its linked non-allocatable `.strtab` / `SHT_SYMTAB_SHNDX`)
/// from a linked ELF64 little-endian executable while preserving every program
/// header, allocatable section, and any embedded `.debug_*` sections.
pub(crate) fn strip_elf_symtab(bytes: &[u8]) -> Result<Vec<u8>, NativeStop> {
    const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
    const ELFCLASS64: u8 = 2;
    const ELFDATA2LSB: u8 = 1;
    const EHDR_SIZE: usize = 64;
    const SHDR_SIZE: usize = 64;
    const SHT_SYMTAB: u32 = 2;
    const SHT_STRTAB: u32 = 3;
    const SHT_NOBITS: u32 = 8;
    const SHT_SYMTAB_SHNDX: u32 = 18;
    const SHF_ALLOC: u64 = 0x2;
    const SHF_INFO_LINK: u64 = 0x40;
    const SHN_LORESERVE: usize = 0xff00;
    const SHN_XINDEX: u16 = 0xffff;
    const PN_XNUM: u16 = 0xffff;

    let fail = |msg: &str| NativeStop::Link(format!("strip ELF symtab: {msg}"));
    let u16_at = |buf: &[u8], at: usize| -> Result<u16, NativeStop> {
        let slice: [u8; 2] = buf
            .get(at..at + 2)
            .ok_or_else(|| fail("truncated header"))?
            .try_into()
            .unwrap();
        Ok(u16::from_le_bytes(slice))
    };
    let u32_at = |buf: &[u8], at: usize| -> Result<u32, NativeStop> {
        let slice: [u8; 4] = buf
            .get(at..at + 4)
            .ok_or_else(|| fail("truncated header"))?
            .try_into()
            .unwrap();
        Ok(u32::from_le_bytes(slice))
    };
    let u64_at = |buf: &[u8], at: usize| -> Result<u64, NativeStop> {
        let slice: [u8; 8] = buf
            .get(at..at + 8)
            .ok_or_else(|| fail("truncated header"))?
            .try_into()
            .unwrap();
        Ok(u64::from_le_bytes(slice))
    };

    if bytes.len() < EHDR_SIZE
        || &bytes[..4] != ELF_MAGIC
        || bytes[4] != ELFCLASS64
        || bytes[5] != ELFDATA2LSB
    {
        return Err(fail("expected 64-bit little-endian ELF"));
    }

    let phoff = usize::try_from(u64_at(bytes, 32)?).map_err(|_| fail("phoff overflow"))?;
    let shoff = usize::try_from(u64_at(bytes, 40)?).map_err(|_| fail("shoff overflow"))?;
    let phentsize = usize::from(u16_at(bytes, 54)?);
    let raw_phnum = u16_at(bytes, 56)?;
    let shentsize = usize::from(u16_at(bytes, 58)?);
    let raw_shnum = u16_at(bytes, 60)?;
    let raw_shstrndx = u16_at(bytes, 62)?;

    if shoff == 0 || (raw_shnum == 0 && bytes.len() < shoff.saturating_add(SHDR_SIZE)) {
        return Ok(bytes.to_vec());
    }
    if shentsize != SHDR_SIZE {
        return Err(fail("unexpected section header size"));
    }
    let shdr0 = bytes
        .get(shoff..shoff + SHDR_SIZE)
        .ok_or_else(|| fail("truncated section header 0"))?;
    let shnum = if raw_shnum == 0 {
        usize::try_from(u64_at(shdr0, 32)?).map_err(|_| fail("shnum overflow"))?
    } else {
        usize::from(raw_shnum)
    };
    if shnum == 0 {
        return Ok(bytes.to_vec());
    }
    let shstrndx = if raw_shstrndx == SHN_XINDEX {
        usize::try_from(u32_at(shdr0, 40)?).map_err(|_| fail("shstrndx overflow"))?
    } else {
        usize::from(raw_shstrndx)
    };
    let phnum = if raw_phnum == PN_XNUM {
        usize::try_from(u32_at(shdr0, 44)?).map_err(|_| fail("phnum overflow"))?
    } else {
        usize::from(raw_phnum)
    };

    let sh_table_end = shoff
        .checked_add(
            shnum
                .checked_mul(SHDR_SIZE)
                .ok_or_else(|| fail("section header table overflow"))?,
        )
        .ok_or_else(|| fail("section header table overflow"))?;
    if sh_table_end > bytes.len() {
        return Err(fail("section header table out of bounds"));
    }

    struct Section {
        raw: [u8; SHDR_SIZE],
        sh_type: u32,
        sh_flags: u64,
        sh_offset: usize,
        sh_size: usize,
        sh_link: u32,
        sh_info: u32,
        sh_addralign: usize,
    }

    let mut sections = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let start = shoff + i * SHDR_SIZE;
        let raw: [u8; SHDR_SIZE] = bytes[start..start + SHDR_SIZE].try_into().unwrap();
        sections.push(Section {
            sh_type: u32_at(&raw, 4)?,
            sh_flags: u64_at(&raw, 8)?,
            sh_offset: usize::try_from(u64_at(&raw, 24)?)
                .map_err(|_| fail("sh_offset overflow"))?,
            sh_size: usize::try_from(u64_at(&raw, 32)?).map_err(|_| fail("sh_size overflow"))?,
            sh_link: u32_at(&raw, 40)?,
            sh_info: u32_at(&raw, 44)?,
            sh_addralign: usize::try_from(u64_at(&raw, 48)?)
                .map_err(|_| fail("sh_addralign overflow"))?,
            raw,
        });
    }

    let mut remove = vec![false; shnum];
    for i in 1..shnum {
        let sec = &sections[i];
        if (sec.sh_flags & SHF_ALLOC) != 0 {
            continue;
        }
        if sec.sh_type == SHT_SYMTAB || sec.sh_type == SHT_SYMTAB_SHNDX {
            remove[i] = true;
            if sec.sh_type == SHT_SYMTAB {
                let link = sec.sh_link as usize;
                if link > 0
                    && link < shnum
                    && link != shstrndx
                    && sections[link].sh_type == SHT_STRTAB
                    && (sections[link].sh_flags & SHF_ALLOC) == 0
                {
                    remove[link] = true;
                }
            }
        }
    }
    if !remove.iter().any(|&drop| drop) {
        return Ok(bytes.to_vec());
    }

    let mut alloc_end = EHDR_SIZE;
    if phnum > 0 {
        if phentsize < 40 {
            return Err(fail("unexpected program header size"));
        }
        let ph_table_end = phoff
            .checked_add(
                phnum
                    .checked_mul(phentsize)
                    .ok_or_else(|| fail("program header table overflow"))?,
            )
            .ok_or_else(|| fail("program header table overflow"))?;
        if ph_table_end > bytes.len() {
            return Err(fail("program header table out of bounds"));
        }
        alloc_end = alloc_end.max(ph_table_end);
        for i in 0..phnum {
            let at = phoff + i * phentsize;
            let p_offset =
                usize::try_from(u64_at(bytes, at + 8)?).map_err(|_| fail("p_offset overflow"))?;
            let p_filesz =
                usize::try_from(u64_at(bytes, at + 32)?).map_err(|_| fail("p_filesz overflow"))?;
            let end = p_offset
                .checked_add(p_filesz)
                .ok_or_else(|| fail("segment end overflow"))?;
            if end > bytes.len() {
                return Err(fail("segment out of bounds"));
            }
            alloc_end = alloc_end.max(end);
        }
    }
    for (i, sec) in sections.iter().enumerate().skip(1) {
        if (sec.sh_flags & SHF_ALLOC) != 0 && sec.sh_type != SHT_NOBITS {
            let end = sec
                .sh_offset
                .checked_add(sec.sh_size)
                .ok_or_else(|| fail("section end overflow"))?;
            if end > bytes.len() {
                return Err(fail("allocatable section out of bounds"));
            }
            alloc_end = alloc_end.max(end);
        } else if remove[i] && sec.sh_offset < alloc_end {
            return Err(fail("symbol table overlaps mapped segments"));
        }
    }

    let mut remap = vec![None; shnum];
    let mut kept_indices = Vec::with_capacity(shnum);
    for (old, &drop) in remove.iter().enumerate() {
        if !drop {
            remap[old] = Some(kept_indices.len());
            kept_indices.push(old);
        }
    }
    let new_shstrndx = if shstrndx == 0 {
        0
    } else {
        remap
            .get(shstrndx)
            .and_then(|&idx| idx)
            .ok_or_else(|| fail("missing section header string table"))?
    };

    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..alloc_end]);

    let mut new_shdrs: Vec<[u8; SHDR_SIZE]> = Vec::with_capacity(kept_indices.len());
    for &old in &kept_indices {
        let sec = &sections[old];
        let mut raw = sec.raw;
        if old > 0 {
            if sec.sh_link != 0 {
                let target = sec.sh_link as usize;
                let mapped = remap
                    .get(target)
                    .and_then(|&idx| idx)
                    .ok_or_else(|| fail("kept section links to stripped symtab"))?;
                raw[40..44].copy_from_slice(&(mapped as u32).to_le_bytes());
            }
            if (sec.sh_flags & SHF_INFO_LINK) != 0 && sec.sh_info != 0 {
                let target = sec.sh_info as usize;
                let mapped = remap
                    .get(target)
                    .and_then(|&idx| idx)
                    .ok_or_else(|| fail("kept section sh_info links to stripped symtab"))?;
                raw[44..48].copy_from_slice(&(mapped as u32).to_le_bytes());
            }
            if sec.sh_type != SHT_NOBITS && (sec.sh_flags & SHF_ALLOC) == 0 {
                let end = sec
                    .sh_offset
                    .checked_add(sec.sh_size)
                    .ok_or_else(|| fail("non-alloc section end overflow"))?;
                if end > bytes.len() {
                    return Err(fail("non-alloc section out of bounds"));
                }
                if sec.sh_offset >= alloc_end {
                    let align = sec.sh_addralign.max(1);
                    if align.is_power_of_two() {
                        let rem = out.len() % align;
                        if rem != 0 {
                            out.resize(out.len() + (align - rem), 0);
                        }
                    }
                    let new_offset = out.len() as u64;
                    out.extend_from_slice(&bytes[sec.sh_offset..end]);
                    raw[24..32].copy_from_slice(&new_offset.to_le_bytes());
                } else if end > alloc_end {
                    return Err(fail("non-alloc section straddles mapped segments"));
                }
            }
        }
        new_shdrs.push(raw);
    }

    let rem = out.len() % 8;
    if rem != 0 {
        out.resize(out.len() + (8 - rem), 0);
    }
    let new_shoff = out.len() as u64;
    let new_shnum = new_shdrs.len();
    if new_shnum >= SHN_LORESERVE {
        out[60..62].copy_from_slice(&0u16.to_le_bytes());
        new_shdrs[0][32..40].copy_from_slice(&(new_shnum as u64).to_le_bytes());
    } else {
        out[60..62].copy_from_slice(&(new_shnum as u16).to_le_bytes());
        new_shdrs[0][32..40].copy_from_slice(&0u64.to_le_bytes());
    }
    if new_shstrndx >= SHN_LORESERVE {
        out[62..64].copy_from_slice(&SHN_XINDEX.to_le_bytes());
        new_shdrs[0][40..44].copy_from_slice(&(new_shstrndx as u32).to_le_bytes());
    } else {
        out[62..64].copy_from_slice(&(new_shstrndx as u16).to_le_bytes());
        new_shdrs[0][40..44].copy_from_slice(&0u32.to_le_bytes());
    }
    out[40..48].copy_from_slice(&new_shoff.to_le_bytes());
    for shdr in &new_shdrs {
        out.extend_from_slice(shdr);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{finalize_image, strip_elf_symtab};
    use hirsel_native_link::native_debug::{SymbolSource, resolve_symbols, source_positions};
    use object::Object as _;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Arc;

    #[test]
    fn strip_elf_symtab_drops_symbol_tables_and_preserves_debug_and_detached_binding() {
        use hirsel_core_ir::source::*;

        let dir = tempfile::tempdir().unwrap();
        let bin = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
        let source = dir.path().join("main.s");
        let object = dir.path().join("main.o");
        std::fs::write(
            &source,
            "\
            .text\n.globl start\n.type start, %function\n.globl __hirsel_debug_test\n\
            start:\n__hirsel_debug_test:\n.cfi_startproc\nret\n.cfi_endproc\n.size start, .-start\n",
        )
        .unwrap();
        assert!(
            Command::new(bin.join("clang"))
                .args(["--target=x86_64-unknown-linux-gnu", "-g", "-c"])
                .arg(&source)
                .arg("-o")
                .arg(&object)
                .status()
                .unwrap()
                .success()
        );
        let map = SourceMap {
            files: vec![SourceFile {
                path: "app@1/main.hirsel".into(),
                digest: hirsel_core_ids::ContentHash([0; 32]),
                text: "\n x".into(),
            }],
            items: [(
                hirsel_core_ids::DefPath::from_full("app@1/main/main").unwrap(),
                ItemSource {
                    file: 0,
                    file_offset: 0,
                },
            )]
            .into(),
            ..Default::default()
        };
        let debug = Arc::new(NativeDebug {
            items: map.items.keys().cloned().collect(),
            sections: vec![CodeSection {
                symbol: "__hirsel_debug_test".into(),
                size: 1,
            }],
            sequences: vec![LineSequence {
                range: CodeRange {
                    section: 0,
                    begin: 0,
                    end: 1,
                },
                rows: vec![LineRow {
                    offset: 0,
                    source: Some(NativeLocation { item: 0, start: 2 }),
                }],
            }],
            ..Default::default()
        });

        for (style, keep_debug) in [
            ("--build-id=0x123456", false),
            ("--build-id=none", false),
            ("--build-id=0xabcdef", true),
        ] {
            let image = dir.path().join(format!("img-{style}-{keep_debug}"));
            let mut ld = Command::new(bin.join("ld.lld"));
            ld.arg(style).args(["-e", "start", "-o"]).arg(&image);
            if !keep_debug {
                ld.arg("--strip-debug");
            }
            ld.arg(&object);
            assert!(ld.status().unwrap().success());

            let unstripped = std::fs::read(&image).unwrap();
            let parsed_before = object::File::parse(unstripped.as_slice()).unwrap();
            assert!(parsed_before.section_by_name(".symtab").is_some());

            let binary = finalize_image(
                true,
                Arc::new(unstripped.clone()),
                [&debug],
                &map,
                None,
                &[],
                &[],
                0,
            )
            .unwrap();
            assert!(
                binary.bytes.len() < unstripped.len(),
                "stripped ELF must shrink ({} vs {})",
                binary.bytes.len(),
                unstripped.len()
            );
            let parsed = object::File::parse(binary.bytes.as_slice()).unwrap();
            assert!(parsed.section_by_name(".symtab").is_none());
            assert!(parsed.section_by_name(".strtab").is_none());
            assert_eq!(parsed.symbols().count(), 0);
            assert!(parsed.section_by_name(".eh_frame").is_some());
            assert_eq!(
                parsed.section_by_name(".debug_line").is_some(),
                keep_debug,
                "embedded debug_line preservation mismatch for keep_debug={keep_debug}"
            );
            assert_eq!(
                parsed.build_id().unwrap(),
                parsed_before.build_id().unwrap(),
                "GNU build ID must survive stripping"
            );

            binary.deliver(&image).unwrap();
            if !keep_debug {
                let SymbolSource::DetachedDwarf(rows) =
                    resolve_symbols(&image, &binary.bytes, None).unwrap()
                else {
                    panic!("expected detached DWARF for stripped release image ({style})");
                };
                assert_eq!(
                    source_positions(&rows).unwrap(),
                    [("/hirsel-source/app@1/main.hirsel".into(), 2, 2)]
                );
            }
            // Idempotent when already stripped.
            assert_eq!(strip_elf_symtab(&binary.bytes).unwrap(), *binary.bytes);
        }
    }
}
