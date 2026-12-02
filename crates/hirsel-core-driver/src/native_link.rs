//! Final ELF link of the checked native inputs.
use super::{BuildProduct, NativeOptions, NativeStop, key};
use crate::native_debug::detached::NativeImage;
use hirsel_core_ids::ContentHash;
use hirsel_native_link::incremental_link::Collection;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

#[derive(Clone, Copy, serde::Serialize)]
pub(super) struct AssemblyIdentity {
    pub recipe: ContentHash,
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
                identity.recipe,
                identity.toolchain,
                identity.link_closure,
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
        return Err(NativeStop::Link(format!(
            "{command:?}: {}\n{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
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
    let parent = output.parent().filter(|p| !p.as_os_str().is_empty());
    let directory = tempfile::tempdir_in(parent.unwrap_or(Path::new(".")))?;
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
    let layout = tempfile::NamedTempFile::new_in(parent.unwrap_or(Path::new(".")))?;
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
    process.arg("-S");
    process.arg("-o").arg("program");
    command(&mut process)?;
    std::fs::rename(directory.path().join("program"), output)?;
    Ok(())
}
