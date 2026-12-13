use super::*;

impl NameIndex {
    /// Returns `Err(())` when extensions exist and the caller must iterate `member_rows_from`.
    /// Fast single-row lookup when `module` has no merged extensions (`Err(())`
    /// when extensions exist and the caller must iterate `member_rows_from`).
    #[inline]
    pub(crate) fn direct_member_row(
        &self,
        own: PackageKey,
        module: ModuleId,
        name: Symbol,
        ns: Namespace,
        constructor: bool,
        tests: bool,
    ) -> Result<Option<(DefinitionId, &Definition)>, ()> {
        let module_row = &self.modules[module.0 as usize];
        if module_row.merge.start != module_row.merge.end {
            return Err(());
        }
        if !self.scoped_reachable(own, module_row.package, tests) {
            return Ok(None);
        }
        Ok(self.member_row(module, name, ns, constructor))
    }

    pub fn index_item(&mut self, module: ModuleId, source: SourceId, ordinal: u32, item: Item<'_>) {
        let root = item.tree.node(item.root);
        let Some(kind) = DefinitionKind::of_node(root.kind) else {
            return;
        };
        let Some(t) = root.token else { return };
        // Assertions and clone bodies have no user-visible name, so they key by occurrence.
        let occurrence = kind == DefinitionKind::Clone || is_assertion(kind, item.symbol(t));
        let name = if kind == DefinitionKind::Clone {
            // Malformed clone bodies still get an identity so the checker can refuse them.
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
            && self.modules[module.0 as usize].depth == 1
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
        let id = DefinitionId(self.definitions.len() as u32);
        let single_probe_own = !occurrence
            && kind != DefinitionKind::Type
            && (module.0 as usize) >= self.modules.base_len();
        let old = if kind == DefinitionKind::Clone {
            self.occurrences.iter().map(|(_, &d)| d).find(|&d| {
                let d = self.get(d);
                d.kind == DefinitionKind::Clone && d.site.module == module && d.name == name
            })
        } else if occurrence {
            None
        } else if single_probe_own {
            match self.members.entry((module, name)) {
                std::collections::hash_map::Entry::Occupied(o) => Some(*o.get()),
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(id);
                    None
                }
            }
        } else {
            self.definition(module, name)
        };
        if let Some(old) = old {
            let mut r = Refusal::new(
                "LANG-7",
                site,
                format!(
                    "duplicate definition of `{}`: every file of a module shares one namespace",
                    self.symbols.text(name)
                ),
            );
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
        if kind == DefinitionKind::Function {
            for &child in item.tree.children(item.root) {
                match item.tree.node(child).kind {
                    NodeKind::Public => {
                        d.visibility = Visibility::Public;
                        break;
                    }
                    NodeKind::PackageVisibility => {
                        d.visibility = Visibility::Package;
                        break;
                    }
                    NodeKind::Generics | NodeKind::Parameters | NodeKind::Block => break,
                    _ => {}
                }
            }
        } else {
            for &child in item.tree.children(item.root) {
                let n = item.tree.node(child);
                match n.kind {
                    NodeKind::Public => d.visibility = Visibility::Public,
                    NodeKind::PackageVisibility => d.visibility = Visibility::Package,
                    NodeKind::Opaque => d.opaque = true,
                    NodeKind::Bounds if root.kind == NodeKind::BoundAlias => {
                        let bounds = item
                            .tree
                            .children(child)
                            .iter()
                            .filter_map(|&node| item.tree.node(node).token.map(|t| item.symbol(t)))
                            .collect();
                        self.bound_aliases.insert(id, bounds);
                    }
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
        }
        if occurrence {
            self.occurrences.insert((source, ordinal), id);
        } else if !single_probe_own {
            self.members.insert((module, name), id);
        }
        self.definitions.push(d);
    }
}

impl NameIndex {
    pub fn clear_editor_headers(&mut self) {
        self.definitions = Table::default();
        self.members = Map::default();
        self.occurrences = Map::default();
        self.member_names = Table::default();
        self.bound_aliases.clear();
        self.prelude = Map::default();
        self.variants.clear();
    }
}
