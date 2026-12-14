use super::{RunCoverage, Session, TestProduct};
use hirsel_core_driver::{
    CheckProduct, CheckRequest, Driver, Meter, NativeStop, Store, encode, native::Backend,
    native::NativeOptions, package,
};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_resolve::PackageManifest;
use hirsel_native_fixtures::PackageLaw;
use hirsel_pkg::grant::kind as grant_kind;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

fn native_options(backend: Backend, dir: &Path) -> NativeOptions {
    hirsel_core_driver::test_fixtures::native_options(hirsel_compiler_id::IDENTITY, backend, dir)
}

fn source_request(source: &str, dir: &Path) -> CheckRequest {
    hirsel_core_driver::test_fixtures::source_request(
        hirsel_driver_fixtures::native_source_inputs(source, dir),
        dir,
    )
}

include!("native.rs");
include!("pass_native.rs");
include!("rebind_native.rs");
include!("failed_native.rs");
include!("eval_timeout_native.rs");
include!("process_exit_native.rs");
include!("handoff_native.rs");
include!("debug_native.rs");
include!("coverage_native.rs");
include!("coverage_tool.rs");
include!("slots_native.rs");
include!("stack_native.rs");
include!("sim_providers_native.rs");
include!("sim_world_native.rs");
include!("sim_world_p3_net.rs");
include!("verdict_native.rs");
include!("verdict_cli.rs");
