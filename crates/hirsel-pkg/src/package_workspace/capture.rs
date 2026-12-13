//! Capture the files named by a member manifest under the workspace's budget.
use super::{
    ARCHIVE_LIMIT, BTreeMap, BTreeSet, Captured, Content, Edge, File, FileId, ForeignCode, Id,
    MANIFEST, Member, Package, Path, PathBuf, RefusalCase, Serialize, Source, WalkError, Workspace,
    identity, open_directory, walk,
};
use crate::package_content::{ArchiveRow, ForeignModule};

impl Workspace {
    /// The member manifest used in resolution, without a second filesystem read.
    pub fn member_manifest(&self, member: &Member) -> Option<&[u8]> {
        Some(&self.manifests.get(&member.directory_id?)?.as_ref()?.bytes)
    }

    pub fn root_manifest(&self) -> std::io::Result<&[u8]> {
        self.captured_manifest(&self.root)?
            .map(|captured| captured.bytes.as_ref())
            .ok_or_else(|| std::io::Error::other("frozen workspace has no captured root manifest"))
    }

    /// Resolve a new package without enrolling it in an ancestor workspace.
    pub fn discover_standalone(dir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let boundary = identity(&open_directory(dir)?)?;
        Self::discover_with_budget(
            dir,
            true,
            false,
            BTreeMap::new(),
            None,
            Some(boundary),
            &mut CaptureBudget::default(),
            false,
        )?
        .ok_or_else(|| format!("{} has no package manifest", dir.display()).into())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceRootRefusal {
    manifest: PathBuf,
    members: Vec<String>,
    omitted: usize,
}

impl WorkspaceRootRefusal {
    pub(super) fn new(manifest: PathBuf, members: &[String]) -> Self {
        const SHOWN: usize = 12;
        let mut ordered: Vec<_> = members.iter().collect();
        ordered.sort_unstable();
        Self {
            manifest,
            members: ordered.into_iter().take(SHOWN).cloned().collect(),
            omitted: members.len().saturating_sub(SHOWN),
        }
    }
}

impl std::fmt::Display for WorkspaceRootRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is a workspace root, not a package; name a member directory",
            self.manifest.display()
        )?;
        if self.members.is_empty() {
            return write!(f, ". The manifest declares no members");
        }
        write!(f, ". Declared members: ")?;
        for (i, member) in self.members.iter().enumerate() {
            if i != 0 {
                write!(f, ", ")?;
            }
            write!(f, "{member:?}")?;
        }
        if self.omitted != 0 {
            write!(f, ", and {} more (see the manifest)", self.omitted)?;
        }
        Ok(())
    }
}

impl std::error::Error for WorkspaceRootRefusal {}

pub fn archive_path(from: &Path, path: &str) -> Option<String> {
    if path.is_empty() || path.starts_with('/') {
        return None;
    }
    let mut components: Vec<_> = from.iter().map(|c| c.to_str()).collect::<Option<_>>()?;
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            normal => components.push(normal),
        }
    }
    (!components.is_empty()).then(|| components.join("/"))
}

pub fn cycles(edges: &BTreeMap<Id, BTreeMap<Id, Edge>>) -> Result<(), String> {
    let mut finished = BTreeSet::new();
    for start in edges.keys() {
        if finished.contains(start) {
            continue;
        }
        let member_edges = |id: &Id| {
            edges[id]
                .iter()
                .filter_map(|(id, edge)| matches!(edge, Edge::Member).then_some(id))
        };
        let mut stack = vec![(start, member_edges(start))];
        let mut visiting = BTreeMap::from([(start, 0)]);
        while let Some((id, outgoing)) = stack.last_mut() {
            let Some(next) = outgoing.next() else {
                finished.insert(*id);
                visiting.remove(id);
                stack.pop();
                continue;
            };
            if finished.contains(next) {
                continue;
            }
            if let Some(&first) = visiting.get(next) {
                let mut cycle: Vec<_> = stack[first..].iter().map(|(id, _)| *id).collect();
                let smallest = cycle
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, id)| *id)
                    .unwrap()
                    .0;
                cycle.rotate_left(smallest);
                cycle.push(cycle[0]);
                return Err(format!(
                    "the members' path bindings form a cycle: {}",
                    cycle
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" -> ")
                ));
            }
            visiting.insert(next, stack.len());
            stack.push((next, member_edges(next)));
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) enum CaptureBudget {
    #[default]
    Full,
    ForeignHeader,
    Bounded {
        files: usize,
        bytes: usize,
    },
}

