use hirsel_core_ids::published::{Map, Publisher, Table};
use hirsel_core_ids::{DefPath, ItemPath, PackageId};
use hirsel_core_syntax::{Diagnostic, Item, NodeId, NodeKind, Span, Symbol, Symbols};
use std::sync::Arc;
mod packages;
mod visibility;
pub use visibility::Visibility;
macro_rules! ids { ($($name:ident),*) => {$(
    #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize)]
    pub struct $name(pub u32);
)*}; }
ids!(ModuleId, PackageKey, DefinitionId);
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rows {
    pub start: u32,
    pub end: u32,
}
impl Rows {
    pub fn slice<T: Clone>(self, rows: &Table<T>) -> &[T] {
        rows.slice(self.start as usize..self.end as usize)
    }
}
/// A `DefPath` borrowed from its index (`NameIndex::definition_path_ref`):
/// the same fields in the same order, so it serializes to the same bytes.
#[derive(serde::Serialize)]
pub struct DefPathRef<'a> {
    package: PackageRef<'a>,
    modules: Vec<&'a str>,
    name: std::borrow::Cow<'a, str>,
}
#[derive(serde::Serialize)]
struct PackageRef<'a> {
    name: &'a str,
    version: &'a str,
}
/// External discovery input. Strings stop at the compilation's symbol table.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModulePath {
    pub package: PackageId,
    pub modules: Vec<String>,
}
/// One source-file occurrence in this index, including files of the same module.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct SourceId(pub u32);
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Site {
    pub module: ModuleId,
    /// The file the site is in: `item` is that file's item ordinal and `span`
    /// is relative to the item, or to the file when `item` is `u32::MAX`. None
    /// only for a site of a module itself (its name), which is in no file.
    pub source: Option<SourceId>,
    pub item: u32,
    pub span: Span,
}
/// The earlier construct's relation to the primary refusal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CausalRole {
    DeclaredHere,
    ConflictsHere,
    MovedHere,
    ViewedHere,
    LentMutHere,
    ReservedHere,
    OpenedHere,
    DerivedHere,
}
impl CausalRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::DeclaredHere => "declared here",
            Self::ConflictsHere => "conflicts here",
            Self::MovedHere => "moved here",
            Self::ViewedHere => "viewed here",
            Self::LentMutHere => "lent mut here",
            Self::ReservedHere => "reserved here",
            Self::OpenedHere => "opened here",
            Self::DerivedHere => "derived here",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Cause {
    pub site: Site,
    pub role: CausalRole,
}
impl Cause {
    pub fn declared(site: Site) -> Self {
        Self {
            site,
            role: CausalRole::DeclaredHere,
        }
    }
}

