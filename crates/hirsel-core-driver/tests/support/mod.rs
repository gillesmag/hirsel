//! Typed inputs shared by driver unit tests and CLI integration fixtures.
pub mod admission;

use crate::{Backend, Link, NativeOptions};
use hirsel_core_ids::CompilerIdentity;
use std::path::{Path, PathBuf};

pub fn test_link() -> Link {
    Link::Driver(PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin/clang"))
}

pub fn native_options(identity: CompilerIdentity, backend: Backend, dir: &Path) -> NativeOptions {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let runtime =
        root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("native runtime archive"));
    let mut options = NativeOptions::development(
        identity,
        crate::host::HOST_TARGET.triple().into(),
        runtime,
        test_link(),
        dir.join("program"),
    );
    options.backend = backend;
    options.cas = dir.join("cas");
    options.root_limit = 1_048_576;
    options.instance_limit = 256;
    options
}

pub fn source_request(
    inputs: hirsel_core_resolve::CorpusManifest,
    dir: &Path,
) -> crate::CheckRequest {
    crate::CheckRequest {
        manifest: None,
        inputs,
        store: dir.join("store"),
        library: crate::LibraryInput::Sources,
        entry: Some(hirsel_core_ids::DefPath::from_full("app@1/main/main").unwrap()),
    }
}
