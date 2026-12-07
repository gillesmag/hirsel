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
use crate::store::Bare;
use hirsel_core_ids::ContentHash;
use std::io;

/// The prelink's flags, part of the key.
// Keep each input section independently collectible by the final executable link.
const FLAGS: &[&str] = &["-r", "--unique"];

/// The unit's key.
pub(crate) fn key(
    toolchain: ContentHash,
    recipe: &crate::tool_inputs::LinkRecipe,
    target: &str,
    objects: &[ContentHash],
) -> io::Result<ContentHash> {
    crate::native::key(
        "hirsel.core-image-unit.v2",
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

/// The unit stored under `key`, with its checked bytes.
pub(crate) fn load(store: &Store, key: ContentHash) -> io::Result<Option<(Bare, Vec<u8>)>> {
    Ok(store
        .get_keyed_blob(key)?
        .map(|(bare, bytes)| (bare, bytes.to_vec())))
}

/// Prelink `in_image` into a sealed bundle, dropping member heap copies and
/// settling pack caches before invoking `ld -r`.
pub(crate) fn prelink_members(
    store: &Store,
    key: ContentHash,
    linker: &crate::tool_inputs::LinkEditor,
    in_image: &[&crate::native::ObjectProduct],
    format: hirsel_core_layout::ObjectFormat,
    counters: &mut crate::reach::ReachCounters,
) -> Result<Result<(Bare, Vec<u8>), Vec<hirsel_core_ir::Identity>>, NativeStop> {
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
/// order, with `linker`; store the unit under `key` and return its bytes.
pub(crate) fn prelink(
    store: &Store,
    key: ContentHash,
    linker: &crate::tool_inputs::LinkEditor,
    objects: &crate::native::link_input::Bundle,
) -> Result<(Bare, Vec<u8>), NativeStop> {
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
    let bytes = std::fs::read(&output)?;
    let unit = store.put_keyed_blob(key, &bytes)?;
    Ok((unit, bytes))
}
