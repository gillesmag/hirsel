use super::*;

impl NameIndex {
    pub fn module_package(&self, module: ModuleId) -> PackageKey {
        self.modules[module.0 as usize].package
    }

    pub fn mark_test_source(&mut self, source: SourceId) {
        self.test_sources.insert(source);
    }

    pub fn is_test_source(&self, source: SourceId) -> bool {
        self.test_sources.contains(&source)
    }

    pub(crate) fn mark_test_aliases<'a>(
        &mut self,
        package: PackageKey,
        names: impl IntoIterator<Item = &'a String>,
    ) {
        self.test_aliases.extend(names.into_iter().map(|name| {
            (
                package,
                self.symbols.find(name).expect("interned test alias"),
            )
        }));
    }

    pub(crate) fn test_alias(&self, package: PackageKey, name: Symbol) -> bool {
        self.test_aliases.contains(&(package, name))
    }

    pub fn dependency_aliases(
        &self,
        from: ModuleId,
        module: ModuleId,
    ) -> impl Iterator<Item = &str> {
        let package = self.module_package(module);
        self.packages[self.module_package(from).0 as usize]
            .dependencies
            .slice(&self.dependencies)
            .iter()
            .filter(move |&&(_, d)| d == package)
            .map(|&(alias, _)| self.symbols.text(alias))
    }
    /// Returns `None` for the reader's own package and core modules.
    pub fn package_head(&self, from: ModuleId, module: ModuleId) -> Option<&str> {
        let package = self.module_package(module);
        if package == self.module_package(from) || Some(package) == self.core {
            return None;
        }
        // A local module shadows a dependency alias of the same name.
        let alias = self.dependency_aliases(from, module).find(|&name| {
            self.symbols
                .find(name)
                .is_some_and(|name| self.is_dependency_alias(from, name))
        });
        Some(alias.unwrap_or_else(|| self.symbols.text(self.packages[package.0 as usize].short)))
    }
    pub fn is_dependency_alias(&self, from: ModuleId, name: Symbol) -> bool {
        let package = self.module_package(from);
        self.child(self.packages[package.0 as usize].root, name)
            .is_none()
            && self.dependency_package(package, name).is_some()
    }

    pub(crate) fn dependency_alias_is_shadowed(&self, package: PackageKey, name: Symbol) -> bool {
        self.child(self.packages[package.0 as usize].root, name)
            .is_some()
            && self.dependency_package(package, name).is_some()
    }

    pub(crate) fn dependency_package(
        &self,
        package: PackageKey,
        name: Symbol,
    ) -> Option<PackageKey> {
        self.packages[package.0 as usize]
            .dependencies
            .slice(&self.dependencies)
            .iter()
            .find_map(|&(alias, dependency)| (alias == name).then_some(dependency))
    }

    pub fn add_package(
        &mut self,
        name: Symbol,
        short: Symbol,
        version: Symbol,
        toolchain: bool,
    ) -> PackageKey {
        if let Some(&p) = self.package_ids.get(&(name, version)) {
            return p;
        }
        let id = PackageKey(self.packages.len() as u32);
        let root = ModuleId(self.modules.len() as u32);
        self.modules.push(Module {
            package: id,
            parent: None,
            name,
            depth: 0,
            merge: Rows::default(),
        });
        self.packages.push(Package {
            name,
            short,
            version,
            root,
            dependencies: Rows::default(),
            toolchain,
            stated_loops: false,
            comptime: Default::default(),
        });
        self.package_ids.insert((name, version), id);
        id
    }
    pub fn package(&self, name: Symbol, version: Symbol) -> Option<PackageKey> {
        self.package_ids.get(&(name, version)).copied()
    }
    pub fn supplied_by_toolchain(&self, package: &hirsel_core_ids::PackageId) -> bool {
        let Some((name, version)) = self
            .symbols
            .find(&package.name)
            .zip(self.symbols.find(&package.version))
        else {
            return false;
        };
        self.package(name, version)
            .is_some_and(|key| self.packages[key.0 as usize].toolchain)
    }
    pub fn stated_loops(&self, module: ModuleId) -> bool {
        self.packages[self.module_package(module).0 as usize].stated_loops
    }
    pub fn set_dependencies(
        &mut self,
        p: PackageKey,
        ds: impl IntoIterator<Item = (Symbol, PackageKey)>,
    ) {
        let start = self.dependencies.len() as u32;
        self.dependencies.extend(ds);
        self.packages[p.0 as usize].dependencies = Rows {
            start,
            end: self.dependencies.len() as u32,
        };
    }
}
