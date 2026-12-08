use super::intent::{self, WriteFile};
use super::*;
use crate::package_add::Checkpoint;
use crate::receipt::EditReceipt;
use hirsel_host_tools::fd_path;
use hirsel_pkg::package_lock::NAME as LOCK;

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

#[allow(clippy::too_many_arguments)]
pub(crate) fn commit<'a>(
    command: &str,
    cwd: &Path,
    scope: &File,
    workspace: &Workspace,
    edits: impl IntoIterator<Item = (&'a File, &'a Path, &'a Captured)>,
    lock: (Option<&Captured>, &Lock),
    receipt: &mut EditReceipt,
    checkpoint: &mut dyn FnMut(Checkpoint),
) -> Result<(), Failure> {
    let (before_lock, lock) = lock;
    let root = fd_path(scope)?;
    let mut files = Vec::new();
    for (dir, relative, after) in edits {
        files.push(WriteFile::new(
            scope,
            dir,
            relative,
            MANIFEST,
            &after.bytes,
        )?);
    }
    if let Some((bytes, _)) = lock.pending() {
        files.push(WriteFile::new(
            scope,
            scope,
            Path::new(""),
            LOCK,
            bytes.as_bytes(),
        )?);
    }
    let current = crate::package_add::current_scope_for(cwd, scope, command, workspace.incomplete)?;
    if !workspace.same_manifests(&current) || Lock::capture(&current)?.as_ref() != before_lock {
        return Err(format!(
            "a manifest or hirsel.lock changed while hirsel {command} ran; nothing was written"
        )
        .into());
    }
    if files.is_empty() {
        receipt.apply(&[], &[]);
        return Ok(());
    }
    let targets = intent::targets(scope, &files)?;
    intent::record(&root, &files)?;
    checkpoint(Checkpoint::IntentRecorded);
    let mut committed = 0;
    let result = intent::apply(scope, &root, targets, || {
        committed += 1;
        checkpoint(Checkpoint::TargetPublished);
    });
    let paths: Vec<_> = files.into_iter().map(|file| file.path).collect();
    let (committed, pending) = paths.split_at(committed);
    receipt.apply(committed, pending);
    result.map_err(|error| {
        EditFailure::negative(
            hirsel_envelope::RefusalCode::PartialPublication,
            &format!(
                "{command} publication interrupted: {error}; the next package edit will finish it"
            ),
        )
        .into()
    })
}
