//! A name index as a package image holds it and as a composed image reads
//! it (PKG §10).
use super::*;

impl NameIndex {
    /// The rows this index appended to its image prefix, as a package image
    /// holds them (PKG §10): the checked package's own. Its extension groups
    /// and the toolchain's prelude are the composing reader's to rebuild.
    pub fn publish_own(&self, writer: &mut impl Publisher) -> std::io::Result<Self> {
        fn rows<T: Clone>(table: &Table<T>) -> Table<T> {
            table.own_slice().to_vec().into()
        }
        fn entries<K: Ord + std::hash::Hash + Clone, V: Clone>(map: &Map<K, V>) -> Map<K, V> {
            map.own_iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        }
        Ok(Self {
            symbols: Arc::new(Symbols::default()),
            modules: writer.table(&rows(&self.modules))?,
            packages: writer.table(&rows(&self.packages))?,
            definitions: writer.table(&rows(&self.definitions))?,
            members: writer.map(&entries(&self.members))?,
            occurrences: writer.map(&entries(&self.occurrences))?,
            sources: self.sources,
            children: writer.map(&entries(&self.children))?,
            package_ids: writer.map(&entries(&self.package_ids))?,
            dependencies: writer.table(&rows(&self.dependencies))?,
            test_aliases: Default::default(),
            test_sources: Default::default(),
            member_names: writer.table(&rows(&self.member_names))?,
            variants: self.variants.clone(),
            published_variants: Map::default(),
            extensions: Table::default(),
            prelude: Map::default(),
            core: None,
            foreign_modules: self
                .foreign_modules
                .get(self.modules.base_len()..)
                .map(<[_]>::to_vec)
                .unwrap_or_default(),
            diagnostics: vec![],
        })
    }
    /// Each ordinal kind's rows here: how many are the image prefix's, and
    /// how many there are. Source files are counted by `source_count`.
    pub fn ordinal_rows(&self) -> [(hirsel_core_ids::relocate::Kind, u32, u32); 5] {
        use hirsel_core_ids::relocate::Kind;
        fn rows<T>(kind: Kind, table: &Table<T>) -> (Kind, u32, u32) {
            (kind, table.base_len() as u32, table.len() as u32)
        }
        [
            rows(Kind::Module, &self.modules),
            rows(Kind::Package, &self.packages),
            rows(Kind::Definition, &self.definitions),
            rows(Kind::MemberName, &self.member_names),
            rows(Kind::Dependency, &self.dependencies),
        ]
    }
    pub fn source_count(&self) -> u32 {
        self.sources
    }
    /// Append a package image's own rows (`publish_own`), read in this index's
    /// numbering. `sources` is how many source files the image added.
    pub fn import(&mut self, image: &NameIndex, sources: u32) {
        let modules = self.modules.len();
        for module in image.modules.iter() {
            self.modules.push(Module {
                merge: Rows::default(),
                ..*module
            });
        }
        self.packages.extend(image.packages.iter().copied());
        self.definitions.extend(image.definitions.iter().copied());
        for (&key, &value) in image.members.iter() {
            self.members.insert(key, value);
        }
        for (&key, &value) in image.occurrences.iter() {
            self.occurrences.insert(key, value);
        }
        for (&key, &value) in image.children.iter() {
            self.children.insert(key, value);
        }
        for (&key, &value) in image.package_ids.iter() {
            self.package_ids.insert(key, value);
        }
        self.dependencies.extend(image.dependencies.iter().copied());
        self.member_names.extend(image.member_names.iter().copied());
        self.variants.extend(image.variants.iter().copied());
        for (module, &containment) in image.foreign_modules.iter().enumerate() {
            if let Some(containment) = containment {
                self.mark_foreign_module(ModuleId((modules + module) as u32), containment);
            }
        }
        self.sources += sources;
    }
    /// Make the imported rows part of the prefix a request appends to: the
    /// composed image's index. Table numbers follow `table` within `namespace`.
    pub fn seal(&mut self, namespace: hirsel_core_ids::ContentHash, table: &mut u32) {
        self.merge_extensions();
        let mut next = || {
            *table += 1;
            *table - 1
        };
        for &(name, definition) in &self.variants {
            if self.published_variants.own_get(&name).is_none() {
                let published = self.published_variants.get(&name).cloned();
                self.published_variants
                    .insert(name, published.unwrap_or_default());
            }
            self.published_variants
                .entry(name)
                .or_default()
                .push(definition);
        }
        self.variants.clear();
        self.modules = self.modules.seal(namespace, next(), false);
        self.packages = self.packages.seal(namespace, next(), false);
        self.definitions = self.definitions.seal(namespace, next(), false);
        self.members = self.members.seal(namespace, next());
        self.occurrences = self.occurrences.seal(namespace, next());
        self.children = self.children.seal(namespace, next());
        self.package_ids = self.package_ids.seal(namespace, next());
        self.dependencies = self.dependencies.seal(namespace, next(), false);
        self.member_names = self.member_names.seal(namespace, next(), false);
        self.published_variants = self.published_variants.seal(namespace, next());
        self.extensions = self.extensions.seal(namespace, next(), false);
        self.prelude = self.prelude.seal(namespace, next());
    }
}
