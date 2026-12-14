use hirsel_core_driver::{
    CheckRequest, LibraryInput, native::Backend, native::Link, native::NativeOptions,
};
use hirsel_core_ids::DefPath;
use hirsel_driver_fixtures::{host_triple, native_source_inputs, test_cc};
use std::path::{Path, PathBuf};

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn source_request(source: &str, dir: &Path) -> CheckRequest {
    CheckRequest {
        manifest: None,
        inputs: native_source_inputs(source, dir),
        store: dir.join("store"),
        library: LibraryInput::Sources,
        entry: Some(DefPath::from_full("app@1/main/main").unwrap()),
    }
}

pub fn native_options(backend: Backend, dir: &Path) -> NativeOptions {
    let mut options = native_defaults(dir);
    options.backend = backend;
    options.instance_limit = 256;
    options
}

pub fn native_defaults(dir: &Path) -> NativeOptions {
    let runtime = workspace()
        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("native runtime archive"));
    let link = Link::Driver(test_cc());
    let mut options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        host_triple().into(),
        runtime,
        link,
        dir.join("program"),
        dir.join("cas"),
    );
    options.root_limit = 1_048_576;
    options
}
