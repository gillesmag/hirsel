//! The capped module worker receives its host's typed export selection on stdin.
use super::{CheckRequest, Driver, Meter, NativeOptions, Outcome, conclude, output};
use hirsel_core_ids::module_build::{ExportSelection, ModuleBuild, PlaceSelection};
use hirsel_core_layout::OutputKind;
use std::io::{self, BufRead};

pub(super) const STORE_RETAIN_WORKER: &str = "--emit-store-retain-objects";

fn store_retain_worker() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(STORE_RETAIN_WORKER))
}

/// The product kind a target must admit for this request. The Store retain
/// worker takes the module request path, but it emits objects for a linked
/// host executable rather than a PACK-3 module, so its target admits it as
/// an executable (PACK-5 leaves standalone executables unchanged).
pub(super) fn admitted_kind(output: OutputKind) -> OutputKind {
    if store_retain_worker() {
        OutputKind::Executable
    } else {
        output
    }
}

#[derive(Default)]
pub(super) struct Roots {
    pub exports: Vec<ExportSelection>,
    pub schema: Option<ExportSelection>,
}

pub(super) fn exports() -> io::Result<Roots> {
    let mut roots = Roots::default();
    if store_retain_worker() {
        roots.exports.push(ExportSelection::plain(
            hirsel_core_ids::DefPath::from_full("platform@1/store_tool/retain").unwrap(),
        ));
    } else if super::launch::module_worker() {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Selection {
            Export(ExportSelection),
            Place(PlaceSelection),
        }
        for line in io::stdin().lock().lines() {
            let selection = serde_json::from_str(&line?).map_err(io::Error::other)?;
            match selection {
                Selection::Place(place) if roots.exports.is_empty() => {
                    roots.schema = Some(place.schema);
                    roots.exports.extend([place.registration, place.factory]);
                }
                Selection::Export(export) if roots.schema.is_none() => roots.exports.push(export),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "a packed Place selection must be the whole request",
                    ));
                }
            }
        }
    }
    Ok(roots)
}

pub(super) fn build(
    driver: &mut Driver,
    request: CheckRequest,
    roots: &Roots,
    meter: &mut Meter,
    options: &NativeOptions,
    sources: &hirsel_core_driver::SourceFiles,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let exports = &roots.exports;
    let product = driver.check_packed(request, exports, roots.schema.as_ref(), meter)?;
    let reply = if !product.accepted() {
        output::render_check_diagnostics(&product, sources)?;
        if product.resources.is_empty() && product.incomplete.is_empty() {
            ModuleBuild::Rejected
        } else {
            ModuleBuild::ToolRefusal
        }
    } else {
        let built = if store_retain_worker() {
            product.store_retain_objects(&exports[0].definition, options)
        } else {
            product
                .build_pack_module_with_schema(exports, roots.schema.is_some(), options)
                .and_then(|bytes| Ok(std::fs::write(&options.output, bytes)?))
        };
        match built {
            Ok(()) => ModuleBuild::Built,
            Err(
                hirsel_core_driver::NativeStop::Module(reason)
                | hirsel_core_driver::NativeStop::Entry(reason),
            ) => ModuleBuild::Unsupported(reason),
            Err(hirsel_core_driver::NativeStop::Resource(refusal)) => {
                let resources = product.resources_for([&refusal])?;
                super::launch::render_diagnostics(sources, &[], &[], &resources);
                ModuleBuild::ToolRefusal
            }
            Err(stop) => {
                eprintln!("{stop:?}");
                ModuleBuild::ToolRefusal
            }
        }
    };
    println!("{}", serde_json::to_string(&reply)?);
    conclude(Outcome::Exit(i32::from(!matches!(
        reply,
        ModuleBuild::Built
    ))))
}
