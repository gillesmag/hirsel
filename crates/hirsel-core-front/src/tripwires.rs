//! Tripwire sites, read off checked source (`docs/laws.md`, "Tripwire reach").
//!
//! This is the one enumerator of a definition's tripwires. The law report's
//! inventory and the reach hook ([`hirsel_core_ir::law::reach`]) both take
//! their sites from it, so a site has one number, and a function no test
//! lowers still has its sites.
use crate::{Def, Program};
use hirsel_core_ir::law::{Tripwire, TripwireSite, Tripwires};
use hirsel_core_resolve::Target;
use hirsel_core_syntax::NodeKind;

impl Program<'_> {
    /// The tripwires in the body of function `f`, in source order. An `assert`
    /// site is a call whose callee names core's `assert`: the resolved identity
    /// that lowering dispatches on, so a local that shadows the name is not one,
    /// and `assert` named as a function value is not a call of it. A loop site
    /// is the `limit` bound of a limited `loop` or `while` (LANG-16), the node
    /// lowering anchors the loop's entry test at; `forever` is not one.
    pub fn tripwire_sites(&self, f: usize) -> Vec<TripwireSite> {
        let function = &self.fns[f];
        let Some(body) = function.body else {
            return Vec::new();
        };
        let tree = self.item(function.at).tree;
        let mut sites = Vec::new();
        let mut pending = vec![body];
        while let Some(node) = pending.pop() {
            let children = tree.children(node);
            pending.extend(children.iter().copied());
            if tree.node(node).kind == NodeKind::LoopLimit {
                let span = tree.node(node).origin.span;
                sites.push(TripwireSite {
                    kind: Tripwire::Loop,
                    start: span.start,
                    end: span.end,
                });
                continue;
            }
            if tree.node(node).kind != NodeKind::Call {
                continue;
            }
            let Some(&callee) = children.first() else {
                continue;
            };
            if tree.node(callee).kind != NodeKind::Path {
                continue;
            }
            let Some(resolved) = self.resolved(function.at, callee) else {
                continue;
            };
            if resolved.projections.start != resolved.projections.end {
                continue;
            }
            let Target::Definition(id) = resolved.target else {
                continue;
            };
            if let Some(Def::Fn(callee)) = self.by_definition[id.0 as usize]
                && self.fns[callee as usize].path.is_core("core.assert")
            {
                let span = tree.node(node).origin.span;
                sites.push(TripwireSite {
                    kind: Tripwire::Assert,
                    start: span.start,
                    end: span.end,
                });
            }
        }
        sites.sort_by_key(|site| site.start);
        sites
    }

    /// The tripwires of every function this program defines, lowered or not.
    pub fn tripwires(&self) -> Tripwires {
        let mut all = Tripwires::default();
        for f in self.fns.base_len()..self.fns.len() {
            all.define(self.fns[f].path.clone(), self.tripwire_sites(f));
        }
        all
    }
}
