use super::*;

pub(super) struct Joining {
    node: NodeId,
    ty: Option<TyId>,
    opened: bool,
}

#[derive(PartialEq)]
enum Tail {
    Open,
    Valued,
    Leaves,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn join(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let want = self.arm_join(n, want);
        self.join_arms(n, want).0
    }

    fn arm_join(&mut self, n: NodeId, want: Option<Want>) -> Option<Want> {
        if want.is_some_and(|w| self.fixed_want(w))
            || self.discovery.active.is_some()
            || self.join_tail(n) != Tail::Open
        {
            return want;
        }
        let (((ty, _), opened), clean, _) = self.probe(|probe| probe.join_arms(n, want));
        if clean && opened && ty != ERROR && !has_hole(&self.t, ty) {
            expect(ty)
        } else {
            want
        }
    }

    fn join_arms(&mut self, n: NodeId, want: Option<Want>) -> ((TyId, Option<ValueId>), bool) {
        let outer = self.joining.replace(Joining {
            node: n,
            ty: None,
            opened: false,
        });
        let (t, v) = match self.kind(n) {
            NodeKind::If => self.if_(n, want),
            _ => self.match_(n, want),
        };
        let joined = std::mem::replace(&mut self.joining, outer).expect("this join");
        match joined.ty {
            Some(ty) if joined.opened && self.discovery.active.is_some() => ((ty, v), true),
            _ => ((t, v), false),
        }
    }

    pub(super) fn arm_expr(
        &mut self,
        n: NodeId,
        body: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        let (t, v) = self.result_expr(body, want);
        let open = has_hole(&self.t, t);
        if let Some(j) = self.joining.as_mut().filter(|j| j.node == n)
            && t != ERROR
            && t != NEVER
        {
            match j.ty {
                None => (j.ty, j.opened) = (Some(t), open),
                Some(joined) if j.opened && has_hole(&self.t, joined) => j.ty = Some(t),
                Some(_) => {}
            }
        }
        (t, v)
    }

    pub(super) fn joined(&self, n: NodeId, first: Option<TyId>) -> Option<TyId> {
        match self.joining.as_ref().filter(|j| j.node == n) {
            Some(j) if j.opened => j.ty,
            _ => first,
        }
    }

    fn arms(&self, n: NodeId) -> Vec<NodeId> {
        let c = self.kids(n);
        match self.kind(n) {
            NodeKind::If if c.len() == 3 => vec![c[1], c[2]],
            NodeKind::Match => c[1..]
                .iter()
                .map(|&arm| *self.kids(arm).last().expect("an arm has a body"))
                .collect(),
            _ => vec![],
        }
    }

    pub(super) fn arm_value(&self, mut n: NodeId) -> NodeId {
        loop {
            let c = self.kids(n);
            n = match (self.kind(n), c.last()) {
                (NodeKind::Group, Some(&inner)) => inner,
                (NodeKind::Block, Some(&last))
                    if self.kind(last) == NodeKind::ExpressionStatement =>
                {
                    self.kids(last)[0]
                }
                _ => return n,
            };
        }
    }

    fn join_tail(&mut self, n: NodeId) -> Tail {
        let arms = self.arms(n);
        if arms.is_empty() {
            return Tail::Valued;
        }
        for arm in arms {
            let tail = self.tail(arm);
            if tail != Tail::Leaves {
                return tail;
            }
        }
        Tail::Leaves
    }

    fn tail(&mut self, body: NodeId) -> Tail {
        let n = self.arm_value(body);
        let p: &'c Program<'a> = self.p;
        match self.kind(n) {
            NodeKind::If | NodeKind::Match => self.join_tail(n),
            NodeKind::Return | NodeKind::Break | NodeKind::Continue => Tail::Leaves,
            NodeKind::Path => match p.target(self.at, n) {
                Some(&Target::ContextualConstructor { name, module }) => {
                    self.constructor_tail(name, module, 0)
                }
                _ => Tail::Valued,
            },
            NodeKind::Call => {
                let c = self.kids(n);
                match self.call_target(c[0]) {
                    Some(&Target::ContextualConstructor { name, module }) => {
                        self.constructor_tail(name, module, c.len() - 1)
                    }
                    _ => match self.named_callee(c[0]) {
                        Some(f) => {
                            let g = &p.fns[f];
                            if g.result == NEVER {
                                Tail::Leaves
                            } else if !self.item.tree.callee_parts(c[0]).1.is_empty() {
                                Tail::Valued
                            } else {
                                self.open_tail(&g.generics, g.params.iter().map(|pd| pd.ty))
                            }
                        }
                        None => Tail::Valued,
                    },
                }
            }
            _ => Tail::Valued,
        }
    }

    fn constructor_tail(
        &mut self,
        name: hirsel_core_syntax::Symbol,
        module: Option<ModuleId>,
        arity: usize,
    ) -> Tail {
        let p: &'c Program<'a> = self.p;
        let from = p.modules[self.at.module as usize].id;
        let tests = p
            .index
            .is_test_source(p.modules[self.at.module as usize].source);
        let Ok((d, case)) = p.select_constructor(from, name, module, arity, tests) else {
            return Tail::Valued;
        };
        let decl = &p.decls[d.index()];
        let fields = match (&decl.body, case) {
            (DeclBody::Record(fields), None) => fields,
            (DeclBody::Variant(cases), Some(i)) => &cases[i as usize].fields,
            _ => return Tail::Valued,
        };
        self.open_tail(&decl.generics, fields.iter().map(|f| f.ty))
    }

    pub(super) fn call_result_open(&mut self, operand: NodeId) -> bool {
        let n = self.arm_value(operand);
        if self.kind(n) != NodeKind::Call {
            return false;
        }
        let (head, types) = self.item.tree.callee_parts(self.kids(n)[0]);
        if !types.is_empty() {
            return false;
        }
        let Some(f) = self.named_callee(head) else {
            return false;
        };
        let g = &self.p.fns[f];
        has_param(&self.t, g.result)
            && self.open_tail(&g.generics, g.params.iter().map(|pd| pd.ty)) == Tail::Open
    }

    fn open_tail(
        &mut self,
        generics: &[crate::decls::Generic],
        operands: impl Iterator<Item = TyId>,
    ) -> Tail {
        if generics.is_empty() {
            return Tail::Valued;
        }
        let mut named = vec![None; generics.len()];
        for ty in operands {
            self.unify(ty, ty, &mut named);
        }
        let open = generics
            .iter()
            .zip(&named)
            .any(|(g, named)| named.is_none() && !g.region);
        if open { Tail::Open } else { Tail::Valued }
    }
}
