use super::*;
use crate::package_add::{paths::publish_staged, stage};
use hirsel_pkg::package_lock::NAME as LOCK;
use std::io;
use tempfile::NamedTempFile;

pub(super) struct Edit {
    pub(super) dir: File,
    pub(super) relative: PathBuf,
    pub(super) before: Captured,
    pub(super) after: Captured,
}

impl Edit {
    pub(super) fn new(
        workspace: &Workspace,
        dir: File,
        relative: PathBuf,
    ) -> Result<Self, Failure> {
        let before = workspace
            .captured_manifest(&dir)?
            .ok_or("workspace manifest disappeared")?
            .clone();
        let after = before.clone();
        Ok(Self {
            dir,
            relative,
            before,
            after,
        })
    }

    pub(super) fn replace(&mut self, text: String) {
        self.after.bytes = text.into_bytes().into();
    }

    pub(super) fn changed(&self) -> bool {
        self.before.bytes != self.after.bytes
    }
}

struct Staged<'a> {
    dir: &'a File,
    name: &'static str,
    before: Option<NamedTempFile>,
    after: NamedTempFile,
    path: PathBuf,
}

impl<'a> Staged<'a> {
    fn new(
        dir: &'a File,
        name: &'static str,
        before: Option<&Captured>,
        after: &[u8],
    ) -> io::Result<Self> {
        Ok(Self {
            dir,
            name,
            before: before.map(|b| stage(dir, name, &b.bytes)).transpose()?,
            after: stage(dir, name, after)?,
            path: hirsel_host_tools::fd_path(dir)?.join(name),
        })
    }
}

pub(crate) struct Partial {
    pub(crate) detail: String,
    pub(crate) committed: Vec<PathBuf>,
    pub(crate) pending: Vec<PathBuf>,
}

pub(crate) fn commit<'a>(
    command: &str,
    cwd: &Path,
    scope: &File,
    workspace: &Workspace,
    edits: impl IntoIterator<Item = (&'a File, &'a Captured, &'a Captured)>,
    before_lock: Option<&Captured>,
    lock: &Lock,
) -> Result<Option<Partial>, Failure> {
    let mut staged = Vec::new();
    for (dir, before, after) in edits {
        staged.push(Staged::new(dir, MANIFEST, Some(before), &after.bytes)?);
    }
    if let Some((bytes, _)) = lock.pending() {
        staged.push(Staged::new(scope, LOCK, before_lock, bytes.as_bytes())?);
    }
    let current = crate::package_add::current_scope_for(cwd, scope, command, workspace.incomplete)?;
    if !workspace.same_manifests(&current) || Lock::capture(&current)?.as_ref() != before_lock {
        return Err(format!(
            "a manifest or hirsel.lock changed while hirsel {command} ran; nothing was written"
        )
        .into());
    }
    let relative = |path: &Path| {
        path.strip_prefix(&workspace.directory)
            .unwrap_or(path)
            .to_path_buf()
    };
    let paths: Vec<_> = staged.iter().map(|edit| relative(&edit.path)).collect();
    let mut published = Vec::new();
    for Staged {
        dir,
        name,
        before,
        after,
        path,
    } in staged
    {
        // A failed publication may already have renamed: roll it back as published.
        published.push((dir, name, before, path));
        let result = publish_staged(after, dir, name).map(drop);
        if let Err(error) = result {
            let mut failed = Vec::new();
            let mut committed = Vec::new();
            for (dir, name, before, path) in published.into_iter().rev() {
                let restored = match before {
                    Some(before) => {
                        let (_, staged) = before.into_parts();
                        hirsel_host_tools::durable_publish(&staged, &path)
                            .and_then(|()| staged.keep().map(drop).map_err(|e| e.error))
                    }
                    None => match std::fs::remove_file(&path) {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                        removed => removed,
                    },
                };
                if restored.is_err() {
                    committed.push(relative(&path));
                }
                if let Err(rollback) = restored.and_then(|()| dir.sync_all()) {
                    failed.push(format!("{name}: {rollback}"));
                }
            }
            return if failed.is_empty() {
                Err(EditFailure::negative(
                    hirsel_envelope::RefusalCode::PublicationRolledBack,
                    &format!("{command} rolled back: {error}"),
                )
                .into())
            } else {
                let pending = paths
                    .into_iter()
                    .filter(|path| !committed.contains(path))
                    .collect();
                Ok(Some(Partial {
                    detail: format!(
                        "{command} publication failed: {error}\n  rollback failed: {}",
                        failed.join(", ")
                    ),
                    committed,
                    pending,
                }))
            };
        }
    }
    Ok(None)
}
