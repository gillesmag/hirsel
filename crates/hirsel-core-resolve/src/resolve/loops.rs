use super::*;

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    /// Resolved before the loop, outside condition bindings and exit targets.
    pub(super) fn looped(&mut self, kind: NodeKind, c: &[NodeId]) {
        let condition = (kind == NodeKind::While).then_some(c[0]);
        let (&body, bound) = c[usize::from(condition.is_some())..].split_last().unwrap();
        for &b in bound {
            self.visit(b);
        }
        let enter = |r: &mut Self| {
            r.scratch.loops.push(kind);
            r.visit(body);
            r.scratch.loops.pop();
        };
        match condition {
            Some(condition) => self.scope(|r| {
                r.condition(condition);
                enter(r);
            }),
            None => enter(self),
        }
    }
}
