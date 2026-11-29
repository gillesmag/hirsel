use crate::{Backend, Link, NativeOptions};
use hirsel_core_layout::OutputKind;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn install_test_driver(work: &Path, runtime: &Path, kit: &Path) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let driver = root.join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap());
    let prefix = work.join("toolchain");
    let output = Command::new(driver)
        .args(["core-product", "--install"])
        .arg(&prefix)
        .arg("--runtime")
        .arg(runtime)
        .arg("--link-kit")
        .arg(root.join(kit))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    prefix.join("hirsel")
}

pub(crate) fn test_link() -> Link {
    Link::Driver(PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin/clang"))
}

pub(crate) fn native_options(backend: Backend, dir: &Path) -> NativeOptions {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let runtime =
        root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("native runtime archive"));
    NativeOptions {
        recording: false,
        store_teardown: false,
        coverage: None,
        replay: None,
        backend,
        optimize: false,
        debug_lines: false,
        target: crate::host::HOST_TARGET.triple().into(),
        link: test_link(),
        runtime,
        cas: dir.join("cas"),
        output: dir.join("program"),
        output_kind: OutputKind::Executable,
        module_exports: vec![],
        root_limit: 1_048_576,
        stack_reserve: hirsel_core_layout::stack::RESERVATION,
        place_allowance: None,
        // Glue operations are instances of their own: a program's walk counts each.
        instance_limit: 256,
        directories: vec![],
        grant_mask: 0,
        net_rules: vec![],
        unix_roots: Default::default(),
        secret_grants: vec![],
        cred_grants: vec![],
        foreign_grants: BTreeSet::new(),
        loader_pools: vec![],
        exec_grants: vec![],
        env_patterns: None,
        logical_charge_report: None,
        observed: None,
        remote: None,
    }
}
