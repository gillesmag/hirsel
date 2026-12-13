//! The sources a dev session watches.
use super::*;

#[derive(Clone, PartialEq)]
pub(super) struct Sources {
    pub(super) files: Vec<PathBuf>,
    pub(super) protected: Vec<PathBuf>,
    pub(super) has_grants: bool,
    pub(super) root_limit: Option<u64>,
    pub(super) exec: Vec<String>,
}

pub(super) fn sources(server: &Path) -> Result<Sources, Error> {
    let workspace = Workspace::discover(server)?.ok_or("dev requires a Hirsel package")?;
    let mut files = vec![workspace.directory.join(hirsel_pkg::package_dir::MANIFEST)];
    let mut visited = std::collections::BTreeSet::new();
    let mut pending = vec![workspace.selected()?];
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let member = &workspace.members[id];
        pending.extend(
            member
                .edges
                .keys()
                .filter(|id| workspace.members.contains_key(*id)),
        );
    }
    let mut protected = files.clone();
    for (id, member) in &workspace.members {
        let mut paths = Vec::new();
        paths.push(member.manifest_path.clone());
        let directory = workspace.directory.join(&member.directory);
        paths.extend(member.content.files.keys().map(|path| directory.join(path)));
        paths.extend(member.tests.keys().map(|path| directory.join(path)));
        for foreign in member.content.foreign.values() {
            match &foreign.code {
                hirsel_core_resolve::ForeignCode::Native { archives, .. } => paths.extend(
                    archives
                        .values()
                        .map(|archive| directory.join(&archive.path)),
                ),
                hirsel_core_resolve::ForeignCode::Wasm { module, .. } => {
                    paths.push(directory.join(&module.path));
                }
            }
        }
        let canonical: Vec<_> = paths
            .iter()
            .filter_map(|path| path.canonicalize().ok())
            .collect();
        paths.extend(canonical);
        if visited.contains(id) {
            files.extend_from_slice(&paths);
        }
        protected.extend(paths);
    }
    files.sort();
    files.dedup();
    protected.sort();
    protected.dedup();
    let selected = workspace
        .selected()
        .ok()
        .and_then(|id| workspace.members.get(id));
    let exec = match selected {
        Some(member) => {
            hirsel_pkg::package_dir::grants::exec_arguments(member.package.program.as_ref())?
        }
        None => Vec::new(),
    };
    Ok(Sources {
        files,
        protected,
        has_grants: selected.is_some_and(|m| m.package.program.is_some()),
        root_limit: selected.and_then(|m| m.package.launch.root_limit),
        exec,
    })
}

pub(super) fn fallback_sources(server: &Path) -> Vec<PathBuf> {
    server
        .ancestors()
        .map(|path| path.join(hirsel_pkg::package_dir::MANIFEST))
        .collect()
}

/// Regular files under `<server>/web` (excluding `.hirsel-dev` and generated SDK
/// directories) watched for live CSS swaps and browser reloads.
pub(super) fn web_assets(server: &Path, skip: &[PathBuf]) -> Vec<PathBuf> {
    let web = server.join("web");
    if !web.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    let mut pending = vec![web];
    while let Some(dir) = pending.pop() {
        if skip.iter().any(|root| dir.starts_with(root)) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name() == ".hirsel-dev" {
                continue;
            }
            if skip.iter().any(|root| path.starts_with(root)) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    files.dedup();
    files
}