impl CaptureBudget {
    pub(super) fn bounded(files: usize, bytes: usize) -> Self {
        Self::Bounded { files, bytes }
    }

    pub(super) fn limit(&self) -> usize {
        match self {
            Self::Bounded { bytes, .. } => (*bytes).min(ARCHIVE_LIMIT),
            Self::Full | Self::ForeignHeader => ARCHIVE_LIMIT,
        }
    }

    pub(super) fn debit(&mut self, length: usize) -> Result<(), String> {
        if let Self::Bounded { files, bytes } = self {
            *files = files
                .checked_sub(1)
                .ok_or("too many remote test workspace files")?;
            *bytes = bytes
                .checked_sub(length)
                .ok_or("remote test workspace exceeds its byte limit")?;
        }
        Ok(())
    }
}

pub fn read_manifest(dir: &File, path: &Path) -> Result<Option<Captured>, String> {
    read_manifest_bounded(dir, path, &mut CaptureBudget::default())
}

pub(super) fn read_manifest_bounded(
    dir: &File,
    path: &Path,
    budget: &mut CaptureBudget,
) -> Result<Option<Captured>, String> {
    let manifest = path.join(MANIFEST);
    let file = match walk(dir, Path::new(MANIFEST)) {
        Ok(file) => file,
        Err(WalkError::Missing) => {
            hirsel_core_ids::input_watch::file(&manifest, None);
            return Ok(None);
        }
        Err(error) => {
            watch_unreadable(&manifest);
            return Err(format!(
                "{}: {}",
                manifest.display(),
                error.explain("package", "a regular file")
            ));
        }
    };
    let captured = file.read(budget.limit()).map_err(|error| {
        watch_unreadable(&manifest);
        format!(
            "{}: {}",
            manifest.display(),
            error.explain("package", "a regular file")
        )
    })?;
    hirsel_core_ids::input_watch::file(&manifest, Some(&captured.bytes));
    budget.debit(captured.bytes.len())?;
    Ok(Some(captured))
}

pub(super) fn watch_unreadable(path: &Path) {
    use hirsel_core_ids::input_watch::{self, Kind, Stamp};
    input_watch::record(path, Kind::File, || Stamp::Unreadable);
}

fn file_error(path: &Path, field: &str, file: &str, error: &WalkError) -> String {
    format!(
        "{}: {field} {file:?} {}",
        path.display(),
        error.explain("package", "a regular file")
    )
}

