use super::*;

#[derive(Default)]
pub(crate) struct TestBindings {
    pub aliases: BTreeMap<String, Id>,
    pub ceilings: BTreeMap<String, u32>,
}

impl Workspace {
    pub fn linked_aliases<'a>(
        &'a self,
        member: &'a Member,
        include_tests: bool,
    ) -> impl Iterator<Item = (&'a String, &'a Id)> {
        let tests = self
            .test_bindings
            .get(&member.package.id)
            .filter(|_| include_tests);
        member
            .aliases
            .iter()
            .chain(tests.into_iter().flat_map(|bindings| &bindings.aliases))
    }

    pub fn alias_allowance(&self, member: &Member, alias: &str, tests: bool) -> u32 {
        if let Some(mask) = member.ceilings.get(alias) {
            return *mask;
        }
        if tests && let Some(bindings) = self.test_bindings.get(&member.package.id) {
            return bindings.ceilings.get(alias).copied().unwrap_or(0);
        }
        0
    }
}

pub(super) struct EdgeInputs<'a> {
    pub(super) root: &'a File,
    pub(super) root_id: FileId,
    pub(super) root_manifest: &'a Path,
    pub(super) opened: &'a BTreeMap<FileId, Id>,
    pub(super) inherited: Option<&'a BTreeMap<String, Dependency>>,
    pub(super) tolerant: bool,
}

pub(super) fn is_removed_toolchain(id: &Id) -> bool {
    crate::package_content::toolchain_major(&id.name) != Some(id.major)
}

impl EdgeInputs<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add(
        &self,
        dependencies: &BTreeMap<String, Dependency>,
        field: &str,
        relative: &Path,
        manifest: &Path,
        trace: &mut Trace,
        incomplete: &mut bool,
        edges: &mut BTreeMap<Id, Edge>,
        aliases: &mut BTreeMap<String, Id>,
        ceilings: &mut BTreeMap<String, u32>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (name, dependency) in dependencies {
            let (dependency, from) = match dependency {
                Dependency::Inherited => match self.inherited.and_then(|rows| rows.get(name)) {
                    Some(dep) => (dep, Path::new("")),
                    None if self.tolerant => {
                        *incomplete = true;
                        continue;
                    }
                    None => {
                        return Err(format!(
                            "{}: {field}.{name}: the workspace declares no {name}",
                            manifest.display()
                        )
                        .into());
                    }
                },
                other => (other, relative),
            };
            let (expected, edge) = match dependency {
                Dependency::Inherited => unreachable!(),
                Dependency::Toolchain(id) if self.tolerant && is_removed_toolchain(id) => {
                    *incomplete = true;
                    continue;
                }
                Dependency::Toolchain(id) if is_removed_toolchain(id) => {
                    return Err(format!(
                        "{}: {field}.{name}: {id} is not supplied by this toolchain",
                        manifest.display()
                    )
                    .into());
                }
                Dependency::Toolchain(id) => (id, Edge::Toolchain),
                Dependency::Member(id, path, ceiling) => {
                    ceilings.insert(name.clone(), *ceiling);
                    let found = if Path::new(path).is_absolute() {
                        None
                    } else {
                        let path = from.join(path);
                        walk(self.root, &path).ok().and_then(|entry| {
                            let relative = entry.path.clone();
                            let id = identity(&entry.directory().ok()?).ok()?;
                            trace.directory(self.root_id, &path, &relative, id);
                            self.opened.get(&id)
                        })
                    };
                    let found = found.ok_or_else(|| {
                        format!(
                            "{}: {field}.{name}: {path} is not a member of the workspace at {}",
                            manifest.display(),
                            self.root_manifest.display()
                        )
                    })?;
                    if id != found {
                        return Err(format!(
                            "{}: {field}.{name}: {path} is {found}, not {id}",
                            manifest.display()
                        )
                        .into());
                    }
                    (id, Edge::Member)
                }
                Dependency::Published(id, root, source, ceiling) => {
                    ceilings.insert(name.clone(), *ceiling);
                    let source = match source {
                        Some(SourceLocation::Archive(path)) => {
                            let path = archive_path(from, path).ok_or_else(|| format!(
                                "{}: {field}.{name}: archive {path:?} is not inside the workspace root. \
                                 To distribute the archive with the workspace, use a relative path inside the workspace root. \
                                 Otherwise, remove the invalid binding and run `hirsel add <external.hpkg> --as {name} --root {root}` from the owning package. \
                                 Preserve the approved authority ceiling with `--allow` and make the package store available on build hosts.",
                                manifest.display()
                            ))?;
                            Some(SourceLocation::Archive(path))
                        }
                        other => other.clone(),
                    };
                    (id, Edge::Published(*root, source))
                }
            };
            if edges
                .insert(expected.clone(), edge.clone())
                .is_some_and(|earlier| earlier != edge)
            {
                return Err(format!(
                    "{}: {field}.{name}: bindings of {expected} differ",
                    manifest.display()
                )
                .into());
            }
            aliases.insert(name.clone(), expected.clone());
        }
        Ok(())
    }
}

impl Workspace {
    pub fn include_test_dependencies(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if !self.test_bindings.is_empty() || !self.declares_test_dependencies() {
            return Ok(());
        }
        let mut tests = BTreeMap::new();
        let opened = self
            .members
            .iter()
            .filter_map(|(id, member)| member.directory_id.map(|dir| (dir, id.clone())))
            .collect();
        let manifest = self.directory.join(MANIFEST);
        let inputs = EdgeInputs {
            root: &self.root,
            root_id: identity(&self.root)?,
            root_manifest: &manifest,
            opened: &opened,
            inherited: Some(&self.workspace_dependencies),
            tolerant: false,
        };
        let mut trace = Trace::default();
        for (id, member) in &mut self.members {
            if member.package.test_dependencies.is_empty() {
                continue;
            }
            let mut bindings = TestBindings::default();
            inputs.add(
                &member.package.test_dependencies,
                "tests.dependencies",
                &member.directory,
                &member.manifest_path,
                &mut trace,
                &mut self.incomplete,
                &mut member.edges,
                &mut bindings.aliases,
                &mut bindings.ceilings,
            )?;
            tests.insert(id.clone(), bindings);
        }
        let edges = self
            .members
            .iter()
            .map(|(id, member)| (id.clone(), member.edges.clone()))
            .collect();
        cycles(&edges)?;
        self.test_bindings = tests;
        Ok(())
    }

    pub fn includes_test_dependencies(&self) -> bool {
        !self.test_bindings.is_empty()
    }

    pub fn declares_test_dependencies(&self) -> bool {
        self.members
            .values()
            .any(|member| !member.package.test_dependencies.is_empty())
    }
}
