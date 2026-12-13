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

/// Run pass-reuse laws with the installed launch recipe. A captured host C
/// link can add startup code that PROG-4 does not classify as determined.
pub struct ClosedTestDriver(PathBuf);

impl ClosedTestDriver {
    pub fn install(law: &PackageLaw) -> Self {
        let runtime = workspace()
            .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap())
            .canonicalize()
            .unwrap();
        let kit = PathBuf::from(std::env::var_os("HIRSEL_LINK_KIT").unwrap());
        Self(install_test_driver(law.dir.path(), &runtime, &kit))
    }

    pub fn executable(&self) -> &Path {
        &self.0
    }

    pub fn run(&self, law: &PackageLaw, args: &[&str]) -> (Option<i32>, String, String) {
        self.run_exact(law, &law.request_args(args, "packages"))
    }

    /// Run `hirsel test` without forcing a plain `--runtime`, so `HIRSEL_CORE_RT_SIM_ARCHIVE`
    /// is auto-discovered for cross-Unit `--sim` / `--sim-replay` runs.
    pub fn run_sim(&self, law: &PackageLaw, args: &[&str]) -> (Option<i32>, String, String) {
        let mut full: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        full.extend([
            "--package-store".into(),
            law.path("packages").to_str().unwrap().into(),
        ]);
        if !args.contains(&"--recipe") && !args.contains(&"--libraries") {
            full.extend(["--libraries".into(), law.libraries.to_str().unwrap().into()]);
        }
        self.run_exact(law, &full)
    }

    pub fn run_exact(&self, law: &PackageLaw, args: &[String]) -> (Option<i32>, String, String) {
        let mut command = Command::new(&self.0);
        command
            .args(args)
            .current_dir(law.dir.path())
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env_remove("LD_LIBRARY_PATH");
        if let Some(sim_rt) = std::env::var_os("HIRSEL_CORE_RT_SIM_ARCHIVE") {
            let path = PathBuf::from(&sim_rt);
            let abs = if path.is_absolute() {
                path
            } else {
                workspace().join(path)
            };
            if let Ok(canonical) = std::fs::canonicalize(&abs) {
                command.env("HIRSEL_CORE_RT_SIM_ARCHIVE", canonical);
            }
        }
        let output = command.output().unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}
