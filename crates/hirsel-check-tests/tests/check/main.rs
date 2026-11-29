hirsel_guard::install!();

mod diagnostics;
mod instances;
mod poison;
mod reachability;

mod regex;
mod reuse;

use hirsel_core_driver::{CheckRequest, LibraryInput};
use hirsel_driver_fixtures::request_inputs;
use std::path::Path;

fn request(source: &str, dir: &Path) -> CheckRequest {
    CheckRequest {
        manifest: None,
        inputs: request_inputs(source, dir),
        store: dir.join("store"),
        library: LibraryInput::Sources,
        entry: None,
    }
}
