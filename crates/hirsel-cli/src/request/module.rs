//! The capped module worker receives its host's typed export selection on stdin.
use super::{CheckRequest, Driver, Meter, NativeOptions, Outcome, conclude, output};
use hirsel_core_ids::module_build::{ExportSelection, ModuleBuild};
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

pub(super) fn exports(kind: OutputKind) -> io::Result<Vec<ExportSelection>> {
    if kind != OutputKind::Module {
        return Ok(Vec::new());
    }
    if store_retain_worker() {
        return Ok(vec![ExportSelection::plain(
            hirsel_core_ids::DefPath::from_full("platform@1/store_tool/retain").unwrap(),
        )]);
    }
    if !super::launch::module_worker() {
        return Ok(Vec::new());
    }
    io::stdin()
        .lock()
        .lines()
        .map(|line| serde_json::from_str(&line?).map_err(io::Error::other))
        .collect()
}

pub(super) fn build(
    driver: &mut Driver,
    request: CheckRequest,
    exports: &[ExportSelection],
    meter: &mut Meter,
    options: &NativeOptions,
    sources: &hirsel_core_driver::SourceFiles,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let product = driver.check_pack_exports(request, exports, meter)?;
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
                .build_pack_module(exports, options, meter)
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
