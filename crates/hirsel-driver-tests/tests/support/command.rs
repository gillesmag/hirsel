use hirsel_driver_fixtures::PackageCommand;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn hirsel(args: &[String], directory: &Path) -> Command {
    let executable = InstalledCommand::workspace()
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("the hirsel executable"))
        .canonicalize()
        .unwrap();
    let mut command = Command::new(executable);
    command.args(args).current_dir(directory);
    command
}

pub fn capture(mut command: Command) -> (Option<i32>, String, String) {
    let output = command.output().unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

pub fn request(args: &[String], dir: &Path) -> (Option<i32>, String, String) {
    capture(hirsel(args, dir))
}

pub struct InstalledCommand;

impl PackageCommand for InstalledCommand {
    fn workspace() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn command(args: &[String], directory: &Path) -> Command {
        hirsel(args, directory)
    }

    fn capture(command: Command) -> (Option<i32>, String, String) {
        capture(command)
    }
}

pub type PackageLaw = hirsel_driver_fixtures::PackageLaw<InstalledCommand>;
