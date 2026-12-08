use super::*;

/// Sites from different alternatives denote one logical binding.
struct PatternBinding {
    name: Symbol,
    mode: NodeKind,
    sites: Vec<NodeId>,
    valid: bool,
}

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn pattern(&mut self, n: NodeId) {
        let node = self.item.tree.node(n);
        if matches!(
            node.kind,
            NodeKind::BindPattern
                | NodeKind::TakePattern
                | NodeKind::TakeMutPattern
                | NodeKind::MutPattern
        ) {
            if self.pattern_binds(n) {
                self.bind(n, node.token.unwrap(), BinderKind::Local);
            }
            return;
        }
        let mut group = Vec::new();
        self.collect_pattern(n, &mut group);
        for binding in group {
            let first = binding.sites[0];
            let id = self.out.binders.len() as u32;
            self.bind(
                first,
                self.item.tree.node(first).token.unwrap(),
                BinderKind::Local,
            );
            if !binding.valid {
                self.install(binding.name, Namespace::Value, id | POISON);
            } else {
                for &node in &binding.sites[1..] {
                    self.out.names.push(ResolvedUse {
                        node,
                        target: Target::Binder(id),
                        projections: Span::default(),
                    });
                }
            }
        }
    }

    fn pattern_binds(&mut self, n: NodeId) -> bool {
        let node = self.item.tree.node(n);
        if node.kind != NodeKind::BindPattern {
            return true;
        }
        let name = self.name(node.token.unwrap());
        if self.has_variant(name) {
            let target = self.constructor(n, name);
            self.out.names.push(ResolvedUse {
                node: n,
                target,
                projections: Span::default(),
            });
            false
        } else {
            self.record(
                n,
                Namespace::Value,
                LookupScope::Variants(self.module),
                name,
                true,
                LookupResult::Missing,
            );
            true
        }
    }

    fn add_pattern_binding(&mut self, group: &mut Vec<PatternBinding>, binding: PatternBinding) {
        if let Some(first) = group.iter_mut().find(|b| b.name == binding.name) {
            let n = binding.sites[0];
            let mut at = self.site(n);
            at.span = self.item.token_span(self.item.tree.node(n).token.unwrap());
            let mut d = Refusal::new("LANG-7", at, "a pattern cannot bind a name twice");
            let first_node = first.sites[0];
            let mut declared = self.site(first_node);
            declared.span = self
                .item
                .token_span(self.item.tree.node(first_node).token.unwrap());
            d.causal.push(Cause::declared(declared));
            self.out.diagnostics.push(d);
            first.valid = false;
        } else {
            group.push(binding);
        }
    }

    fn collect_pattern(&mut self, n: NodeId, group: &mut Vec<PatternBinding>) {
        let node = self.item.tree.node(n);
        match node.kind {
            NodeKind::BindPattern
            | NodeKind::TakePattern
            | NodeKind::TakeMutPattern
            | NodeKind::MutPattern => {
                if self.pattern_binds(n) {
                    self.add_pattern_binding(
                        group,
                        PatternBinding {
                            name: self.name(node.token.unwrap()),
                            mode: node.kind,
                            sites: vec![n],
                            valid: true,
                        },
                    );
                }
            }
            NodeKind::ConstructorPattern => {
                if let Some((&path, fields)) = self.children(n).split_first() {
                    self.use_path::<false, true, false>(path);
                    for &f in fields {
                        self.collect_pattern(f, group);
                    }
                }
            }
            NodeKind::Group | NodeKind::PatternField | NodeKind::TuplePattern => {
                for &c in self.children(n) {
                    self.collect_pattern(c, group);
                }
            }
            NodeKind::OrPattern => {
                let mut common = Vec::new();
                let mut invalid = false;
                for (i, &alt) in self.children(n).iter().enumerate() {
                    let mut arm = Vec::new();
                    self.collect_pattern(alt, &mut arm);
                    if i == 0 {
                        common = arm;
                        continue;
                    }
                    let extra = arm
                        .iter()
                        .find(|b| !common.iter().any(|a| a.name == b.name && a.mode == b.mode));
                    if extra.is_some() || arm.len() != common.len() {
                        let mut site = self.site(alt);
                        if let Some(b) = extra {
                            site.span = self
                                .item
                                .token_span(self.item.tree.node(b.sites[0]).token.unwrap());
                        }
                        self.out.diagnostics.push(Refusal::new(
                            "LANG-17",
                            site,
                            "or-pattern alternatives must bind the same names with the same modes",
                        ));
                        invalid = true;
                    }
                    for b in arm {
                        if let Some(a) = common.iter_mut().find(|a| a.name == b.name) {
                            a.sites.extend(b.sites);
                            a.valid &= b.valid;
                        } else {
                            common.push(b);
                        }
                    }
                }
                for mut b in common {
                    b.valid &= !invalid;
                    self.add_pattern_binding(group, b);
                }
            }
            _ => {}
        }
    }
}
