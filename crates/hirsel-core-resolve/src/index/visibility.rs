use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Visibility {
    Module,
    Package,
    Public,
}

impl DefinitionKind {
    pub fn of_node(node: NodeKind) -> Option<Self> {
        match node {
            NodeKind::Function => Some(Self::Function),
            NodeKind::Constant => Some(Self::Constant),
            NodeKind::TypeDecl | NodeKind::ResourceType | NodeKind::ScopedType => Some(Self::Type),
            NodeKind::CloneHook => Some(Self::Clone),
            _ => None,
        }
    }
}

impl Visibility {
    pub fn of_item(item: Item<'_>) -> Self {
        item.tree
            .children(item.root)
            .iter()
            .fold(Self::Module, |visibility, &child| {
                match item.tree.node(child).kind {
                    NodeKind::Public => Self::Public,
                    NodeKind::PackageVisibility => Self::Package,
                    _ => visibility,
                }
            })
    }

    pub fn visible_from(self, index: &NameIndex, owner: ModuleId, reader: ModuleId) -> bool {
        match self {
            Self::Module => owner == reader,
            Self::Package => index.module_package(owner) == index.module_package(reader),
            Self::Public => true,
        }
    }

    /// Projecting a field from a value does not name its type. Existing public
    /// functions can return transparent module-private records. The package
    /// boundary still applies to a package-visible record reached through one.
    pub fn fields_visible_from(
        self,
        index: &NameIndex,
        owner: ModuleId,
        reader: ModuleId,
        opaque: bool,
    ) -> bool {
        owner == reader
            || !opaque && (self == Self::Module || self.visible_from(index, owner, reader))
    }

    pub fn is_public(self) -> bool {
        self == Self::Public
    }
}

impl NameIndex {
    pub fn visible_from(&self, definition: &Definition, reader: ModuleId) -> bool {
        definition
            .visibility
            .visible_from(self, definition.site.module, reader)
    }

    pub fn representation_visible_from(&self, definition: &Definition, reader: ModuleId) -> bool {
        self.visible_from(definition, reader)
            && (!definition.opaque || definition.site.module == reader)
    }

