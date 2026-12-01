//! The resident transaction and external inputs for an incremental link.
use crate::native::{NativeStop, direct_link, direct_link_collecting};
use hirsel_core_ids::ContentHash;
use hirsel_native_link::incremental_link::{Incremental, Slot};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The entry and checked members in the order of the full link.
pub(crate) fn slots<'a>(
    entry: &'a [u8],
    keys: &[(ContentHash, u64)],
    members: &'a [Arc<[u8]>],
) -> Vec<Slot<'a>> {
    let keyed = keys
        .iter()
        .zip(members)
        .map(|(&key, bytes)| Slot::Keyed(key, bytes));
    std::iter::once(Slot::Bytes(entry)).chain(keyed).collect()
}

/// The inputs outside the slots of a link whose inputs after the entry
/// object are `after_entry` (foreign archives and the runtime): those, and
/// the recipe's own binaries. The slots are the entry object and the
/// bundle's members in bundle order (`native::link`).
fn visit_outside(
    after_entry: &[PathBuf],
    recipe: &crate::tool_inputs::LinkRecipe,
    format: hirsel_core_layout::ObjectFormat,
    defined: &mut dyn FnMut(&[u8]),
) -> Option<()> {
    let macho = match format {
        hirsel_core_layout::ObjectFormat::Elf => false,
        hirsel_core_layout::ObjectFormat::MachO => true,
    };
    let binaries = crate::foreign_archive::recipe_binaries(recipe, macho).ok()?;
    for path in after_entry.iter().chain(&binaries) {
        let bytes = std::fs::read(path).ok()?;
        hirsel_native_link::input_definitions(&bytes, &mut |name| {
            Ok::<_, std::convert::Infallible>(defined(name))
        })?
        .ok()?;
    }
    Some(())
}

/// The resident compiler's incremental link.
pub(crate) static RESIDENT: crate::working_sets::WorkingMemo<(), Arc<Mutex<Incremental>>> =
    crate::working_sets::WorkingMemo::new();

pub(crate) fn patch(
    frame: ContentHash,
    objects: &[Slot<'_>],
    after_entry: &[PathBuf],
    recipe: &crate::tool_inputs::LinkRecipe,
    format: hirsel_core_layout::ObjectFormat,
) -> io::Result<Option<Arc<Vec<u8>>>> {
    RESIDENT
        .previous_or_default()
        .lock()
        .unwrap()
        .patch(frame, objects, &|defined| {
            visit_outside(after_entry, recipe, format, defined)
        })
}

/// The full link of `inputs` with the bundle `bundle` (`native::link`).
/// With a resident compiler's frame and slots, the link and what it
/// collected are remembered, and the result is its image. When what it
/// collected is not known, nothing is remembered and the next link is lld's
/// too.
pub(crate) fn full(
    recipe: &crate::tool_inputs::LinkRecipe,
    inputs: &[PathBuf],
    bundle: &Path,
    output: &Path,
    options: (bool, bool, bool),
    incremental: Option<(ContentHash, Vec<Slot<'_>>)>,
) -> Result<Option<Arc<Vec<u8>>>, NativeStop> {
    let Some((frame, objects)) = incremental else {
        let (optimize, debug_lines, relocations) = options;
        let bundle = Some(bundle);
        direct_link(
            recipe,
            inputs,
            bundle,
            output,
            optimize,
            debug_lines,
            relocations,
        )?;
        return Ok(None);
    };
    let collection = direct_link_collecting(recipe, inputs, bundle, output, options)?;
    let image = Arc::new(std::fs::read(output)?);
    let resident = RESIDENT.previous_or_default();
    let mut resident = resident.lock().unwrap();
    match collection {
        Some(collection) => resident.remember(frame, &objects, &image, collection)?,
        None => *resident = Incremental::default(),
    }
    Ok(Some(image))
}

#[cfg(test)]
mod tests;
