//! Capture a Git revision's sources beside the caller's checkout, without editing it.
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The tree of one revision, extracted into a directory that is removed on drop.
pub(crate) struct Captured {
    directory: tempfile::TempDir,
    root: PathBuf,
    object: String,
}

impl Captured {
    /// Extract `revision` of the repository that holds `package`, a canonical path.
    pub(crate) fn of(package: &Path, revision: &str) -> Result<Self, Box<dyn Error>> {
        let root = PathBuf::from(text(git(package).args(["rev-parse", "--show-toplevel"]))?);
        let tree = text(git(&root).args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{tree}}"),
        ]))?;
        let object =
            text(git(&root).args(["rev-parse", "--verify", "--end-of-options", revision]))?;
        let directory = tempfile::tempdir()?;
        let mut archive = git(&root)
            .args(["archive", "--format=tar", &tree])
            .stdout(Stdio::piped())
            .spawn()?;
        let stdin = archive.stdout.take().expect("archive has a pipe");
        #[expect(
            clippy::disallowed_methods,
            reason = "a fixed system tool, run in the operator's own session"
        )]
        let extracted = Command::new("tar")
            .args(["-xf", "-"])
            .current_dir(directory.path())
            .stdin(stdin)
            .status();
        let produced = archive.wait()?;
        if !extracted?.success() || !produced.success() {
            return Err("could not extract the revision's sources".into());
        }
        Ok(Self {
            directory,
            root,
            object,
        })
    }

    /// The name of the object the revision resolved to.
    pub(crate) fn object(&self) -> &str {
        &self.object
    }

    pub(crate) fn path(&self) -> &Path {
        self.directory.path()
    }

    /// Whether `path`, a canonical path, is inside the captured repository.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }

    /// Where the revision's copy of `path`, a canonical path in the repository, is.
    pub(crate) fn place(&self, path: &Path) -> Result<PathBuf, Box<dyn Error>> {
        Ok(self.directory.path().join(path.strip_prefix(&self.root)?))
    }
}

fn git(directory: &Path) -> Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let mut command = Command::new("git");
    command.arg("--no-replace-objects").arg("-C").arg(directory);
    command
}

fn text(command: &mut Command) -> Result<String, Box<dyn Error>> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()
            .into());
    }
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches('\n')
        .into())
}