    pub fn outward(&self) -> Vec<bool> {
        let child_of = |pkg: &str, ver: &str, module: &str| {
            self.symbols
                .find(pkg)
                .zip(self.symbols.find(ver))
                .and_then(|(n, v)| self.package(n, v))
                .map(|p| self.packages[p.0 as usize].root)
                .zip(self.symbols.find(module))
                .and_then(|(root, m)| self.child(root, m))
        };
        let std_codec = child_of("std", "1", "codec");
        let core_log = child_of("core", "1", "log");
        let core_code = child_of("core", "1", "code");
        self.definitions
            .iter()
            .map(|d| {
                d.visibility.is_public()
                    || (Some(d.site.module) == std_codec
                        && matches!(
                            self.symbols.text(d.name),
                            "storage_make"
                                | "storage_checked"
                                | "invalid_at"
                                | "duplicate_at"
                                | "storage_mode"
                                | "storage_via"
                                | "storage_via_was"
                                | "storage_via_body"
                                | "storage_to"
                                | "storage_field_end"
                        ))
                    || (Some(d.site.module) == core_log && self.symbols.text(d.name) == "samples")
                    || (Some(d.site.module) == core_code
                        && self.symbols.text(d.name) == "type_text")
            })
            .collect()
    }
    /// Cold fallback on a qualified-lookup miss in a published module so a
    /// private or package-visible definition still produces `PROG-2` even when
    /// only outward members are indexed in `slots`.
    #[cold]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn private_member_by_text(
        &self,
        own: PackageKey,
        module: ModuleId,
        name: &str,
        ns: Namespace,
        constructor: bool,
        tests: bool,
    ) -> Option<(DefinitionId, &Definition)> {
        if (module.0 as usize) >= self.modules.base_len() {
            return None;
        }
        let module_row = &self.modules[module.0 as usize];
        if !self.scoped_reachable(own, module_row.package, tests) {
            return None;
        }
        for i in 0..self.definitions.base_len() {
            let d = &self.definitions[i];
            if d.site.module == module
                && match ns {
                    Namespace::Type => d.kind == DefinitionKind::Type,
                    Namespace::Value => d.kind != DefinitionKind::Type || constructor,
                }
                && self.symbols.text(d.name) == name
            {
                return Some((DefinitionId(i as u32), d));
            }
        }
        None
    }
    /// Marks symbols other packages can name (`outward`) and symbols referenced
    /// anywhere in this index (`indexed`), for compact published symbol tables.
    pub(crate) fn outward_symbols(&self, outward: &[bool]) -> (Vec<bool>, Vec<bool>) {
        let n = self.symbols.len();
        let mut out = vec![false; n];
        let mut idx = vec![false; n];
        let mark = |buf: &mut [bool], s: Symbol| {
            if let Some(slot) = buf.get_mut(s.0 as usize) {
                *slot = true;
            }
        };
        for s in 0..128.min(n) {
            out[s] = true;
            idx[s] = true;
        }
        for p in self.packages.iter() {
            for s in [p.name, p.short, p.version] {
                mark(&mut out, s);
                mark(&mut idx, s);
            }
        }
        for m in self.modules.iter() {
            mark(&mut out, m.name);
            mark(&mut idx, m.name);
        }
        for &(alias, _) in self.dependencies.iter() {
            mark(&mut out, alias);
            mark(&mut idx, alias);
        }
        for (&s, _) in self.prelude.iter() {
            mark(&mut out, s);
            mark(&mut idx, s);
        }
        for (i, d) in self.definitions.iter().enumerate() {
            let is_out = outward.get(i).copied().unwrap_or(false);
            if is_out {
                mark(&mut out, d.name);
                mark(&mut idx, d.name);
            }
            if !d.opaque {
                for &s in d.fields.slice(&self.member_names) {
                    mark(&mut idx, s);
                    if is_out {
                        mark(&mut out, s);
                    }
                }
                for &s in d.variants.slice(&self.member_names) {
                    mark(&mut idx, s);
                    if is_out {
                        mark(&mut out, s);
                    }
                }
            }
        }
        for (&(_, s), _) in self.children.iter() {
            mark(&mut idx, s);
        }
        for (&(a, b), _) in self.package_ids.iter() {
            mark(&mut idx, a);
            mark(&mut idx, b);
        }
        for (&s, defs) in self.published_variants.iter() {
            if defs.iter().any(|d| !self.definitions[d.0 as usize].opaque) {
                mark(&mut idx, s);
            }
            if defs.iter().any(|d| {
                outward.get(d.0 as usize).copied().unwrap_or(false)
                    && !self.definitions[d.0 as usize].opaque
            }) {
                mark(&mut out, s);
            }
        }
        for &(s, d) in &self.variants {
            if !self.definitions[d.0 as usize].opaque {
                mark(&mut idx, s);
            }
            if outward.get(d.0 as usize).copied().unwrap_or(false)
                && !self.definitions[d.0 as usize].opaque
            {
                mark(&mut out, s);
            }
        }
        for i in 0..n {
            if idx[i] {
                out[i] = true;
            }
        }
        (out, idx)
    }
    pub fn constructor_candidates(
        &self,
        from: ModuleId,
        name: Symbol,
        qualifier: Option<ModuleId>,
        tests: bool,
    ) -> impl Iterator<Item = DefinitionId> + '_ {
        let own = self.module_package(from);
        let selected =
            qualifier.map(|m| (m, self.modules[m.0 as usize].merge.slice(&self.extensions)));
        let variants = self.variants(name).filter(move |&id| {
            let d = self.get(id);
            if selected.is_some_and(|(module, extensions)| {
                d.site.module != module && !extensions.contains(&d.site.module)
            }) {
                return false;
            }
            self.representation_visible_from(d, from)
                && self.scoped_reachable(own, self.module_package(d.site.module), tests)
        });
        let member = qualifier
            .is_none()
            .then(|| self.member_row(from, name, Namespace::Type, true))
            .flatten();
        let prelude = self
            .prelude_row(name, Namespace::Type, true)
            .filter(|&(id, _)| qualifier.is_none() && member.map(|(local, _)| local) != Some(id));
        let records = member
            .into_iter()
            .chain(prelude)
            .filter(|&(_, d)| d.variants.start == d.variants.end)
            .map(|(id, _)| id);
        variants.chain(records)
    }
}
