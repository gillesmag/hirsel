//! The image unit: the image objects one link reaches, prelinked by the
//! link's own linker with `ld -r` into one relocatable object, which the link
//! reads in their place.
//!
//! The unit is a function of its key: the linker (the toolchain and the link
//! recipe), the target, the prelink flags and the image objects' identities in
//! link order. A build into an empty store prelinks the same objects into the
//! same unit, so a primed store and a fresh one link the same executable.
//! The unit is not claimed equal to a link of the separate objects: `ld -r`
//! renumbers local and section symbols. It lives in the image's store next to
//! its objects, as a blob (the link reads its checked bytes) named by a
//! record under its key; a unit whose bytes fail their check, or a record
//! under another key, is a miss and is prelinked again.
use crate::Store;
use crate::native::NativeStop;
use crate::store::{Bare, Entry};
use hirsel_core_ids::ContentHash;
use std::io;

// Keep each input section independently collectible by the final executable link.
const FLAGS: &[&str] = &["-r", "--unique"];

pub(crate) fn key(
    toolchain: ContentHash,
    recipe: &crate::tool_inputs::LinkRecipe,
    target: &str,
    objects: &[ContentHash],
) -> io::Result<ContentHash> {
    hirsel_core_ids::encoding::key(
        "hirsel.core-image-unit.v3",
        &(
            toolchain,
            recipe.identity,
            &recipe.linker.path,
            target,
            FLAGS,
            objects,
        ),
    )
}

pub(crate) fn load(store: &Store, key: ContentHash) -> io::Result<Option<(Bare, Entry)>> {
    store.get_keyed_blob(key)
}

pub(crate) fn prelink_members(
    store: &Store,
    key: ContentHash,
    linker: &crate::tool_inputs::LinkEditor,
    in_image: &[&crate::native::ObjectProduct],
    format: hirsel_core_layout::ObjectFormat,
    counters: &mut crate::reach::ReachCounters,
) -> Result<Result<(Bare, Entry), Vec<hirsel_core_ir::Identity>>, NativeStop> {
    let held = match crate::native::link_input::object_members(in_image, counters)? {
        Ok(held) => held,
        Err(refused) => return Ok(Err(refused)),
    };
    let bundle = crate::native::link_input::Bundle::from_vec(held, format)?;
    crate::working_sets::settle_for_link();
    let result = prelink(store, key, linker, &bundle)?;
    drop(bundle);
    Ok(Ok(result))
}

/// Prelink `objects`, the bundle of the image objects' checked bytes in link
/// order, with `linker`; store the unit under `key` and return its bytes,
/// mapped from the linker's output: the unit is as large as the image, and a
/// heap copy of it is counted against the data limit after it is freed
/// (docs/implementation/release-memory.md).
pub(crate) fn prelink(
    store: &Store,
    key: ContentHash,
    linker: &crate::tool_inputs::LinkEditor,
    objects: &crate::native::link_input::Bundle,
) -> Result<(Bare, Entry), NativeStop> {
    let scratch = store.scratch()?;
    let output = scratch.path().join("unit.o");
    let mut process = linker.command();
    process.args(FLAGS);
    process.arg(format!("--threads={}", hirsel_guard::jobs().max(1)));
    process
        .args(["--push-state", "--whole-archive"])
        .arg(objects.path()?)
        .arg("--pop-state");
    process.arg("-o").arg(&output);
    crate::native::command(&mut process)?;
    link_extended_indices(&output)?;
    Ok(store.put_keyed_blob_file(key, &output)?)
}

/// LLD 23 sizes `.symtab_shndx` before pruning empty output sections. Near
/// SHN_LORESERVE it can retain that table but skip finalizing its `sh_link`.
/// Bind it to the prelink's symbol table in the file before publishing the
/// ELF unit.
fn link_extended_indices(unit: &std::path::Path) -> Result<(), NativeStop> {
    use std::os::unix::fs::FileExt as _;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(unit)?;
    let map = crate::read_only_map::ReadOnlyMap::open(&file)?;
    let Some((link, symtab)) = extended_indices_link(map.bytes())? else {
        return Ok(());
    };
    drop(map);
    file.write_all_at(&symtab.to_le_bytes(), link as u64)?;
    Ok(())
}

fn extended_indices_link(bytes: &[u8]) -> Result<Option<(usize, u32)>, NativeStop> {
    use object::LittleEndian as Le;
    use object::elf::{self, FileHeader64, SectionHeader64};
    use object::read::elf::FileHeader as _;

    let invalid = |e: object::Error| NativeStop::Link(format!("prelinked ELF: {e}"));
    let header = FileHeader64::<Le>::parse(bytes).map_err(invalid)?;
    let sections = header.section_headers(Le, bytes).map_err(invalid)?;
    let Some(index) = sections
        .iter()
        .position(|s| s.sh_type.get(Le) == elf::SHT_SYMTAB_SHNDX && s.sh_link.get(Le) == 0)
    else {
        return Ok(None);
    };
    let mut symtabs = sections
        .iter()
        .enumerate()
        .filter(|(_, s)| s.sh_type.get(Le) == elf::SHT_SYMTAB);
    let (Some((symtab, _)), None) = (symtabs.next(), symtabs.next()) else {
        return Err(NativeStop::Link(
            "prelinked ELF has no unique symbol table for extended indices".into(),
        ));
    };
    // section_headers validated the table range and entry size above.
    let link = header.e_shoff.get(Le) as usize
        + index * size_of::<SectionHeader64<Le>>()
        + std::mem::offset_of!(SectionHeader64<Le>, sh_link);
    Ok(Some((link, symtab as u32)))
}
