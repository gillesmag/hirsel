//! Native command fixtures shared by the driver and CLI law harnesses.
use std::{
    path::{Path, PathBuf},
    process::Command,
};
/// Cargo gives an absolute manifest path. Buck gives one relative to the test package.
/// Strip the crate directories lexically because the fixture source is not runtime data.
pub fn workspace() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}

pub fn install_test_driver(work: &Path, runtime: &Path, kit: &Path) -> PathBuf {
    let root = workspace();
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

pub mod process;

pub struct RequestChild;

impl hirsel_driver_fixtures::PackageCommand for RequestChild {
    fn workspace() -> PathBuf {
        workspace().to_owned()
    }

    fn command(args: &[String], directory: &Path) -> Command {
        process::tape_request_command(args, directory)
    }

    fn capture(command: Command) -> (Option<i32>, String, String) {
        process::tape_request_output(command)
    }
}

pub type PackageLaw = hirsel_driver_fixtures::PackageLaw<RequestChild>;
