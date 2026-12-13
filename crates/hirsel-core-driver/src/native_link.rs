//! Final ELF link of the checked native inputs.
use super::{BuildProduct, NativeOptions, NativeStop, key};
use crate::native_debug::detached::{ImageBytes, NativeImage};
#[path = "native_link/strip.rs"]
mod strip;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_native_link::incremental_link::Collection;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use strip::strip_elf_metadata;

#[path = "host/linker_process.rs"]
mod linker_process;
pub use linker_process::command;
use linker_process::linker_command;

#[derive(Clone, Copy, serde::Serialize)]
pub struct AssemblyIdentity {
    pub recipe: ContentHash,
    pub recipe_len: u64,
    /// Admitting envelope's `decoded_bytes`: stored on the assembly record, not in the
    /// final ELF link cache key.
    #[serde(skip)]
    pub decoded_bytes: u64,
    pub toolchain: ContentHash,
    pub link_closure: ContentHash,
}

pub struct Assembly {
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
        .map(|key| crate::remote::bind(options, key))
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
    let mut product = BuildProduct {
        debug_file: None,
        private_variants: binary.private_variants,
        executable: options.output.clone(),
        identity,
        address,
        recipe: assembly.map(|identity| identity.recipe),
        assembly: assembly.map(|identity| {
            super::recipe_build::AssemblyRecord::with_digest(
                ObjectRef {
                    hash: identity.recipe,
                    len: identity.recipe_len,
                },
                identity.toolchain,
                identity.link_closure,
                identity.decoded_bytes,
                binary.assembly_digest.unwrap_or_else(|| {
                    hirsel_native_link::native_debug::ImageDigest::Assembly.hash(&binary.bytes)
                }),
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
    match binary.deliver(&options.output) {
        Ok(debug) => {
            product.debug_file = debug;
            Ok(product)
        }
        Err(error) => Err(NativeStop::Output {
            product: Box::new(product),
            error,
        }),
    }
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
        "hirsel.core-build.v3",
        &(
            options.compiler.0,
            toolchain,
            recipe,
            objects,
            archives,
            sources,
            &options.target,
            options.backend,
            options.codegen,
            options.debug_lines,
            link_mode,
            options.output_kind,
        ),
    )
}

const KEPT_REVISION: &str = "hirsel_code_revision";

pub fn direct_link(
    recipe: &crate::tool_inputs::LinkRecipe,
    inputs: &[PathBuf],
    whole: Option<&Path>,
    output: &Path,
    optimize: bool,
    debug_lines: bool,
    linked_sites: bool,
) -> Result<(), NativeStop> {
    let options = (optimize, debug_lines, linked_sites);
    link_editor(recipe, inputs, whole, output, options, false).map(drop)
}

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

fn link_editor(
    recipe: &crate::tool_inputs::LinkRecipe,
    inputs: &[PathBuf],
    whole: Option<&Path>,
    output: &Path,
    (optimize, debug_lines, linked_sites): (bool, bool, bool),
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
    let layout = tempfile::NamedTempFile::new_in(parent)?;
    std::fs::write(
        layout.path(),
        crate::native_entry::release_points::linker_script(linked_sites),
    )?;
    process.arg("-T").arg(std::path::absolute(layout.path())?);
    // Release takes native DWARF from the linked image for its sidecar.
    if !debug_lines && !optimize {
        process.arg("--strip-debug");
    }
    let mut inserted = false;
    for argument in &recipe.args {
        if argument == crate::tool_inputs::INPUT_MARKER {
            for input in inputs {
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
    let report = linker_command(&mut process)?;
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
    linker_command(&mut process)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "linker scratch; publishes nothing a reader trusts after a crash (executable::write publishes)"
    )]
    std::fs::rename(directory.path().join("program"), output)?;
    Ok(())
}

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

pub(super) fn emit_debug_object(
    rows: &[Arc<hirsel_core_ir::source::NativeDebug>],
    sources: &dyn hirsel_native_link::native_debug::SourceBindings,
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

pub(super) fn link_bundled_once(
    bundle: super::link_input::Bundle,
    mut inputs: Vec<PathBuf>,
    options: &NativeOptions,
    output: &Path,
    recipe: &crate::tool_inputs::LinkRecipe,
    linked_sites: bool,
    recapture: impl FnOnce() -> Result<crate::tool_inputs::LinkRecipe, NativeStop>,
) -> Result<Option<Arc<Vec<u8>>>, NativeStop> {
    if !linked_sites {
        crate::working_sets::settle_for_link();
    }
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
            (
                options.codegen.optimized(),
                options.debug_lines,
                linked_sites,
            ),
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
/// `.eh_frame` and `.rodata.hirsel_sites`. Keep embedded `.debug_*` sections
/// only when the build requests them.
#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_image<'a>(
    strip_elf: bool,
    keep_embedded_debug: bool,
    assembling: bool,
    bytes: ImageBytes,
    scratch: &Path,
    rows: impl IntoIterator<Item = &'a Arc<hirsel_core_ir::source::NativeDebug>>,
    sources: &dyn hirsel_native_link::native_debug::SourceBindings,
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
    let (bytes, assembly_digest) = if strip_elf {
        let stripped = strip_elf_metadata(bytes, keep_embedded_debug, scratch)?;
        let assembly_digest =
            crate::native_debug::detached::retarget_digest(&mut debug, &stripped, assembling)?;
        (stripped, assembly_digest)
    } else {
        (bytes, None)
    };
    let mut image = NativeImage::new(bytes, debug, private_variants);
    image.assembly_digest = assembly_digest;
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::{finalize_image, strip_elf_metadata};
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
            ld.arg(&object);
            assert!(ld.status().unwrap().success());

            let unstripped = std::fs::read(&image).unwrap();
            let parsed_before = object::File::parse(unstripped.as_slice()).unwrap();
            assert!(parsed_before.section_by_name(".symtab").is_some());

            let binary = finalize_image(
                true,
                keep_debug,
                true,
                unstripped.clone().into(),
                dir.path(),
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
            assert!(
                matches!(binary.bytes, super::ImageBytes::Mapped(_)),
                "stripped ELF must be read-only file-mapped, not heap-copied"
            );
            let parsed = object::File::parse(&*binary.bytes).unwrap();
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
            use hirsel_native_link::native_debug::ImageDigest;
            assert_eq!(
                binary.assembly_digest,
                (style == "--build-id=none").then(|| ImageDigest::Assembly.hash(&binary.bytes)),
                "the fused digest must cover the delivered bytes"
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
            assert_eq!(
                *strip_elf_metadata(binary.bytes.clone(), true, dir.path()).unwrap(),
                *binary.bytes
            );
        }
    }
}
