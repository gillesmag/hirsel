//! Typed inputs shared by driver unit tests and CLI integration fixtures.
pub mod admission;

/// Run one fixture with an extra pass after release optimization.
pub fn with_release_pass<T>(pass: fn(&mut hirsel_core_ir::Module), run: impl FnOnce() -> T) -> T {
    struct Restore(Option<fn(&mut hirsel_core_ir::Module)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::native::RELEASE_PASS.set(self.0);
        }
    }
    let _restore = Restore(crate::native::RELEASE_PASS.replace(Some(pass)));
    run()
}

/// Observe the actual toolchain while selecting a different target for emission.
pub fn select_mismatched_target(options: &mut NativeOptions, target: &str) -> std::io::Result<()> {
    let inputs = crate::tool_inputs::toolchain(&options.link, &options.target, &options.runtime)?;
    options.observed = Some(std::sync::Arc::new(inputs));
    options.target = target.to_owned();
    Ok(())
}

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
        dir.join("cas"),
    );
    options.backend = backend;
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

#[cfg(any(test, feature = "native-test-fixtures"))]
/// A Place with both NET-11 and STS reachable must link without a resolver.
/// Inspect both tables because static PIE has no imported libc functions.
pub fn assert_no_place_resolver(image: &std::path::Path) {
    use object::{Object, ObjectSymbol};
    let bytes = std::fs::read(image).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let mut forbidden = std::collections::BTreeSet::new();
    for symbol in file.symbols().chain(file.dynamic_symbols()) {
        let Ok(name) = symbol.name() else { continue };
        let name = name.split('@').next().unwrap().trim_start_matches('_');
        if matches!(
            name,
            "getaddrinfo" | "freeaddrinfo" | "getnameinfo" | "getipnodebyname"
        ) || name.starts_with("gethostby")
            || (name.starts_with("nss_") && name.contains("gethostby"))
            || [
                "res_query",
                "res_nquery",
                "res_search",
                "res_nsearch",
                "res_send",
                "res_nsend",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            forbidden.insert(name);
        }
    }
    assert!(
        forbidden.is_empty(),
        "{} contains Place-side resolver symbols: {forbidden:?}",
        image.display()
    );
}
