use hirsel_core_driver::test_fixtures::native_options;
use hirsel_core_driver::{Backend, Link};
use hirsel_driver_fixtures::{PACKAGE_X, http_reply_bytes};
use hirsel_native_fixtures::PackageLaw;
use hirsel_native_fixtures::process::{start_resident, start_resident_serving, stop_resident};
use hirsel_test_platform::process::{peak_rss, wait_peak};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
pub(crate) mod process {
    use hirsel_native_fixtures::process::CHILD_MARK;
    /// The child: run the request in `REQUEST_CHILD_ARGS` as `hirsel` does.
    #[test]
    #[ignore = "explicit native integration target"]
    fn request_child() {
        let Some(args) = std::env::var_os("REQUEST_CHILD_ARGS") else {
            return;
        };
        hirsel_test_platform::resolver::configure();
        let args: Vec<String> = serde_json::from_str(args.to_str().unwrap()).unwrap();
        use std::io::Write;
        std::io::stdout().write_all(CHILD_MARK.as_bytes()).unwrap();
        std::io::stdout().flush().unwrap();
        std::io::stderr().write_all(CHILD_MARK.as_bytes()).unwrap();
        if std::env::var_os("REQUEST_CHILD_NO_STDIN").is_some() {
            // SAFETY: this isolated request owns its inherited stdin descriptor.
            unsafe { libc::close(libc::STDIN_FILENO) };
        }
        crate::request::main(hirsel_compiler_id::IDENTITY, args)
    }
}
mod dev_laws;
include!("../test_resident_native.rs");
include!("../test_run_namespace_native.rs");
include!("../test_run_deploy_native.rs");
include!("../resident_grants_native.rs");
include!("../recording_desk_native.rs");
include!("../recording_exec_native.rs");

use hirsel_driver_fixtures::recording::rl8_root_frames;
fn env_record_runtime() -> PathBuf {
    hirsel_driver_fixtures::record_runtime(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}
