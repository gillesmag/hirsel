use hirsel_core_driver::{Backend, CheckRequest, LibraryInput, Link, NativeOptions};
use hirsel_core_ids::DefPath;
use hirsel_driver_fixtures::{native_source_inputs, test_cc};
use std::path::{Path, PathBuf};

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn host_triple() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => "x86_64-unknown-linux-gnu",
        ("aarch64", "linux") => "aarch64-unknown-linux-gnu",
        ("aarch64", "macos") => "aarch64-apple-darwin",
        (arch, os) => panic!("unsupported native test host {arch}-{os}"),
    }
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
    );
    options.cas = dir.join("cas");
    options.root_limit = 1_048_576;
    options
}
