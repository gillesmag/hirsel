use super::*;
use hirsel_core_ids::ContentHash;

enum Probe {
    Start(FileId),
    Parent(FileId, FileId),
    Directory(FileId, PathBuf, PathBuf, FileId),
    Manifest(FileId, PathBuf, Option<ContentHash>),
}

#[derive(Default)]
pub(super) struct Trace(Option<Vec<Probe>>);

impl Trace {
    pub(super) fn new(record: bool) -> Self {
        Self(record.then(Vec::new))
    }
    pub(super) fn start(&mut self, dir: &File) -> io::Result<()> {
        if let Some(steps) = &mut self.0 {
            steps.push(Probe::Start(identity(dir)?));
        }
        Ok(())
    }
    pub(super) fn parent(&mut self, dir: &File) -> io::Result<File> {
        let above = parent(dir)?;
        if let Some(steps) = &mut self.0 {
            steps.push(Probe::Parent(identity(dir)?, identity(&above)?));
        }
        Ok(above)
    }
    pub(super) fn manifest(&mut self, id: FileId, path: &Path, content: Option<&Captured>) {
        if let Some(steps) = &mut self.0 {
            steps.push(Probe::Manifest(
                id,
                path.to_owned(),
                content.map(|v| ContentHash::of_bytes(&v.bytes)),
            ));
        }
    }
    pub(super) fn directory(&mut self, root: FileId, path: &Path, resolved: &Path, id: FileId) {
        if let Some(steps) = &mut self.0 {
            steps.push(Probe::Directory(
                root,
                path.to_owned(),
                resolved.to_owned(),
                id,
            ));
        }
    }
}

pub(super) struct MemberPlan {
    id: FileId,
    directory: PathBuf,
    manifest: PathBuf,
    package: Package,
    edges: BTreeMap<Id, Edge>,
    aliases: BTreeMap<String, Id>,
    ceilings: BTreeMap<String, u32>,
}

impl MemberPlan {
    pub(super) fn new(id: FileId, member: &Member) -> Self {
        Self {
            id,
            directory: member.directory.clone(),
            manifest: member.manifest_path.clone(),
            package: member.package.clone(),
            edges: member.edges.clone(),
            aliases: member.aliases.clone(),
            ceilings: member.ceilings.clone(),
        }
    }
}

pub(super) struct Layout {
    dir: PathBuf,
    probes: Vec<Probe>,
    root: FileId,
    directory: PathBuf,
    selected: Option<Id>,
    members: BTreeMap<Id, MemberPlan>,
    selections: crate::package_manifest::Selections,
    workspace_dependencies: BTreeMap<String, Dependency>,
}

impl Layout {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        dir: &Path,
        trace: Trace,
        root: FileId,
        directory: &Path,
        selected: &Option<Id>,
        members: BTreeMap<Id, MemberPlan>,
        selections: &crate::package_manifest::Selections,
        workspace_dependencies: &BTreeMap<String, Dependency>,
    ) -> Self {
        Self {
            dir: dir.to_owned(),
            probes: trace.0.unwrap(),
            root,
            directory: directory.to_owned(),
            selected: selected.clone(),
            members,
            selections: selections.clone(),
            workspace_dependencies: workspace_dependencies.clone(),
        }
    }

    /// Repeat the descriptor-relative walks that established workspace ownership.
    /// Absence is an input too. A failed probe sends the request through discovery
    /// so membership changes and path refusals get their ordinary diagnostics.
    fn validate(&self, dir: &Path) -> Option<(BTreeMap<FileId, File>, Manifests)> {
        if self.dir != dir {
            return None;
        }
        let mut handles = BTreeMap::new();
        let mut manifests = Manifests::new();
        for probe in &self.probes {
            let (file, expected) = match probe {
                Probe::Start(id) => (open_directory(dir).ok()?, id),
                Probe::Parent(from, id) => (parent(handles.get(from)?).ok()?, id),
                Probe::Directory(from, path, resolved, id) => {
                    let opened = walk(handles.get(from)?, path).ok()?;
                    if opened.path != *resolved {
                        return None;
                    }
                    (opened.directory().ok()?, id)
                }
                Probe::Manifest(from, path, digest) => {
                    let current = read_manifest(handles.get(from)?, path).ok()?;
                    if current.as_ref().map(|v| ContentHash::of_bytes(&v.bytes)) != *digest {
                        return None;
                    }
                    manifests.insert(*from, current);
                    continue;
                }
            };
            if identity(&file).ok()? != *expected {
                return None;
            }
            handles.insert(*expected, file);
        }
        Some((handles, manifests))
    }
}

#[derive(Default)]
pub struct WorkspaceCache {
    pub(super) layout: Option<Layout>,
}

impl WorkspaceCache {
    pub fn discover(
        &mut self,
        dir: &Path,
    ) -> Result<Option<Workspace>, Box<dyn std::error::Error>> {
        if let Some(layout) = &self.layout
            && let Some((mut dirs, manifests)) = layout.validate(dir)
        {
            let mut inputs = BTreeSet::new();
            let mut members = BTreeMap::new();
            for (id, plan) in &layout.members {
                let (content, tests, refusal_cases) = capture_member(
                    &dirs[&plan.id],
                    &plan.manifest,
                    &plan.package,
                    &mut inputs,
                    &mut CaptureBudget::default(),
                )?;
                members.insert(
                    id.clone(),
                    Member {
                        directory: plan.directory.clone(),
                        directory_id: Some(plan.id),
                        toolchain: false,
                        supplied: false,
                        manifest_path: plan.manifest.clone(),
                        package: plan.package.clone(),
                        edges: plan.edges.clone(),
                        aliases: plan.aliases.clone(),
                        ceilings: plan.ceilings.clone(),
                        content,
                        tests,
                        refusal_cases,
                    },
                );
            }
            return Ok(Some(Workspace {
                root: dirs.remove(&layout.root).unwrap(),
                directory: layout.directory.clone(),
                member: layout.selected.clone(),
                members,
                selections: layout.selections.clone(),
                workspace_dependencies: layout.workspace_dependencies.clone(),
                incomplete: false,
                root_refusal: None,
                library_root: None,
                inputs,
                manifests,
                test_bindings: BTreeMap::new(),
            }));
        }
        self.layout = None;
        Workspace::discover_with(dir, true, false, Manifests::new(), Some(self))
    }
}
