use super::*;
use hirsel_core_layout::Target;
use hirsel_native_link::{executable, module_link};
use std::path::Path;
use std::sync::Arc;

#[allow(clippy::too_many_arguments)]
pub(super) fn link(
    target: Target,
    toolchain: ContentHash,
    options: &NativeOptions,
    recipe: &crate::tool_inputs::LinkRecipe,
    archives: &crate::foreign_archive::LinkArchives,
    store: &Store,
    entry_path: &Path,
    entry: &[u8],
    members: &[Arc<[u8]>],
) -> Result<Option<Arc<Vec<u8>>>, NativeStop> {
    let _phase = crate::meter::trace::span("atom executable");
    // Run the same archive, generated-symbol and system import checks on a
    // warm host as on the link which created it.
    let mut inputs = vec![entry_path.to_owned()];
    archives.append_link_inputs(&mut inputs, members, &options.runtime, recipe)?;
    let raw = std::iter::once(Arc::from(entry))
        .chain(members.iter().cloned())
        .collect();
    let atoms = module_link::LinkMember::read_all_shared(raw).and_then(|objects| {
        let atoms = module_link::link_executable(target, &objects)?;
        Ok((atoms, objects))
    });
    let decline = |reason: &str| {
        if crate::meter::trace::enabled() {
            eprintln!("hirsel atom executable: {reason}");
        }
        Ok(None)
    };
    let (atoms, objects) = match atoms {
        Ok(ok) => ok,
        Err(reason) => return decline(&reason),
    };
    // LLD extracts archive members before section GC. Preserve its undefined
    // references, but anchor only the bindings needed by the live atoms.
    let demands = match module_link::archive_demands(&objects) {
        Ok(demands) => demands,
        Err(reason) => return decline(&reason),
    };
    let mut imports = atoms.image.imports.clone();
    imports.sort_unstable();
    let pins: Vec<_> = archives.pins().collect();
    let capacity = executable::data_capacity(&atoms);
    let align = u64::from(atoms.image.data_align);
    let key = key(
        "hirsel.atom-executable-host.v1",
        &(
            options.compiler.0,
            toolchain,
            recipe.identity,
            capacity,
            align,
            &pins,
            &imports,
            &demands,
        ),
    )?;
    let host = match store.get_keyed_blob(key)? {
        Some((_, bytes)) => bytes.to_vec(),
        None => {
            let temp = store.scratch()?;
            inputs[0] = temp.path().join("entry.o");
            std::fs::write(
                &inputs[0],
                executable::host_object(target, &demands, &imports, capacity, align)?,
            )?;
            let layout = temp.path().join("host.ld");
            std::fs::write(&layout, executable::HOST_LAYOUT)?;
            inputs.push(layout);
            inputs.push(options.runtime.clone());
            let host = temp.path().join("host");
            if let Err(error) =
                super::link::direct_link(recipe, &inputs, None, &host, false, false, false)
            {
                return match error {
                    NativeStop::Link(reason) => decline(&reason),
                    other => Err(other),
                };
            }
            let bytes = std::fs::read(host)?;
            store.put_keyed_blob(key, &bytes)?;
            bytes
        }
    };
    match executable::fill(&host, atoms, &objects) {
        Ok(image) => Ok(Some(Arc::new(image))),
        Err(error) => decline(&error.to_string()),
    }
}
