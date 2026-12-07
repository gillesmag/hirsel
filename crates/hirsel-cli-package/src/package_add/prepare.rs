use super::report::Report;
use super::*;
use hirsel_host_tools::fd_path;
use hirsel_pkg::{package_content::Id, package_files::open_directory};

pub(super) struct Prepared {
    pub id: Id,
    pub root: Option<Root>,
    pub locator: Option<SourceLocation>,
    pub ceiling: Option<u32>,
    pub needs_package: bool,
    pub entries: BTreeMap<Root, Library>,
    pub writes: Vec<ManifestWrite>,
    pub report: Report,
}

pub(super) fn binding(
    source: &Source,
    options: &Options,
    cwd: &Path,
    scope: &File,
    workspace: &Workspace,
    registry: &mut registry_select::Registry,
    checkpoint: &mut dyn FnMut(Checkpoint),
) -> Result<Prepared, Failure> {
    let root_manifest = workspace.directory.join(MANIFEST);
    let root_captured = workspace
        .captured_manifest(scope)?
        .cloned()
        .ok_or("the workspace changed while hirsel add ran")?;
    let selected = workspace.member.clone();
    if selected.is_none() && !options.workspace {
        return Err(format!(
            "{}: no package manifest here; pass --workspace to declare it for the workspace",
            root_manifest.display()
        )
        .into());
    }
    let member = selected.as_ref().map(|id| &workspace.members[id]);
    let shared = if options.workspace {
        let declared = Manifest::parse_tolerant(&root_captured.bytes, &root_manifest)?;
        Some(declared.workspace.ok_or_else(|| {
            format!(
                "{}: no workspace record; hirsel add does not create a workspace boundary",
                member
                    .map_or(&root_manifest, |member| &member.manifest_path)
                    .display()
            )
        })?)
    } else {
        None
    };
    let member_target = member
        .map(|member| -> Result<File, Failure> {
            Ok(open_directory(&fd_path(
                &walk(&workspace.root, &member.directory)
                    .and_then(|file| file.directory())
                    .map_err(|error| error.explain("workspace", "a directory"))?,
            )?)?)
        })
        .transpose()?;

    let (mut fetched_early, mut chose) = (Vec::new(), None);
    let (archive, locator, _len, local) = match source {
        Source::Registry(query) => {
            let libs = hirsel_pkg_registry::package_resolve::registry_inputs(
                workspace,
                registry.store(),
                BTreeMap::new(),
                &mut BTreeSet::new(),
            )?;
            let chosen = registry
                .add_candidate(
                    query,
                    &libs,
                    options.alias.as_deref(),
                    options.workspace,
                    workspace,
                )
                .map_err(|error| options.cooldown(error))?;
            let root = chosen.root;
            let len = chosen.library.encoded.len();
            let locator = SourceLocation::Registry(chosen.origin);
            let archive = PackageArchive {
                head: root,
                entries: [(root, chosen.library)].into(),
                docs: None,
            };
            (Some(archive), Some(locator), len, None)
        }
        Source::Toolchain(id) => {
            if toolchain_major(&id.name) != Some(id.major) {
                return Err(crate::toolchain::no_supplier(id).into());
            }
            (None, None, 0, Some((id.clone(), None)))
        }
        Source::Member(path) => {
            let (id, found) = find_member(workspace, cwd, path)?;
            (
                None,
                None,
                0,
                Some((id.clone(), Some(found.directory.clone()))),
            )
        }
        _ => {
            let capture = acquire(source, options, workspace, cwd)?;
            fetched_early = capture.fetched;
            chose = capture.chose;
            (Some(capture.archive), capture.locator, capture.len, None)
        }
    };
    checkpoint(Checkpoint::ArchiveCaptured);
    let root = archive.as_ref().map(|archive| archive.head);
    let id = match (&archive, &local) {
        (Some(archive), _) => archive.entries[&archive.head].content.id.clone(),
        (None, Some((id, _))) => id.clone(),
        (None, None) => unreachable!("every source names an archive or a local package"),
    };
    if let (Some(source), Some(root)) = (&locator, root) {
        edit::check_source(workspace, source, root, &id)?;
    }

    // A head with a local name is refused: only a workspace member has one (packages.md section 7).
    if local.is_none() && hirsel_pkg::package_manifest::name::local(&id.name) {
        return Err(format!("{id} has a local name; only a workspace member can have one").into());
    }
    let alias = options
        .alias
        .as_deref()
        .unwrap_or_else(|| hirsel_core_resolve::short_name(&id.name));
    if matches!(source, Source::Toolchain(_)) && alias != id.name {
        return Err(format!("a toolchain package must use its bare name {id}").into());
    }
    let prior = member.and_then(|member| member.package.dependencies.get(alias));
    let bound = member.and_then(|member| {
        let bound = member.aliases.get(alias)?;
        member.edges.get_key_value(bound)
    });
    if let Some((name, _)) = bound
        && let Some(member) = member
        && *name != id
    {
        return Err(edit::alias_taken(
            &member.manifest_path,
            "dependencies",
            alias,
            name,
        ));
    }
    let bound_root = bound.and_then(|(_, edge)| match edge {
        Edge::Published(root, _) => Some(*root),
        _ => None,
    });
    let directory = local
        .as_ref()
        .and_then(|(_, directory)| directory.as_deref());
    let edge = match (directory, root) {
        (Some(_), _) => Edge::Member,
        (None, Some(root)) => Edge::Published(root, locator.clone()),
        (None, None) => Edge::Toolchain,
    };
    // Every add writes the binding's ceiling as exactly the `--allow` set; a toolchain
    // binding has none.
    let ceiling = (!matches!(edge, Edge::Toolchain)).then_some(options.allow);
    let edit_ceiling = |previous: Option<&Dependency>| {
        ceiling.filter(|mask| {
            !matches!(
                (previous, &edge),
                (Some(Dependency::Published(_, _, _, old)), Edge::Published(..))
                    | (Some(Dependency::Member(_, _, old)), Edge::Member) if old == mask
            )
        })
    };
    let mut writes = Vec::new();
    let (updated, previous_root, needs_package);
    if let Some(shared) = &shared {
        let entry = shared.dependencies.get(alias);
        let same = match (entry, &edge) {
            (
                Some(Dependency::Published(declared, old_root, old_source, mask)),
                Edge::Published(..),
            ) => {
                *declared == id
                    && Some(*old_root) == root
                    && old_source.as_ref().and_then(root_relative) == locator
                    && *mask == options.allow
            }
            (Some(Dependency::Member(declared, _, mask)), Edge::Member) => {
                *declared == id && *mask == options.allow
            }
            (Some(Dependency::Toolchain(declared)), Edge::Toolchain) => *declared == id,
            _ => false,
        };
        if let Some(entry) = entry {
            let removed = matches!(
                entry,
                Dependency::Toolchain(old) if toolchain_major(&old.name) != Some(old.major)
            );
            let existing = match entry {
                Dependency::Toolchain(id)
                | Dependency::Member(id, ..)
                | Dependency::Published(id, ..) => id,
                Dependency::Inherited => unreachable!("workspace rows cannot inherit"),
            };
            if !removed && *existing != id {
                return Err(edit::alias_taken(
                    &root_manifest,
                    "workspace.dependencies",
                    alias,
                    existing,
                ));
            }
        }
        let authority = |dependency: &Dependency| match dependency {
            Dependency::Published(_, _, _, mask) | Dependency::Member(_, _, mask) => *mask,
            _ => 0,
        };
        let own = prior.filter(|dependency| !matches!(dependency, Dependency::Inherited));
        if let (Some(dependency), Some(member), Some((name, old))) = (own, member, bound)
            && (old != &edge || authority(dependency) != entry.map_or(0, authority))
        {
            return Err(format!(
                "{}: dependencies.{} differs from the workspace binding; edit the local binding before inheriting it
  {} = {}
  {} = {}",
                member.manifest_path.display(),
                alias,
                member.manifest_path.display(),
                edit::spelling(name, old),
                root_manifest.display(),
                edit::spelling(&id, &edge),
            )
            .into());
        }
        let root_package = member.is_some_and(|member| member.directory.as_os_str().is_empty());
        let path = directory.map(|directory| relative_to(Path::new(""), directory));
        let proposed = if same && (!root_package || matches!(prior, Some(Dependency::Inherited))) {
            root_captured.clone()
        } else {
            Captured {
                bytes: edit::shared(
                    &root_captured.bytes,
                    alias,
                    &id,
                    &edit::form(path.as_deref(), root, locator.as_ref()),
                    edit_ceiling(entry),
                    root_package,
                )?
                .into_bytes()
                .into(),
                identity: root_captured.identity,
            }
        };
        writes.push(ManifestWrite {
            directory: scope.try_clone()?,
            relative: PathBuf::new(),
            before: root_captured.clone(),
            proposed,
        });
        if let (Some(member), Some(target)) = (member, &member_target)
            && !root_package
        {
            let before = workspace
                .captured_manifest(target)?
                .expect("the selected manifest was captured")
                .clone();
            let proposed = if matches!(prior, Some(Dependency::Inherited)) {
                before.clone()
            } else {
                Captured {
                    bytes: edit::inherit(&before.bytes, alias)?.into_bytes().into(),
                    identity: before.identity,
                }
            };
            writes.push(ManifestWrite {
                directory: target.try_clone()?,
                relative: member.directory.clone(),
                before,
                proposed,
            });
        }
        let replaced = match entry {
            Some(Dependency::Published(_, old_root, ..)) if !same => Some(*old_root),
            _ => None,
        };
        previous_root = replaced.or(own.and(bound_root));
        updated = (entry.is_some() && !same) || own.is_some();
        needs_package = member.is_some();
    } else {
        let member = member.expect("a package was selected");
        let target = member_target.as_ref().expect("a package was selected");
        let relative = &member.directory;
        let declared = match &locator {
            Some(SourceLocation::Archive(path)) => Some(SourceLocation::Archive(relative_to(
                relative,
                Path::new(path),
            ))),
            other => other.clone(),
        };
        let path = directory.map(|directory| relative_to(relative, directory));
        let inherited = matches!(prior, Some(Dependency::Inherited));
        let unchanged = match (prior, &edge) {
            (Some(Dependency::Inherited), _)
            | (Some(Dependency::Toolchain(_)), Edge::Toolchain) => true,
            (Some(Dependency::Published(_, _, _, mask)), Edge::Published(..))
            | (Some(Dependency::Member(_, _, mask)), Edge::Member) => *mask == options.allow,
            _ => false,
        } && bound.is_some_and(|(_, existing)| *existing == edge);
        if inherited && !unchanged {
            return Err(format!(
                "{}: dependencies.{} inherits the workspace binding; pass --workspace to change its declaration or run hirsel update {alias}",
                member.manifest_path.display(),
                alias
            )
            .into());
        }
        let before = workspace
            .captured_manifest(target)?
            .expect("the selected manifest was captured")
            .clone();
        let proposed = if unchanged {
            before.clone()
        } else {
            Captured {
                bytes: edit::binding(
                    &before.bytes,
                    alias,
                    &id,
                    &edit::form(path.as_deref(), root, declared.as_ref()),
                    edit_ceiling(prior),
                )?
                .into_bytes()
                .into(),
                identity: before.identity,
            }
        };
        writes.push(ManifestWrite {
            directory: target.try_clone()?,
            relative: relative.clone(),
            before,
            proposed,
        });
        previous_root = bound_root;
        updated = prior.is_some();
        needs_package = true;
    }
    let unchanged = writes.iter().all(|write| !write.changes());

    let mut report = Report {
        result: if unchanged {
            "unchanged"
        } else if updated {
            "updated"
        } else {
            "added"
        },
        alias: alias.to_owned(),
        id: id.to_string(),
        root: root.map(|root| root.to_string()),
        source: match (&locator, &local) {
            (Some(locator), _) => locator.to_string(),
            (None, Some((_, None))) => "toolchain".into(),
            (None, Some((_, Some(directory)))) => {
                let dir = directory.to_str().ok_or("member directory is not UTF-8")?;
                format!("member:{}", if dir.is_empty() { "." } else { dir })
            }
            (None, None) => "store".into(),
        },
        previous_root: previous_root.map(|root| root.to_string()),
        registry: BTreeMap::new(),
        cache: "complete",
        fetched: fetched_early.into_iter().collect(),
        closure: Vec::new(),
        chose,
    };
    let mut entries = BTreeMap::<Root, Library>::new();
    for (entry_root, library) in archive.into_iter().flat_map(|archive| archive.entries) {
        // A root named from the store is there already; every other source puts its bundle
        // in the store, an archive outside the workspace included.
        let new = if !matches!(source, Source::Store(_)) {
            options
                .store
                .cache
                .install_entry(entry_root, &library.encoded)
                .map_err(|error| format!("package store: {error}\n  cache: partial"))?
        } else {
            false
        };
        report.closure.push(ClosureRow {
            id: library.content.id.to_string(),
            root: entry_root.to_string(),
            new,
        });
        entries.insert(entry_root, library);
    }
    if let (Some(source), Some(root)) = (&locator, root) {
        let recorded = options.store.cache.record(&source.to_string(), root);
        recorded.map_err(|error| format!("package store: {error}\n  cache: partial"))?;
    }
    Ok(Prepared {
        id,
        root,
        locator,
        ceiling,
        needs_package,
        entries,
        writes,
        report,
    })
}
