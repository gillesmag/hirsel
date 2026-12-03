//! LANG-16: `loop` and `while` with an optional `limit` or `forever` bound.
use super::*;

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    /// A loop bound is resolved first: it is evaluated once before the loop, outside
    /// the condition's bindings and outside the loop as an exit target.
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
