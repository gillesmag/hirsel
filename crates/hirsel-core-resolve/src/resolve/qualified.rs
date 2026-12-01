use super::*;

impl Resolver<'_, '_> {
    /// A generated package qualifier names the package by identity. Only the
    /// qualified lookup uses that package's scope. Source names copied into
    /// the same generated item still resolve in the declaring module.
    pub(super) fn qualified_head(
        &mut self,
        n: NodeId,
        name: Symbol,
    ) -> (PackageKey, Option<Target>) {
        if let Some((package, version)) = self
            .index
            .symbols
            .text(name)
            .strip_prefix("pkg$")
            .and_then(|s| s.split_once('$'))
            && let Some(key) = self
                .index
                .symbols
                .find(package)
                .zip(self.index.symbols.find(version))
                .and_then(|(p, v)| self.index.package(p, v))
        {
            let root = self.index.packages[key.0 as usize].root;
            return (key, Some(Target::Module(root)));
        }
        let target = self
            .head_lookup(n, name)
            .or_else(|| self.module_lookup(n, self.module, name, Namespace::Value, false));
        (self.package, target)
    }

    pub(super) fn head_lookup(&mut self, n: NodeId, name: Symbol) -> Option<Target> {
        // The first lookup records the dependency. Its stamp also marks the
        // result for the rest of the item, whose package and index are fixed.
        let symbol = name.0 as usize;
        if self.scratch.recorded[symbol][MODULE_HEAD_COLUMN] == self.scratch.seen.generation {
            return self.scratch.module_heads[symbol].map(Target::Module);
        }
        let m = self.index.module_head_from(self.package, name);
        self.scratch.module_heads[symbol] = m;
        self.record(
            n,
            Namespace::Value,
            LookupScope::Modules(self.package),
            name,
            false,
            m.map_or(LookupResult::Missing, |m| {
                LookupResult::Found(Target::Module(m))
            }),
        );
        m.map(Target::Module)
    }
}

impl Resolver<'_, '_> {
    pub(super) fn selected(
        &mut self,
        n: NodeId,
        scope: LookupScope,
        name: Symbol,
        ns: Namespace,
        construct: bool,
        candidate: Option<(DefinitionId, &Definition)>,
    ) -> Option<Target> {
        let Some((id, d)) = candidate else {
            self.record(n, ns, scope, name, construct, LookupResult::Missing);
            return None;
        };
        let result = if !self.index.visible_from(d, self.module)
            && !self.derive_access(id)
            && !self.witness_access(id)
            && !self.type_text_access(id)
        {
            LookupResult::Private(id)
        } else if construct && d.site.module != self.module && d.opaque {
            LookupResult::Opaque(id)
        } else {
            LookupResult::Found(Target::Definition(id))
        };
        if matches!(result, LookupResult::Private(_) | LookupResult::Opaque(_)) {
            let mut refusal = Refusal::new(
                "PROG-2",
                self.site(n),
                format!("`{}` is private or opaque", self.index.definition_path(id)),
            );
            refusal.causal.push(Cause::declared(d.site));
            if matches!(result, LookupResult::Private(_)) {
                refusal = self.private_reference(refusal, d);
            } else {
                refusal = refusal.with_comparison(
                    "opaque type",
                    "transparent type for construction outside its module",
                );
            }
            self.out.diagnostics.push(refusal);
        }
        if d.kind == DefinitionKind::Function
            && self.index.symbols.text(name) == "write"
            && matches!(result, LookupResult::Found(_))
        {
            self.read_format_writers(n, d);
        }
        self.record(n, ns, scope, name, construct, result);
        Some(Target::Definition(id))
    }

    pub(super) fn qualified_member(
        &mut self,
        scope: PackageKey,
        n: NodeId,
        module: ModuleId,
        token: TokenId,
        ns: Namespace,
        construct: bool,
    ) -> Option<Target> {
        let name = self.name(token);
        let mut candidates =
            self.index
                .member_rows_from(self.module, scope, module, name, ns, false);
        let mut first = candidates.next();
        let mut second = candidates.next();
        if first.is_none() && construct {
            let mut cs = self.index.member_rows_from(
                self.module,
                scope,
                module,
                name,
                Namespace::Type,
                true,
            );
            first = cs.next();
            second = cs.next();
        }
        if second.is_some() {
            self.record(
                n,
                ns,
                LookupScope::Module(module),
                name,
                construct,
                LookupResult::Ambiguous,
            );
            let mut d = Refusal::new("LANG-7", self.site(n), "ambiguous module extension member");
            d = d.with_comparison(
                "multiple visible extension members",
                "one unambiguous member",
            );
            d.causal.extend(
                self.index
                    .member_rows_from(self.module, scope, module, name, ns, construct)
                    .map(|(_, d)| Cause {
                        site: d.site,
                        role: CausalRole::ConflictsHere,
                    }),
            );
            self.out.diagnostics.push(d);
            Some(Target::Missing)
        } else {
            self.selected(n, LookupScope::Module(module), name, ns, construct, first)
        }
    }
}

impl Resolver<'_, '_> {
    /// LANG-7 for a binding that has a visible name, naming what it collides
    /// with: a local reads as a typo, a function of the module (perhaps in
    /// another file) as a rename in every caller.
    pub(super) fn shadow_message(&self, name: Symbol, target: Target) -> String {
        let text = self.index.symbols.text(name);
        let collides = match target {
            Target::Definition(id) => {
                let row = self.index.get(id);
                let kind = match row.kind {
                    DefinitionKind::Function => "function",
                    DefinitionKind::Constant => "constant",
                    _ => "definition",
                };
                if row.site.module == self.module {
                    format!("the {kind} `{text}` of this module")
                } else {
                    format!("the prelude {kind} `{text}`")
                }
            }
            Target::Binder(b) if self.out.binders[b as usize].kind == BinderKind::Parameter => {
                format!("the parameter `{text}`")
            }
            _ => format!("the local `{text}` already in scope"),
        };
        format!("`{text}` shadows a visible name: {collides}")
    }
}
