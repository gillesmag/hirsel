use super::*;

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn pattern(&mut self, n: NodeId) {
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
                    self.bind(n, t, BinderKind::Local);
                }
            }
            NodeKind::TakePattern | NodeKind::MutPattern => {
                self.bind(n, token.unwrap(), BinderKind::Local)
            }
            NodeKind::ConstructorPattern => {
                let c = self.children(n);
                if let Some((&path, fields)) = c.split_first() {
                    self.use_path::<false, true, false>(path);
                    for &f in fields {
                        self.pattern(f);
                    }
                }
            }
            NodeKind::OrPattern => {
                let outer = std::mem::replace(&mut self.in_or_pattern, true);
                for &c in self.children(n) {
                    self.pattern(c);
                }
                self.in_or_pattern = outer;
            }
            NodeKind::Group | NodeKind::PatternField | NodeKind::TuplePattern => {
                for &c in self.children(n) {
                    self.pattern(c)
                }
            }
            _ => {}
        }
    }
}