/// Evidence owned by the primary item's bytes. These spans share its anchor.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum RefusalDetail {
    DeclaredDefinition(DefPath),
    MissingPattern {
        pattern: String,
        close: Span,
    },
    OpaqueField {
        receiver_type: DefPath,
        receiver: Span,
        member: Span,
    },
    OpaqueMethod {
        receiver_type: DefPath,
        receiver: Span,
        member: Span,
        call: Span,
        arity: usize,
    },
    MethodEdit {
        name: String,
        receiver: Span,
        callee_end: u32,
        call: Span,
        arity: usize,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Refusal {
    pub rule: String,
    pub primary: Site,
    pub causal: Vec<Cause>,
    pub declared: Option<String>,
    pub required: Option<String>,
    pub message: String,
    pub unresolved: Option<Box<UnresolvedName>>,
    pub detail: Option<Box<RefusalDetail>>,
}

/// A failed lookup, expressed in paths and text so it survives index renumbering.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UnresolvedName {
    pub written: String,
    pub span: Span,
    pub scope: NameScope,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum NameScope {
    ModuleMember {
        module: ModulePath,
        namespace: Namespace,
        constructor: bool,
    },
    ModulePrefix {
        module: ModulePath,
        children_of: ModulePath,
        namespace: Namespace,
    },
    Field(DefPath),
    Variant(DefPath),
    UnqualifiedPath {
        modules: Vec<String>,
        namespace: Namespace,
        constructor: bool,
    },
}

impl Refusal {
    pub fn with_unresolved(
        mut self,
        written: impl Into<String>,
        span: Span,
        scope: NameScope,
    ) -> Self {
        self.unresolved = Some(Box::new(UnresolvedName {
            written: written.into(),
            span,
            scope,
        }));
        self
    }
    /// The declared/written fact and the fact required by the cited rule.
    pub fn with_comparison(
        mut self,
        declared: impl Into<String>,
        required: impl Into<String>,
    ) -> Self {
        self.declared = Some(declared.into());
        self.required = Some(required.into());
        self
    }
    pub(crate) fn new(rule: &str, primary: Site, message: impl Into<String>) -> Self {
        Self {
            rule: rule.into(),
            primary,
            causal: vec![],
            declared: None,
            required: None,
            message: message.into(),
            unresolved: None,
            detail: None,
        }
    }
    pub fn syntax(module: ModuleId, source: SourceId, diagnostic: &Diagnostic) -> Self {
        Self {
            rule: diagnostic.rule.clone(),
            primary: Site {
                module,
                source: Some(source),
                item: u32::MAX,
                span: diagnostic.primary,
            },
            causal: diagnostic
                .causal
                .iter()
                .map(|&span| Cause {
                    site: Site {
                        module,
                        source: Some(source),
                        item: u32::MAX,
                        span,
                    },
                    role: CausalRole::OpenedHere,
                })
                .collect(),
            declared: diagnostic.declared.clone(),
            required: diagnostic.required.clone(),
            message: diagnostic.message.clone(),
            unresolved: None,
            detail: None,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DefinitionKind {
    Function,
    Constant,
    Type,
    /// A core type's clone body (MEM-17): named by no path, so it is found by its
    /// item ([`NameIndex::item_definition`]); its name is the type's, and its path
    /// `<module>/<Type>.$clone`.
    Clone,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Definition {
    pub name: Symbol,
    pub kind: DefinitionKind,
    pub visibility: Visibility,
    pub opaque: bool,
    pub site: Site,
    pub fields: Rows,
    pub variants: Rows,
}
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Namespace {
    Type,
    Value,
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Module {
    pub package: PackageKey,
    pub parent: Option<ModuleId>,
    pub name: Symbol,
    pub depth: u32,
    merge: Rows,
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Package {
    pub name: Symbol,
    /// The last `/` component of the name: the name of the package's root
    /// module (packages.md section 1).
    pub short: Symbol,
    pub version: Symbol,
    pub root: ModuleId,
    dependencies: Rows,
    /// The manifest's `toolchain` mark: the installed toolchain supplied this
    /// package. It decides the runner's private launch bindings, never the name.
    pub toolchain: bool,
}
/// One compilation's flat header index. No body or owning path is stored here.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct NameIndex {
    pub symbols: Arc<Symbols>,
    pub modules: Table<Module>,
    pub packages: Table<Package>,
    pub definitions: Table<Definition>,
    members: Map<(ModuleId, Symbol), DefinitionId>,
    /// Clone bodies and assertions by source-file occurrence and item ordinal;
    /// no name finds one.
    occurrences: Map<(SourceId, u32), DefinitionId>,
    sources: u32,
    children: Map<(ModuleId, Symbol), ModuleId>,
    package_ids: Map<(Symbol, Symbol), PackageKey>,
    /// Each dependency row with the alias that names it in the depending package's
    /// source.
    dependencies: Table<(Symbol, PackageKey)>,
    member_names: Table<Symbol>,
    variants: Vec<(Symbol, DefinitionId)>,
    published_variants: Map<Symbol, Vec<DefinitionId>>,
    extensions: Table<ModuleId>,
    prelude: Map<Symbol, DefinitionId>,
    pub core: Option<PackageKey>,
    // Module ordinals beyond the last foreign module are ordinary modules.
    foreign_modules: Vec<Option<crate::Containment>>,
    pub diagnostics: Vec<Refusal>,
}
impl NameIndex {
    pub fn publish(&self, writer: &mut impl Publisher) -> std::io::Result<Self> {
        let mut result = self.clone();
        result.symbols = Arc::new(self.symbols.publish(writer)?);
        result.modules = writer.table(&self.modules)?;
        result.packages = writer.table(&self.packages)?;
        let outward = self.outward();
        result.definitions = writer.outward_table(&self.definitions, &outward)?;
        result.members = writer.outward_map(&self.members, &|d: &DefinitionId| {
            outward.get(d.0 as usize).copied().unwrap_or(false)
        })?;
        result.occurrences = writer.map(&self.occurrences)?;
        result.children = writer.map(&self.children)?;
        result.package_ids = writer.map(&self.package_ids)?;
        result.dependencies = writer.table(&self.dependencies)?;
        result.member_names = writer.table(&self.member_names)?;
        result.extensions = writer.table(&self.extensions)?;
        result.prelude = writer.map(&self.prelude)?;
        let mut variants: std::collections::BTreeMap<Symbol, Vec<DefinitionId>> = self
            .published_variants
            .iter()
            .map(|(&s, v)| (s, v.clone()))
            .collect();
        for &(s, d) in &self.variants {
            variants.entry(s).or_default().push(d);
        }
        result.published_variants = writer.map(&variants.into_iter().collect())?;
        result.variants.clear();
        Ok(result)
    }
    pub fn new(symbols: Arc<Symbols>) -> Self {
        Self {
            symbols,
            modules: Table::default(),
            packages: Table::default(),
            definitions: Table::default(),
            members: Map::default(),
            occurrences: Map::default(),
            sources: 0,
            children: Map::default(),
            package_ids: Map::default(),
            dependencies: Table::default(),
            member_names: Table::default(),
            variants: vec![],
            published_variants: Map::default(),
            extensions: Table::default(),
            prelude: Map::default(),
            core: None,
            foreign_modules: vec![],
            diagnostics: vec![],
        }
    }
    pub fn add_module(&mut self, package: PackageKey, path: &[Symbol]) -> ModuleId {
        let mut parent = self.packages[package.0 as usize].root;
        for &name in path {
            if let Some(id) = self.child(parent, name) {
                parent = id;
                continue;
            }
            let id = ModuleId(self.modules.len() as u32);
            self.modules.push(Module {
                package,
                parent: Some(parent),
                name,
                depth: self.modules[parent.0 as usize].depth + 1,
                merge: Rows::default(),
            });
            self.children.insert((parent, name), id);
            // An overlay can add a module after the root's members are indexed.
            if !self.definitions.is_empty()
                && let Some(package) = self.path_package(parent)
                && let Some(root) = self.root_module(package)
                && let Some(member) = self.definition(root, name)
            {
                self.refuse_root_member(self.get(member).site, name, id);
            }
            if hirsel_core_syntax::keyword_symbol(name) {
                self.diagnostics.push(
                    Refusal::new(
                        "LANG-2",
                        Site {
                            module: id,
                            source: None,
                            item: u32::MAX,
                            span: Span::default(),
                        },
                        "module name is a reserved keyword",
                    )
                    .with_comparison(self.symbols.text(name), "non-keyword module name"),
                );
            }
            parent = id;
        }
        parent
    }
    pub fn child(&self, parent: ModuleId, name: Symbol) -> Option<ModuleId> {
        // A module added by this request has no children in the image.
        let key = (parent, name);
        if (parent.0 as usize) < self.modules.base_len() {
            self.children.get(&key).copied()
        } else {
            self.children.own_get(&key).copied()
        }
    }
    pub fn module_at(&self, package: &PackageId, modules: &[String]) -> Option<ModuleId> {
        let key = self.package(
            self.symbols.find(&package.name)?,
            self.symbols.find(&package.version)?,
        )?;
        let root = self.packages[key.0 as usize].root;
        modules.iter().try_fold(root, |module, name| {
            self.child(module, self.symbols.find(name)?)
        })
    }
    pub fn child_names(&self, module: ModuleId) -> impl Iterator<Item = Symbol> + '_ {
        self.modules
            .iter()
            .filter(move |row| row.parent == Some(module))
            .map(|row| row.name)
    }
    /// The naming scope at a package head, whether found as a dependency or
    /// through its root module. Discovery still uses the physical module paths.
    pub(crate) fn path_package(&self, module: ModuleId) -> Option<Package> {
        let row = &self.modules[module.0 as usize];
        if row.depth > 1 {
            return None;
        }
        let package = self.packages[row.package.0 as usize];
        (module == package.root || row.name == package.short).then_some(package)
    }
    pub(crate) fn root_module(&self, package: Package) -> Option<ModuleId> {
        self.child(package.root, package.short)
    }
    fn refuse_root_member(&mut self, site: Site, name: Symbol, conflict: ModuleId) {
        let mut refusal = Refusal::new(
            "LANG-7",
            site,
            "root module member has the name of a module of its package",
        )
        .with_comparison(
            self.symbols.text(name),
            "a name distinct from the package's modules",
        );
        refusal.causal.push(Cause::declared(Site {
            module: conflict,
            source: None,
            item: u32::MAX,
            span: Span::default(),
        }));
        self.diagnostics.push(refusal);
    }
    #[inline]
    pub fn has_foreign_modules(&self) -> bool {
        !self.foreign_modules.is_empty()
    }
    #[inline]
    pub fn module_is_foreign(&self, module: ModuleId) -> bool {
        self.module_containment(module).is_some()
    }
    pub fn module_containment(&self, module: ModuleId) -> Option<crate::Containment> {
        *self.foreign_modules.get(module.0 as usize)?
    }
    #[inline]
    pub fn definition_is_foreign(&self, id: DefinitionId) -> bool {
        self.has_foreign_modules() && self.module_is_foreign(self.get(id).site.module)
    }
    pub(crate) fn mark_foreign_module(&mut self, module: ModuleId, how: crate::Containment) {
        let id = module.0 as usize;
        if id >= self.foreign_modules.len() {
            self.foreign_modules.resize(id + 1, None);
        }
        self.foreign_modules[id] = Some(how);
    }
    pub fn module_package(&self, module: ModuleId) -> PackageKey {
        self.modules[module.0 as usize].package
    }
    pub fn reachable(&self, from: ModuleId, package: PackageKey) -> bool {
        self.reachable_from(self.module_package(from), package)
    }
    pub(crate) fn reachable_from(&self, own: PackageKey, package: PackageKey) -> bool {
        package == own
            || Some(package) == self.core
            || self.packages[own.0 as usize]
                .dependencies
                .slice(&self.dependencies)
                .iter()
                .any(|&(_, d)| d == package)
    }
    pub fn core_module(&self, name: Symbol) -> Option<ModuleId> {
        self.child(self.packages[self.core?.0 as usize].root, name)
    }
    pub fn module_head(&self, from: ModuleId, name: Symbol) -> Option<ModuleId> {
        self.module_head_from(self.module_package(from), name)
    }
    /// Resolve the module qualifier of a dotted name as written by the caller.
    pub fn qualified_module<'a>(
        &self,
        from: ModuleId,
        segments: impl IntoIterator<Item = &'a str>,
    ) -> Option<ModuleId> {
        let mut segments = segments.into_iter();
        let head = self.symbols.find(segments.next()?)?;
        let mut module = self.module_head(from, head)?;
        if let Some(package) = self.path_package(module)
            && let Some(root) = self.root_module(package)
        {
            module = root;
            if let Some(second) = segments.next() {
                let name = self.symbols.find(second)?;
                if name == package.short {
                    return None;
                }
                module = self
                    .child(package.root, name)
                    .or_else(|| self.child(root, name))?;
            }
        }
        for segment in segments {
            module = self.child(module, self.symbols.find(segment)?)?;
        }
        Some(module)
    }
    pub(crate) fn module_head_from(&self, package: PackageKey, name: Symbol) -> Option<ModuleId> {
        let p = &self.packages[package.0 as usize];
        self.child(p.root, name)
            .or_else(|| {
                p.dependencies
                    .slice(&self.dependencies)
                    .iter()
                    .find_map(|&(alias, d)| {
                        (alias == name).then_some(self.packages[d.0 as usize].root)
                    })
            })
            .or_else(|| self.core_module(name))
    }
    /// Discard source headers while retaining the package and module topology.
    pub fn clear_editor_headers(&mut self) {
        self.definitions = Table::default();
        self.members = Map::default();
        self.occurrences = Map::default();
        self.member_names = Table::default();
        self.prelude = Map::default();
        self.variants.clear();
    }
    pub fn get(&self, id: DefinitionId) -> &Definition {
        &self.definitions[id.0 as usize]
    }
    pub fn definitions(&self) -> impl Iterator<Item = (DefinitionId, &Definition)> {
        self.definitions
            .iter()
            .enumerate()
            .map(|(i, d)| (DefinitionId(i as u32), d))
    }
    pub fn member(
        &self,
        module: ModuleId,
        name: Symbol,
        ns: Namespace,
        constructor: bool,
    ) -> Option<DefinitionId> {
        self.member_row(module, name, ns, constructor)
            .map(|(id, _)| id)
    }
    pub(crate) fn member_row(
        &self,
        module: ModuleId,
        name: Symbol,
        ns: Namespace,
        constructor: bool,
    ) -> Option<(DefinitionId, &Definition)> {
        let id = self.definition(module, name)?;
        let d = self.get(id);
        (match ns {
            Namespace::Type => d.kind == DefinitionKind::Type,
            Namespace::Value => d.kind != DefinitionKind::Type || constructor,
        })
        .then_some((id, d))
    }
    pub fn prelude(&self, name: Symbol, ns: Namespace, constructor: bool) -> Option<DefinitionId> {
        self.prelude_row(name, ns, constructor).map(|(id, _)| id)
    }
    pub(crate) fn prelude_row(
        &self,
        name: Symbol,
        ns: Namespace,
        constructor: bool,
    ) -> Option<(DefinitionId, &Definition)> {
        let id = *self.prelude.get(&name)?;
        let d = self.get(id);
        (match ns {
            Namespace::Type => d.kind == DefinitionKind::Type,
            Namespace::Value => {
                d.kind == DefinitionKind::Function || constructor && d.kind == DefinitionKind::Type
            }
        })
        .then_some((id, d))
    }
    pub fn field_names(&self, d: DefinitionId) -> &[Symbol] {
        self.get(d).fields.slice(&self.member_names)
    }
    pub fn variant_names(&self, d: DefinitionId) -> &[Symbol] {
        self.get(d).variants.slice(&self.member_names)
    }
    pub fn variants(&self, name: Symbol) -> impl Iterator<Item = DefinitionId> + '_ {
        let start = self.variants.partition_point(|&(s, _)| s < name);
        self.published_variants
            .get(&name)
            .into_iter()
            .flatten()
            .copied()
            .chain(
                self.variants[start..]
                    .iter()
                    .take_while(move |&&(s, _)| s == name)
                    .map(|&(_, d)| d),
            )
    }
    pub fn is_prelude(&self, id: DefinitionId) -> bool {
        self.prelude.get(&self.get(id).name) == Some(&id)
    }
    pub fn members_named(
        &self,
        from: ModuleId,
        module: ModuleId,
        name: Symbol,
        ns: Namespace,
        constructor: bool,
    ) -> impl Iterator<Item = DefinitionId> + '_ {
        self.member_rows_from(
            from,
            self.module_package(from),
            module,
            name,
            ns,
            constructor,
        )
        .map(|(id, _)| id)
    }
    pub fn member_names_in(&self, module: ModuleId) -> impl Iterator<Item = Symbol> + '_ {
        let merged_in = &self.modules[module.0 as usize];
        let merge = merged_in.merge.slice(&self.extensions);
        self.definitions.iter().filter_map(move |d| {
            (d.kind != DefinitionKind::Clone
                && !is_assertion(d.kind, d.name)
                && (d.site.module == module || merge.contains(&d.site.module)))
            .then_some(d.name)
        })
    }
    pub(crate) fn member_rows_from(
        &self,
        from: ModuleId,
        own: PackageKey,
        module: ModuleId,
        name: Symbol,
        ns: Namespace,
        constructor: bool,
    ) -> impl Iterator<Item = (DefinitionId, &Definition)> + '_ {
        let module_row = &self.modules[module.0 as usize];
        let merge = module_row.merge;
        let direct = if merge.start == merge.end && self.reachable_from(own, module_row.package) {
            self.member_row(module, name, ns, constructor)
        } else {
            None
        };
        direct
            .into_iter()
            .chain(merge.slice(&self.extensions).iter().filter_map(move |&m| {
                let package = self.modules[m.0 as usize].package;
                if !self.reachable_from(own, package) {
                    return None;
                }
                let (id, d) = self.member_row(m, name, ns, constructor)?;
                (self.visible_from(d, from)
                    || Some(package) == self.core && d.visibility == Visibility::Module)
                    .then_some((id, d))
            }))
    }
    pub fn configure_core(&mut self, package: PackageKey) {
        self.core = Some(package);
        let name = self.symbols.find("core").unwrap();
        if let Some(module) = self.child(self.packages[package.0 as usize].root, name) {
            for (i, d) in self
                .definitions
                .own_iter()
                .enumerate()
                .map(|(i, d)| (self.definitions.base_len() + i, d))
            {
                if d.site.module == module && d.visibility.is_public() {
                    self.prelude.insert(d.name, DefinitionId(i as u32));
                }
            }
        }
        self.variants.sort_unstable_by_key(|&(s, d)| (s, d));
        let mut heads: Vec<_> = self
            .modules
            .own_iter()
            .enumerate()
            .map(|(i, m)| (self.modules.base_len() + i, m))
            .filter(|(_, m)| m.depth == 1)
            .map(|(i, m)| (m.name, ModuleId(i as u32)))
            .collect();
        heads.sort_unstable();
        let core_heads: Vec<_> = heads
            .iter()
            .filter_map(|&(name, _)| self.core_module(name).map(|m| (name, m)))
            .collect();
        for (name, core) in core_heads {
            let merge = self.modules[core.0 as usize].merge;
            if merge.start == merge.end {
                heads.push((name, core));
            } else {
                heads.extend(
                    merge
                        .slice(&self.extensions)
                        .iter()
                        .copied()
                        .map(|m| (name, m)),
                );
            }
        }
        heads.sort_unstable();
        heads.dedup();
        for group in heads.chunk_by(|a, b| a.0 == b.0) {
            if self.core_module(group[0].0).is_none() {
                continue;
            }
            let start = self.extensions.len() as u32;
            self.extensions.extend(group.iter().map(|&(_, m)| m));
            let range = Rows {
                start,
                end: self.extensions.len() as u32,
            };
            for &(_, m) in group {
                self.modules[m.0 as usize].merge = range;
            }
        }
        for definitions in self
            .definitions
            .own_slice()
            .chunk_by(|a, b| a.site.module == b.site.module)
        {
            let m = &self.modules[definitions[0].site.module.0 as usize];
            if m.depth != 1 || m.package == package {
                continue;
            }
            let Some(core) = self.core_module(m.name) else {
                continue;
            };
            for d in definitions {
                if let Some(&old) = self.members.get(&(core, d.name)) {
                    let mut r =
                        Refusal::new("LANG-7", d.site, "extension redeclares a core member");
                    r.causal.push(Cause::declared(self.get(old).site));
                    r = r.with_comparison(
                        self.symbols.text(d.name),
                        "an extension member name absent from the core module",
                    );
                    self.diagnostics.push(r);
                }
            }
        }
    }
    /// Allocate after retained image sources, so new files cannot reuse their identities.
    pub fn add_source(&mut self) -> SourceId {
        let source = SourceId(self.sources);
        self.sources += 1;
        source
    }
    pub fn index_item(&mut self, module: ModuleId, source: SourceId, ordinal: u32, item: Item<'_>) {
        let root = item.tree.node(item.root);
        let kind = match root.kind {
            NodeKind::Function => DefinitionKind::Function,
            NodeKind::Constant => DefinitionKind::Constant,
            NodeKind::TypeDecl | NodeKind::ResourceType | NodeKind::ScopedType => {
                DefinitionKind::Type
            }
            NodeKind::CloneHook => DefinitionKind::Clone,
            _ => return,
        };
        let Some(t) = root.token else { return };
        // An assertion (`const _`, LANG-20) names nothing: like a clone body it is
        // found by its occurrence, and no name conflicts with it.
        let occurrence = kind == DefinitionKind::Clone || is_assertion(kind, item.symbol(t));
        let name = if kind == DefinitionKind::Clone {
            // The type the body copies: the last name of its parameter's type path. A
            // body without one still gets an identity, so the checker refuses it.
            clone_type_name(item).unwrap_or_else(|| item.symbol(t))
        } else {
            item.symbol(t)
        };
        let site = Site {
            module,
            source: Some(source),
            item: ordinal,
            span: item.token_span(t),
        };
        if !occurrence
            && let Some(package) = self.path_package(module)
            && module != package.root
            && let Some(conflict) = self
                .child(package.root, name)
                .or_else(|| self.child(module, name))
        {
            self.refuse_root_member(site, name, conflict);
            return;
        }
        if kind == DefinitionKind::Type && crate::resolve::builtin(name) {
            self.diagnostics.push(
                Refusal::new("LANG-7", site, "builtin type name cannot be redeclared")
                    .with_comparison(self.symbols.text(name), "a fresh type-definition name"),
            );
            return;
        }
        let old = if kind == DefinitionKind::Clone {
            self.occurrences.iter().map(|(_, &d)| d).find(|&d| {
                let d = self.get(d);
                d.kind == DefinitionKind::Clone && d.site.module == module && d.name == name
            })
        } else if occurrence {
            None
        } else {
            self.definition(module, name)
        };
        if let Some(old) = old {
            let mut r = Refusal::new("LANG-7", site, "duplicate definition");
            r.causal.push(Cause::declared(self.get(old).site));
            r = r.with_comparison(
                self.symbols.text(name),
                "one definition of this name in the module namespace",
            );
            self.diagnostics.push(r);
            return;
        }
        let mut d = Definition {
            name,
            kind,
            visibility: Visibility::Module,
            opaque: false,
            site,
            fields: Rows::default(),
            variants: Rows::default(),
        };
        let id = DefinitionId(self.definitions.len() as u32);
        for &child in item.tree.children(item.root) {
            let n = item.tree.node(child);
            match n.kind {
                NodeKind::Public => d.visibility = Visibility::Public,
                NodeKind::PackageVisibility => d.visibility = Visibility::Package,
                NodeKind::Opaque => d.opaque = true,
                NodeKind::Fields | NodeKind::Variants => {
                    let start = self.member_names.len() as u32;
                    for &child in item.tree.children(child) {
                        if matches!(
                            item.tree.node(child).kind,
                            NodeKind::RemovedField | NodeKind::RemovedVariant
                        ) {
                            continue;
                        }
                        if let Some(t) = item.tree.node(child).token {
                            let s = item.symbol(t);
                            self.member_names.push(s);
                            if n.kind == NodeKind::Variants {
                                self.variants.push((s, id));
                            }
                        }
                    }
                    let range = Rows {
                        start,
                        end: self.member_names.len() as u32,
                    };
                    if n.kind == NodeKind::Fields {
                        d.fields = range;
                    } else {
                        d.variants = range;
                    }
                }
                _ => {}
            }
        }
        if occurrence {
            self.occurrences.insert((source, ordinal), id);
        } else {
            self.members.insert((module, name), id);
        }
        self.definitions.push(d);
    }
    /// The definition declared by this source-file occurrence and local ordinal:
    /// by its name, or for a clone body by its occurrence.
    pub fn item_definition(
        &self,
        module: ModuleId,
        source: SourceId,
        ordinal: u32,
        item: Item<'_>,
    ) -> Option<DefinitionId> {
        let root = item.tree.node(item.root);
        let name = item.symbol(root.token?);
        if root.kind == NodeKind::CloneHook
            || (root.kind == NodeKind::Constant && name == hirsel_core_syntax::sym::UNDERSCORE)
        {
            return self.occurrences.get(&(source, ordinal)).copied();
        }
        self.definition(module, name)
    }
    pub fn module_path(&self, module: ModuleId) -> ModulePath {
        let p = self.packages[self.module_package(module).0 as usize];
        ModulePath {
            package: PackageId {
                name: self.symbols.text(p.name).into(),
                version: self.symbols.text(p.version).into(),
            },
            modules: self.module_components(module, str::to_owned),
        }
    }
    pub fn definition_path(&self, id: DefinitionId) -> DefPath {
        let d = self.get(id);
        let m = self.module_path(d.site.module);
        let name = self.symbols.text(d.name);
        DefPath(ItemPath {
            package: m.package,
            modules: m.modules,
            name: self.path_name(id, name).into_owned(),
        })
    }
    /// `definition_path` borrowed from the index, for encoding it without
    /// building the owned path: it serializes as that `DefPath` does.
    pub fn definition_path_ref(&self, id: DefinitionId) -> DefPathRef<'_> {
        let d = self.get(id);
        let p = self.packages[self.module_package(d.site.module).0 as usize];
        let name = self.symbols.text(d.name);
        DefPathRef {
            package: PackageRef {
                name: self.symbols.text(p.name),
                version: self.symbols.text(p.version),
            },
            modules: self.module_components(d.site.module, |name| name),
            name: self.path_name(id, name),
        }
    }
    fn module_components<'a, T>(
        &'a self,
        module: ModuleId,
        convert: impl Fn(&'a str) -> T,
    ) -> Vec<T> {
        let mut modules = vec![];
        let mut row = &self.modules[module.0 as usize];
        while let Some(parent) = row.parent {
            modules.push(convert(self.symbols.text(row.name)));
            row = &self.modules[parent.0 as usize];
        }
        modules.reverse();
        modules
    }
    /// A definition's last path segment: its name, `<Type>.$clone` for a clone
    /// body, and `_$<k>` for its module's assertion `k` in index order.
    fn path_name<'a>(&self, id: DefinitionId, name: &'a str) -> std::borrow::Cow<'a, str> {
        let d = self.get(id);
        if d.kind == DefinitionKind::Clone {
            format!("{name}.$clone").into()
        } else if is_assertion(d.kind, d.name) {
            let k = (0..id.0)
                .map(|i| self.get(DefinitionId(i)))
                .filter(|e| e.site.module == d.site.module && is_assertion(e.kind, e.name))
                .count();
            format!("_${k}").into()
        } else {
            name.into()
        }
    }
    pub fn definition(&self, module: ModuleId, name: Symbol) -> Option<DefinitionId> {
        let key = (module, name);
        if (module.0 as usize) < self.modules.base_len() {
            self.members.get(&key).copied()
        } else {
            self.members.own_get(&key).copied()
        }
    }
}
fn is_assertion(kind: DefinitionKind, name: Symbol) -> bool {
    kind == DefinitionKind::Constant && name == hirsel_core_syntax::sym::UNDERSCORE
}
/// The last name of a clone body's parameter type (`Map` in `x: core.Map[K, V]`).
fn clone_type_name(item: Item<'_>) -> Option<Symbol> {
    let params = item
        .tree
        .children(item.root)
        .iter()
        .find(|&&child| item.tree.node(child).kind == NodeKind::Parameters)?;
    let param = *item.tree.children(*params).first()?;
    let ty = *item.tree.children(param).first()?;
    let path = if item.tree.node(ty).kind == NodeKind::TypePath {
        ty
    } else {
        *item.tree.children(ty).first()?
    };
    path_tokens(item, path).last().map(|t| item.symbol(t))
}
pub(crate) fn path_tokens(
    item: Item<'_>,
    n: NodeId,
) -> impl Iterator<Item = hirsel_core_syntax::TokenId> + Clone + '_ {
    let r = &item.tree.node(n).origin.tokens;
    (r.start..r.end)
        .filter(move |&i| item.tree.tokens[i as usize].kind == hirsel_core_syntax::TokenKind::Ident)
        .map(hirsel_core_syntax::TokenId)
}
