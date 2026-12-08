//! One durable redo record per workspace. The scope lock covers both applying
//! a new edit and replaying one, and the record owns every byte until the last
//! target is durable. A single reusable stage stays beside the record.
use super::Failure;
use hirsel_durable_publish::durable_publish;
use hirsel_host_tools::fd_path;
use hirsel_pkg::package_dir::MANIFEST;
use hirsel_pkg::package_files::walk;
use hirsel_pkg::package_lock::NAME as LOCK;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const INTENT: &str = ".hirsel-package-intent";
const STAGE: &str = ".hirsel-package-stage";

#[derive(Serialize, Deserialize)]
pub(super) struct WriteFile {
    pub(super) path: PathBuf,
    contents: String,
    mode: u32,
}

impl WriteFile {
    pub(super) fn new(
        scope: &File,
        directory: &File,
        relative: &Path,
        name: &str,
        bytes: &[u8],
    ) -> Result<Self, Failure> {
        let walked = walk(scope, relative)
            .map_err(|e| e.explain("workspace", &relative.display().to_string()))?;
        let path = walked.path.join(name);
        let opened = walked
            .directory()
            .map_err(|e| e.explain("workspace", &relative.display().to_string()))?;
        if hirsel_pkg::package_workspace::identity(&opened)?
            != hirsel_pkg::package_workspace::identity(directory)?
        {
            return Err(format!("{} moved while planning the edit", path.display()).into());
        }
        Ok(Self {
            path,
            contents: std::str::from_utf8(bytes)?.to_owned(),
            mode: file_mode(&fd_path(directory)?.join(name))?,
        })
    }

    fn target(&self, scope: &File) -> Result<(File, PathBuf), Failure> {
        if !self
            .path
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
            || !(self.path == Path::new(LOCK)
                || self.path.file_name().is_some_and(|n| n == MANIFEST))
            || self.mode & !0o777 != 0
        {
            return Err(format!("invalid package intent target: {}", self.path.display()).into());
        }
        let parent = self.path.parent().unwrap();
        let walked = walk(scope, parent)
            .map_err(|e| e.explain("package intent", &self.path.display().to_string()))?;
        if walked.path != parent {
            return Err(format!("package intent directory moved: {}", parent.display()).into());
        }
        let directory = walked
            .directory()
            .map_err(|e| e.explain("package intent", &self.path.display().to_string()))?;
        if directory.metadata()?.dev() != scope.metadata()?.dev() {
            return Err(format!(
                "{} is on another filesystem than the workspace",
                self.path.display()
            )
            .into());
        }
        let target = fd_path(&directory)?.join(self.path.file_name().unwrap());
        Ok((directory, target))
    }
}

fn file_mode(target: &Path) -> io::Result<u32> {
    match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_file() => Ok(meta.permissions().mode() & 0o777),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a regular directory entry",
            target.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0o600),
        Err(e) => Err(e),
    }
}

fn stage(
    path: &Path,
    mode: u32,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    write(&mut file)?;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

pub(super) struct Target<'a> {
    edit: &'a WriteFile,
    _directory: File,
    path: PathBuf,
}

pub(super) fn targets<'a>(
    scope: &File,
    files: &'a [WriteFile],
) -> Result<Vec<Target<'a>>, Failure> {
    let mut seen = BTreeSet::new();
    files
        .iter()
        .map(|edit| {
            if !seen.insert(&edit.path) {
                return Err(
                    format!("duplicate package intent target: {}", edit.path.display()).into(),
                );
            }
            let (directory, path) = edit.target(scope)?;
            file_mode(&path)?;
            Ok(Target {
                edit,
                _directory: directory,
                path,
            })
        })
        .collect()
}

pub(super) fn record(root: &Path, files: &[WriteFile]) -> io::Result<()> {
    let stage_path = root.join(STAGE);
    stage(&stage_path, 0o600, |file| {
        let mut writer = io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, files)?;
        writer.flush()
    })?;
    durable_publish(&stage_path, &root.join(INTENT))?;
    Ok(())
}

pub(super) fn apply(
    scope: &File,
    root: &Path,
    targets: Vec<Target<'_>>,
    mut persisted: impl FnMut(),
) -> io::Result<()> {
    let stage_path = root.join(STAGE);
    for target in targets {
        let file = target.edit;
        // Recheck the final entry before replacing it, without following links.
        // Its parent is the open directory validated before recording the edit.
        file_mode(&target.path)?;
        stage(&stage_path, file.mode, |stage| {
            stage.write_all(file.contents.as_bytes())
        })?;
        durable_publish(&stage_path, &target.path)?;
        if file.path == Path::new(LOCK) {
            hirsel_pkg::package_store::trace_work(|| {
                serde_json::json!({
                    "lock_payload_bytes": file.contents.len(), "lock_file_syncs": 1,
                    "lock_replacements": 1, "lock_directory_syncs": 1,
                })
            });
        }
        persisted();
    }
    fs::remove_file(root.join(INTENT))?;
    scope.sync_all()?;
    Ok(())
}

pub(crate) fn recover(scope: &File) -> Result<(), Failure> {
    let root = fd_path(scope)?;
    // An unrenamed stage, whether from preparing the intent or one target,
    // is never needed. The durable intent holds the complete replacement set.
    match fs::remove_file(root.join(STAGE)) {
        Ok(()) => scope.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let intent = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join(INTENT))
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !intent.metadata()?.is_file() {
        return Err("the workspace package intent is not a regular file".into());
    }
    let files: Vec<WriteFile> = serde_json::from_reader(io::BufReader::new(intent))?;
    // The interrupted writer may have renamed the intent but not synced the root.
    scope.sync_all()?;
    apply(scope, &root, targets(scope, &files)?, || {})?;
    Ok(())
}
