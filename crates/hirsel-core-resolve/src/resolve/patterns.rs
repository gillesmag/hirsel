use super::*;

/// All occurrences of a single logical binding in a nested pattern.
struct PatternBinding {
    name: Symbol,
    mode: NodeKind,
    sites: Vec<NodeId>,
}

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn pattern(&mut self, n: NodeId) {
        self.resolve_pattern(n, None);
    }

    fn resolve_pattern(&mut self, n: NodeId, mut pending: Option<&mut Vec<PatternBinding>>) {
        let node = self.item.tree.node(n);
        let token = node.token;
        match node.kind {
            NodeKind::BindPattern => {
                let t = token.unwrap();
                let name = self.name(t);
                if self.has_variant(name) {
                    let target = self.constructor(n, name);
                    self.out.names.push(ResolvedUse {
                        node: n,
                        target,
                        projections: Span::default(),
                    });
                } else {
                    self.record(
                        n,
                        Namespace::Value,
                        LookupScope::Variants(self.module),
                        name,
                        true,
                        LookupResult::Missing,
                    );
                    self.pattern_binding(n, t, pending);
                }
            }
            NodeKind::TakePattern | NodeKind::TakeMutPattern | NodeKind::MutPattern => {
                self.pattern_binding(n, token.unwrap(), pending)
            }
            NodeKind::ConstructorPattern => {
                let c = self.children(n);
                if let Some((&path, fields)) = c.split_first() {
                    self.use_path::<false, true, false>(path);
                    for &f in fields {
                        self.resolve_pattern(f, pending.as_deref_mut());
                    }
                }
            }
            NodeKind::OrPattern => {
                let bindings = self.alternatives(n);
                if let Some(pending) = pending {
                    pending.extend(bindings);
                } else {
                    for binding in bindings {
                        let first = binding.sites[0];
                        let before = self.out.binders.len();
                        self.bind(
                            first,
                            self.item.tree.node(first).token.unwrap(),
                            BinderKind::Local,
                        );
                        if self.out.binders.len() != before {
                            for &site in &binding.sites[1..] {
                                self.out.names.push(ResolvedUse {
                                    node: site,
                                    target: Target::Binder(before as u32),
                                    projections: Span::default(),
                                });
                            }
                        }
                    }
                }
            }
            NodeKind::Group | NodeKind::PatternField | NodeKind::TuplePattern => {
                for &c in self.children(n) {
                    self.resolve_pattern(c, pending.as_deref_mut())
                }
            }
            _ => {}
        }
    }

    fn pattern_binding(
        &mut self,
        n: NodeId,
        token: TokenId,
        pending: Option<&mut Vec<PatternBinding>>,
    ) {
        if let Some(pending) = pending {
            pending.push(PatternBinding {
                name: self.name(token),
                mode: self.item.tree.node(n).kind,
                sites: vec![n],
            });
        } else {
            self.bind(n, token, BinderKind::Local);
        }
    }

    fn alternatives(&mut self, n: NodeId) -> Vec<PatternBinding> {
        let mut common = Vec::<PatternBinding>::new();
        let mut invalid = false;
        for (i, &alt) in self.children(n).iter().enumerate() {
            let mut arm = Vec::new();
            self.resolve_pattern(alt, Some(&mut arm));
            if let Some((j, duplicate)) = arm
                .iter()
                .enumerate()
                .find(|(j, b)| arm[..*j].iter().any(|a| a.name == b.name))
            {
                let first = arm[..j].iter().find(|a| a.name == duplicate.name).unwrap();
                let mut d = Refusal::new(
                    "LANG-7",
                    self.site(duplicate.sites[0]),
                    "a pattern cannot bind a name twice",
                );
                d.causal.push(Cause::declared(self.site(first.sites[0])));
                self.out.diagnostics.push(d);
                invalid = true;
            }
            if i == 0 {
                common = arm;
                continue;
            }
            let extra = arm
                .iter()
                .find(|b| !common.iter().any(|a| a.name == b.name && a.mode == b.mode));
            if extra.is_some() || arm.len() != common.len() {
                let site = extra.map_or(alt, |b| b.sites[0]);
                let mut d = Refusal::new(
                    "LANG-17",
                    self.site(site),
                    "or-pattern alternatives must bind the same names with the same modes",
                );
                if extra.is_some() {
                    d.primary.span = self
                        .item
                        .token_span(self.item.tree.node(site).token.unwrap());
                }
                self.out.diagnostics.push(d);
                invalid = true;
            }
            for b in arm {
                if let Some(canonical) = common.iter_mut().find(|a| a.name == b.name) {
                    canonical.sites.extend(b.sites);
                } else {
                    self.refused_bindings.push((b.name, Namespace::Value));
                }
            }
        }
        if invalid {
            self.refused_bindings
                .extend(common.drain(..).map(|b| (b.name, Namespace::Value)));
        }
        common
    }
}
