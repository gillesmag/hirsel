use super::*;

#[derive(Clone, Copy)]
pub(super) struct Path1Entry {
    pub(super) generation: u32,
    pub(super) scope: u32,
    pub(super) name: Symbol,
    pub(super) flags: u8,
    pub(super) target: Target,
}
impl Default for Path1Entry {
    fn default() -> Self {
        Self {
            generation: 0,
            scope: 0,
            name: sym::NONE,
            flags: 0,
            target: Target::Missing,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Path2Entry {
    pub(super) generation: u32,
    pub(super) scope: u32,
    pub(super) head: Symbol,
    pub(super) tail: Symbol,
    pub(super) flags: u8,
    pub(super) target: Target,
    pub(super) projected: bool,
}
impl Default for Path2Entry {
    fn default() -> Self {
        Self {
            generation: 0,
            scope: 0,
            head: sym::NONE,
            tail: sym::NONE,
            flags: 0,
            target: Target::Missing,
            projected: false,
        }
    }
}

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn use_two_segment<
        const TYPE_CONTEXT: bool,
        const CONSTRUCT: bool,
        const CALLEE: bool,
    >(
        &mut self,
        n: NodeId,
        tok_start: u32,
        tok_end: u32,
        flags: u8,
        generation: u32,
    ) {
        let head_token = TokenId(tok_start);
        let tail_token = TokenId(tok_start + 2);
        let head = self.name(head_token);
        let tail = self.name(tail_token);
        if !RECORD_LOCAL
            && !TYPE_CONTEXT
            && let Some(target) = self.local_target(n, head, Namespace::Value)
        {
            let projections = if matches!(target, Target::Binder(_)) {
                Span {
                    start: tail_token.0,
                    end: tok_end,
                }
            } else {
                Span::default()
            };
            self.out.names.push(ResolvedUse {
                node: n,
                target,
                projections,
            });
            return;
        }
        let slot = ((head.0.wrapping_mul(31) ^ tail.0) as usize) & 127;
        let cached = self.scratch.paths2[slot];
        if cached.generation == generation
            && (!RECORD_LOCAL || cached.scope == self.scope_id)
            && cached.head == head
            && cached.tail == tail
            && cached.flags == flags
        {
            let projections = if cached.projected {
                Span {
                    start: tail_token.0,
                    end: tok_end,
                }
            } else {
                Span::default()
            };
            self.out.names.push(ResolvedUse {
                node: n,
                target: cached.target,
                projections,
            });
            return;
        }
        let before = self.out.diagnostics.len();
        let mut projections = Span::default();
        let target = if RECORD_LOCAL
            && !TYPE_CONTEXT
            && let Some(target) = self.local_target(n, head, Namespace::Value)
        {
            if matches!(target, Target::Binder(_)) {
                projections = Span {
                    start: tail_token.0,
                    end: tok_end,
                };
            }
            target
        } else {
            let (scope, first) = self.qualified_head(n, head, TYPE_CONTEXT);
            match first {
                Some(Target::Module(module)) => {
                    self.module_path_two::<TYPE_CONTEXT, CONSTRUCT>(scope, n, module, tail_token)
                }
                Some(Target::Definition(id))
                    if self.index.get(id).kind == DefinitionKind::Function =>
                {
                    self.function_head(n, head_token, id)
                }
                Some(t) => {
                    projections = Span {
                        start: tail_token.0,
                        end: tok_end,
                    };
                    t
                }
                None if self.lost => Target::Missing,
                None => {
                    let ns = if TYPE_CONTEXT {
                        Namespace::Type
                    } else {
                        Namespace::Value
                    };
                    let own = self.index.packages[self.package.0 as usize].short;
                    let head_text = self.index.symbols.text(head);
                    let message = if own == head {
                        let bare = self.index.symbols.text(tail);
                        format!("`{head_text}` is this package; name its module bare: `{bare}`")
                    } else {
                        format!("`{head_text}` is not a local, module, package or constant")
                    };
                    let mut diagnostic = Refusal::new("LANG-7", self.site(n), message);
                    if own != head {
                        diagnostic = diagnostic.with_unresolved(
                            self.index.symbols.text(tail),
                            self.item.token_span(tail_token),
                            NameScope::UnqualifiedPath {
                                modules: vec![head_text.to_owned()],
                                namespace: ns,
                                constructor: CONSTRUCT,
                            },
                        );
                    }
                    diagnostic.primary.span = self.item.token_span(head_token);
                    self.out.diagnostics.push(diagnostic);
                    Target::Missing
                }
            }
        };
        let target = self.foreign_use(n, tail_token, target, CALLEE);
        if !self.lost && self.out.diagnostics.len() == before && target != Target::Missing {
            self.scratch.paths2[slot] = Path2Entry {
                generation,
                scope: self.scope_id,
                head,
                tail,
                flags,
                target,
                projected: projections.start != projections.end,
            };
        }
        self.out.names.push(ResolvedUse {
            node: n,
            target,
            projections,
        });
    }

    pub(super) fn missing(&mut self, n: NodeId) -> Target {
        self.missing_name(n, None)
    }
    pub(super) fn missing_name(
        &mut self,
        n: NodeId,
        lookup: Option<(TokenId, NameScope)>,
    ) -> Target {
        let path = path_tokens(self.item, n)
            .map(|t| self.index.symbols.text(self.name(t)))
            .collect::<Vec<_>>()
            .join(".");
        let mut refusal = Refusal::new(
            "LANG-7",
            self.site(n),
            format!("name `{path}` was not found"),
        );
        let root = self.item.root;
        if self.item.tree.node(root).kind == NodeKind::TypeDecl
            && self.item.tree.node(n).kind == NodeKind::TypePath
            && self.children(root).contains(&n)
            && path_tokens(self.item, n).count() == 1
        {
            refusal.message.push_str(&format!(
                ". If you meant a single variant, write `{path}()`."
            ));
        }
        if let Some((token, scope)) = lookup {
            if matches!(
                scope,
                NameScope::ModuleMember { .. } | NameScope::ModulePrefix { .. }
            ) && let Some(head) = path_tokens(self.item, n).next()
                && self
                    .index
                    .dependency_alias_is_shadowed(self.package, self.name(head))
            {
                let name = self.index.symbols.text(self.name(head));
                refusal.primary.span = self.item.token_span(head);
                refusal.message.push_str(&format!(
                    ". Local module `{name}` shadows the dependency alias of the same name. Use a different alias to reach the dependency."
                ));
            }
            refusal = refusal.with_unresolved(
                self.index.symbols.text(self.name(token)),
                self.item.token_span(token),
                scope,
            );
        }
        self.out.diagnostics.push(refusal);
        Target::Missing
    }
    pub(super) fn function_head(&mut self, n: NodeId, token: TokenId, id: DefinitionId) -> Target {
        if self.foreign_use(n, token, Target::Definition(id), false) == Target::Missing {
            return Target::Missing;
        }
        let mut diagnostic = Refusal::new(
            "LANG-7",
            self.site(n),
            "a function cannot be the head of a dotted path",
        );
        diagnostic.primary.span = self.item.token_span(token);
        diagnostic
            .causal
            .push(Cause::declared(self.index.get(id).site));
        diagnostic = diagnostic.with_comparison(
            "function",
            "local, module, package or constant as a dotted-path head",
        );
        self.out.diagnostics.push(diagnostic);
        Target::Missing
    }

    /// A generated package qualifier names the package by identity. Only the
    /// qualified lookup uses that package's scope. Source names copied into
    /// the same generated item still resolve in the declaring module.
    pub(super) fn qualified_head(
        &mut self,
        n: NodeId,
        name: Symbol,
        type_context: bool,
    ) -> (PackageKey, Option<Target>) {
        if self.index.symbols.has_own_pkg_qualifier()
            && let Some((package, version)) = self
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
        let target = self.head_lookup(n, name).or_else(|| {
            (!type_context)
                .then(|| self.module_lookup(n, self.module, name, Namespace::Value, false))
                .flatten()
        });
        if target.is_none()
            && !self.index.is_test_source(self.source)
            && self.index.test_alias(self.package, name)
        {
            self.out.diagnostics.push(Refusal::new(
                "LANG-7",
                self.site(n),
                format!("dependency `{}` is test-only; `tests.dependencies` names are available only in `tests.sources`", self.index.symbols.text(name)),
            ));
            return (self.package, Some(Target::Missing));
        }
        (self.package, target)
    }

    pub(super) fn head_lookup(&mut self, n: NodeId, name: Symbol) -> Option<Target> {
        // The first lookup records the dependency. Its stamp also marks the
        // result for the rest of the item, whose package and index are fixed.
        let symbol = name.0 as usize;
        if self.scratch.recorded[symbol][MODULE_HEAD_COLUMN] == self.scratch.seen.generation {
            return self.scratch.module_heads[symbol].map(Target::Module);
        }
        let m = self.index.scoped_module_head(
            self.package,
            name,
            self.index.is_test_source(self.source),
        );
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

    pub(super) fn module_path_two<const TYPE_CONTEXT: bool, const CONSTRUCT: bool>(
        &mut self,
        scope_package: PackageKey,
        n: NodeId,
        mut module: ModuleId,
        last: TokenId,
    ) -> Target {
        if let Some(p) = self.index.path_package(module)
            && let Some(root) = self.index.root_module(p)
        {
            if self.name(last) == p.short {
                let mut site = self.site(n);
                site.span = self.item.token_span(last);
                self.out.diagnostics.push(Refusal::new(
                    "LANG-7",
                    site,
                    format!("name `{}` was not found", self.index.symbols.text(p.short)),
                ));
                return Target::Missing;
            }
            module = root;
        }
        let ns = if TYPE_CONTEXT {
            Namespace::Type
        } else {
            Namespace::Value
        };
        self.qualified_member(scope_package, n, module, last, ns, CONSTRUCT)
            .or_else(|| {
                if TYPE_CONTEXT {
                    None
                } else {
                    self.qualified_variant(n, module, last)
                }
            })
            .unwrap_or_else(|| {
                self.missing_name(
                    n,
                    Some((
                        last,
                        NameScope::ModuleMember {
                            module: self.index.module_path(module),
                            namespace: ns,
                            constructor: CONSTRUCT,
                        },
                    )),
                )
            })
    }

    pub(super) fn module_path<const TYPE_CONTEXT: bool, const CONSTRUCT: bool>(
        &mut self,
        scope_package: PackageKey,
        n: NodeId,
        mut module: ModuleId,
        mut tail: impl Iterator<Item = TokenId> + Clone,
        last: TokenId,
        projections: &mut Span,
    ) -> Target {
        let mut package_root = None;
        if let Some(p) = self.index.path_package(module)
            && let Some(root) = self.index.root_module(p)
        {
            let second = tail.clone().next().unwrap();
            if self.name(second) == p.short {
                let mut site = self.site(n);
                site.span = self.item.token_span(second);
                self.out.diagnostics.push(Refusal::new(
                    "LANG-7",
                    site,
                    format!("name `{}` was not found", self.index.symbols.text(p.short)),
                ));
                return Target::Missing;
            }
            module = root;
            package_root = Some(p.root);
        }
        while let Some(t) = tail.next() {
            if t == last {
                break;
            }
            let symbol = self.name(t);
            let (scope, child) = if let Some(root) = package_root.take() {
                (
                    root,
                    self.index
                        .child(root, symbol)
                        .or_else(|| self.index.child(module, symbol)),
                )
            } else {
                (module, self.index.child(module, symbol))
            };
            self.record(
                n,
                Namespace::Value,
                LookupScope::Children(scope),
                symbol,
                false,
                child.map_or(LookupResult::Missing, |m| {
                    LookupResult::Found(Target::Module(m))
                }),
            );
            if let Some(child) = child {
                module = child;
                continue;
            }
            if TYPE_CONTEXT {
                return self.missing_name(
                    n,
                    Some((
                        t,
                        NameScope::ModulePrefix {
                            module: self.index.module_path(module),
                            children_of: self.index.module_path(scope),
                            namespace: Namespace::Type,
                        },
                    )),
                );
            }
            let value = self
                .qualified_member(scope_package, n, module, t, Namespace::Value, false)
                .unwrap_or_else(|| {
                    self.missing_name(
                        n,
                        Some((
                            t,
                            NameScope::ModulePrefix {
                                module: self.index.module_path(module),
                                children_of: self.index.module_path(scope),
                                namespace: Namespace::Value,
                            },
                        )),
                    )
                });
            if let Target::Definition(id) = value {
                match self.index.get(id).kind {
                    DefinitionKind::Function => return self.function_head(n, t, id),
                    DefinitionKind::Constant => {
                        *projections = Span {
                            start: tail.next().unwrap().0,
                            end: self.item.tree.node(n).origin.tokens.end,
                        };
                    }
                    _ => {}
                }
            }
            return value;
        }
        let ns = if TYPE_CONTEXT {
            Namespace::Type
        } else {
            Namespace::Value
        };
        self.qualified_member(scope_package, n, module, last, ns, CONSTRUCT)
            .or_else(|| {
                if TYPE_CONTEXT {
                    None
                } else {
                    self.qualified_variant(n, module, last)
                }
            })
            .unwrap_or_else(|| {
                self.missing_name(
                    n,
                    Some((
                        last,
                        NameScope::ModuleMember {
                            module: self.index.module_path(module),
                            namespace: ns,
                            constructor: CONSTRUCT,
                        },
                    )),
                )
            })
    }
}

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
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
            && Some(name) == self.write_sym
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
        let tests = self.index.is_test_source(self.source);
        if let Ok(mut first) = self
            .index
            .direct_member_row(scope, module, name, ns, false, tests)
        {
            if first.is_none() && construct {
                first = self
                    .index
                    .direct_member_row(scope, module, name, Namespace::Type, true, tests)
                    .unwrap_or(None);
            }
            if first.is_none() {
                first = self.index.private_member_by_text(
                    scope,
                    module,
                    self.index.symbols.text(name),
                    ns,
                    construct,
                    tests,
                );
            }
            return self.selected(n, LookupScope::Module(module), name, ns, construct, first);
        }
        let mut candidates =
            self.index
                .member_rows_from(self.module, scope, module, name, ns, false, tests);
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
                tests,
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
                    .member_rows_from(self.module, scope, module, name, ns, construct, tests)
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

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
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
