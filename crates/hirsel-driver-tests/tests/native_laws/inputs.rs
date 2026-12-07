use super::{Backend, NativeOptions, Path};

pub(crate) fn native_options(backend: Backend, dir: &Path) -> NativeOptions {
    crate::test_fixtures::native_options(hirsel_compiler_id::IDENTITY, backend, dir)
}

/// A delivered binary can be compared byte for byte across independent stores.
pub(super) fn standalone_options(backend: Backend, dir: &Path) -> NativeOptions {
    crate::configured(native_options(backend, dir), |configured_options| {
        configured_options.standalone = true;
    })
}

pub(super) fn source_request(source: &str, dir: &Path) -> crate::CheckRequest {
    crate::test_fixtures::source_request(
        hirsel_driver_fixtures::native_source_inputs(source, dir),
        dir,
    )
}

pub(super) fn env_record_runtime() -> std::path::PathBuf {
    hirsel_driver_fixtures::record_runtime(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}