pub(super) fn capture_member(
    dir: &File,
    manifest_path: &Path,
    package: &Package,
    inputs: &mut BTreeSet<FileId>,
    budget: &mut CaptureBudget,
) -> Result<(Content, BTreeMap<String, Source>, Vec<RefusalCase>), String> {
    let id = &package.id;
    let header = matches!(budget, CaptureBudget::ForeignHeader);
    let mut capture =
        |opened: Result<crate::package_files::Walked, WalkError>, file: &str, field: &str| {
            let result = opened.and_then(|file| file.read(budget.limit()));
            if hirsel_core_ids::input_watch::active() {
                let path = manifest_path.with_file_name(file);
                match &result {
                    Ok(captured) if !matches!(field, "sources:" | "tests.sources:") => {
                        hirsel_core_ids::input_watch::file(&path, Some(&captured.bytes));
                    }
                    Err(WalkError::Missing) => hirsel_core_ids::input_watch::file(&path, None),
                    Err(_) => watch_unreadable(&path),
                    Ok(_) => {}
                }
            }
            let result = result.map_err(|error| file_error(manifest_path, field, file, &error))?;
            budget.debit(result.bytes.len())?;
            inputs.insert(result.identity);
            Ok::<_, String>(result.bytes)
        };
    let mut read = |file: &str, field: &str| capture(walk(dir, Path::new(file)), file, field);
    let mut sources = |listed: &BTreeMap<String, Vec<String>>, field| {
        listed
            .iter()
            .map(|(file, module)| {
                Ok((
                    file.clone(),
                    Source {
                        module: module.clone(),
                        bytes: bytes::Bytes::from_owner(read(file, field)?),
                    },
                ))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()
    };
    let files = sources(&package.sources, "sources:")?;
    let tests = sources(&package.test_sources, "tests.sources:")?;
    let refusal_cases = package
        .refusal_cases
        .iter()
        .map(|path| {
            Ok(RefusalCase {
                path: path.clone(),
                bytes: bytes::Bytes::from_owner(read(path, "tests.refusals:")?),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut foreign = BTreeMap::new();
    for (module, spec) in &package.foreign {
        let field = format!("foreign.{}", module.join("."));
        let mut row = |row: &crate::package_manifest::Archive, what: &str, opened| {
            Ok::<_, String>(ArchiveRow {
                path: row.file.clone(),
                pin: row.pin,
                system: row.system.clone(),
                bytes: capture(opened, &row.file, &format!("{field}: {what}"))?,
            })
        };
        let code = match &spec.code {
            crate::package_manifest::Code::Native { thread, archives } => {
                let mut captured = BTreeMap::new();
                for (target, archive) in archives {
                    let opened = walk(dir, Path::new(&archive.file));
                    if header && matches!(opened, Err(WalkError::Missing)) {
                        continue;
                    }
                    captured.insert(target.clone(), row(archive, "archive", opened)?);
                }
                ForeignCode::Native {
                    thread: *thread,
                    archives: captured,
                }
            }
            crate::package_manifest::Code::Wasm { module, imports } => ForeignCode::Wasm {
                module: row(module, "module", walk(dir, Path::new(&module.file)))?,
                imports: imports.clone(),
            },
        };
        foreign.insert(
            module.clone(),
            ForeignModule {
                symbols: spec.symbols.clone(),
                code,
            },
        );
    }
    let mut assets = BTreeMap::new();
    let mut remaining = crate::package_content::ASSET_BYTES;
    for path in &package.assets {
        let error = |e| file_error(manifest_path, "assets:", path, &e);
        let opened =
            crate::package_files::walk_with_links(dir, Path::new(path), false).map_err(error)?;
        if opened.length() > remaining as u64 {
            return Err(crate::package_content::ASSET_OVERFLOW.into());
        }
        let (bytes, identity) = opened
            .read_vec(remaining.min(budget.limit()))
            .map_err(error)?;
        remaining -= bytes.len();
        budget.debit(bytes.len())?;
        inputs.insert(identity);
        hirsel_core_ids::input_watch::file(&manifest_path.with_file_name(path), Some(&bytes));
        assets.insert(path.clone(), bytes.into());
    }
    let content = Content {
        assets,
        comptime: package.comptime,
        id: id.clone(),
        version: package.version.clone(),
        min_hirsel: package
            .min_hirsel
            .unwrap_or(hirsel_core_ids::hirsel_version::Core::LOCAL),
        bindings: BTreeMap::new(),
        files,
        foreign,
    };
    Ok((content, tests, refusal_cases))
}

impl Member {
    /// A member captured from a Git tree without a host directory identity.
    pub fn from_git_snapshot(
        directory: PathBuf,
        manifest_path: PathBuf,
        package: Package,
        edges: BTreeMap<Id, Edge>,
        aliases: BTreeMap<String, Id>,
        content: Content,
    ) -> Self {
        Self {
            directory,
            manifest_path,
            package,
            edges,
            aliases,
            content,
            directory_id: None,
            toolchain: false,
            supplied: false,
            ceilings: BTreeMap::new(),
            tests: BTreeMap::new(),
            refusal_cases: Vec::new(),
        }
    }
}
