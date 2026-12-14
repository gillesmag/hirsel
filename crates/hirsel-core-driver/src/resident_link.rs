//! The resident transaction and external inputs for an incremental link.
use crate::native::{NativeStop, direct_link, direct_link_collecting, key};
use crate::reach::StandaloneLink;
use hirsel_core_ids::ContentHash;
use hirsel_native_link::incremental_link::{Incremental, Slot};
use std::{
    cell::Cell,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

fn slots<'a>(
    entry: &'a [u8],
    keys: &[(ContentHash, u64)],
    members: &'a [crate::native::link_input::Member],
) -> Vec<Slot<'a>> {
    let keyed = keys
        .iter()
        .zip(members)
        .map(|(&key, bytes)| Slot::Keyed(key, crate::native::link_input::shared(bytes)));
    std::iter::once(Slot::Bytes(entry)).chain(keyed).collect()
}

pub(crate) fn frame<'a>(
    entry: &'a [u8],
    keys: &[(ContentHash, u64)],
    members: &'a [crate::native::link_input::Member],
    recipe: &crate::tool_inputs::LinkRecipe,
    archive_pins: &[ContentHash],
    options: &crate::native::NativeOptions,
) -> io::Result<(ContentHash, Vec<Slot<'a>>)> {
    let frame = key(
        "hirsel.incremental-link-frame.v3",
        &(
            &recipe.identity,
            &recipe.linker.path,
            &recipe.args,
            archive_pins,
            &options.runtime,
            &options.target,
            options.output_kind,
        ),
    )?;
    Ok((frame, slots(entry, keys, members)))
}

/// The phase trace's full LLD arm skips the patch and collection report.
pub(crate) fn trace_full() -> bool {
    std::env::var_os("HIRSEL_TRACE_LINK_FULL").is_some_and(|value| value == "1")
        && crate::meter::trace::enabled()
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

/// Forget the least recently used links until the saved object and image bytes fit.
pub fn trim_links(allowance: u64) {
    RESIDENT.trim(allowance, Incremental::retained_bytes);
}
pub(crate) static RESIDENT: crate::working_sets::WorkingMemo<(), Arc<Mutex<Incremental>>> =
    crate::working_sets::WorkingMemo::new();

pub(crate) fn patch(
    frame: ContentHash,
    objects: &[Slot<'_>],
    after_entry: &[PathBuf],
    recipe: &crate::tool_inputs::LinkRecipe,
    format: hirsel_core_layout::ObjectFormat,
    route: &Cell<StandaloneLink>,
) -> Option<Arc<Vec<u8>>> {
    let _phase = crate::meter::trace::span("link patch");
    match RESIDENT
        .previous_or_default()
        .lock()
        .unwrap()
        .patch(frame, objects, &|defined| {
            visit_outside(after_entry, recipe, format, defined)
        }) {
        Ok(image) => {
            route.set(StandaloneLink::Patch);
            Some(image)
        }
        Err(reason) => {
            route.set(StandaloneLink::FullAfterDecline {
                first: reason == hirsel_native_link::incremental_link::Decline::NoPredecessor,
                reason: reason.as_str(),
            });
            None
        }
    }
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
        let (optimize, debug_lines, linked_sites) = options;
        let bundle = Some(bundle);
        direct_link(
            recipe,
            inputs,
            bundle,
            output,
            optimize,
            debug_lines,
            linked_sites,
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
