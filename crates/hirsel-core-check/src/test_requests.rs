use crate::{CheckRequest, LibraryInput, package};
use hirsel_core_resolve::PackageManifest;
use std::path::{Path, PathBuf};

pub fn add_core_signature(req: &mut CheckRequest, library: PathBuf, module: &str) {
    req.inputs.packages[0].dependencies.push(package("core"));
    req.inputs.packages.push(PackageManifest {
        comptime: Default::default(),
        namespace: None,
        package: package("core"),
        sources: vec![hirsel_core_resolve::ModuleSource::disk(
            library,
            vec![module.into()],
            true,
        )],
        dependencies: vec![],
        toolchain: false,
    });
}

pub fn request(source: &str, dir: &Path) -> CheckRequest {
    CheckRequest {
        manifest: None,
        inputs: hirsel_driver_fixtures::request_inputs(source, dir),
        store: dir.join("store"),
        library: LibraryInput::Sources,
        entry: None,
    }
}

pub fn library_request(source: &str, dir: &Path) -> CheckRequest {
    let mut req = request(source, dir);
    req.inputs.packages[0].package = package("core");
    req.inputs.packages[0].sources[0].modules = vec!["lib".into()];
    req
}
