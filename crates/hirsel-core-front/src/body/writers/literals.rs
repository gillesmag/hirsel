use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// `emit(f)` is a nested writer form, not a call with a missing writer operand.
    pub(super) fn emit_callback(&self, a: NodeId) -> Option<(usize, NodeId, NodeId)> {
        if self.kind(a) != NodeKind::Call {
            return None;
        }
        let &[head, callback] = self.kids(a) else {
            return None;
        };
        let f = self.named_callee(head)?;
        self.is_emit(f).then_some((f, head, callback))
    }

    /// The case, fields and operands of the construction literal `a` of decl `d`.
    #[allow(clippy::type_complexity)]
    pub(super) fn literal_parts(
        &mut self,
        a: NodeId,
        d: DeclId,
    ) -> Option<(
        Option<u32>,
        &'c [crate::decls::FieldDecl],
        bool,
        &'c [NodeId],
    )> {
        let p: &'c Program<'a> = self.p;
        let (callee, args): (NodeId, &'c [NodeId]) = match self.kind(a) {
            NodeKind::Call => {
                let c: &'c [NodeId] = self.kids(a);
                (c[0], &c[1..])
            }
            NodeKind::Path => (a, &[]),
            _ => return None,
        };
        if self.kind(callee) != NodeKind::Path {
            return None;
        }
        let decl = &p.decls[d.index()];
        match p.target(self.at, callee)? {
            Target::ContextualConstructor { name, module } => {
                let source = &p.modules[self.at.module as usize];
                let from = source.id;
                let tests = p.index.is_test_source(source.source);
                if module.is_some()
                    && !p
                        .index
                        .constructor_candidates(from, *name, *module, tests)
                        .any(|id| p.by_definition[id.0 as usize] == Some(Def::Type(d)))
                {
                    return None;
                }
                self.out.constructor_types.insert(decl.path.clone());
                let text = p.index.symbols.text(*name);
                match &decl.body {
                    DeclBody::Variant(cs) => {
                        let i = cs.iter().position(|c| c.name == text)?;
                        Some((Some(i as u32), &cs[i].fields, cs[i].labelled, args))
                    }
                    DeclBody::Record(fs) if decl.path.0.name == text => {
                        Some((None, fs, true, args))
                    }
                    _ => None,
                }
            }
            Target::Definition(id) => match (p.by_definition[id.0 as usize].as_ref(), &decl.body) {
                (Some(Def::Type(x)), DeclBody::Record(fs)) if *x == d && !args.is_empty() => {
                    Some((None, fs, true, args))
                }
                _ => None,
            },
            _ => None,
        }
    }
}
