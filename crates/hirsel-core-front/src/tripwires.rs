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
    fn tripwire_sites(&self, f: usize) -> (Vec<TripwireSite>, Vec<(u32, u32)>) {
        let function = &self.fns[f];
        let Some(body) = function.body else {
            return (Vec::new(), Vec::new());
        };
        self.prepare_item_uses(function.at);
        let tree = self.item(function.at).tree;
        let mut sites = Vec::new();
        let mut fails = Vec::new();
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
            let Some(Def::Fn(callee)) = self.by_definition[id.0 as usize] else {
                continue;
            };
            let path = &self.fns[callee as usize].path;
            let span = tree.node(node).origin.span;
            let kind = if path.is_core("core.assert") {
                Tripwire::Assert
            } else if path.is_core("option.unwrap") || path.is_core("result.unwrap") {
                Tripwire::Unwrap
            } else {
                if path.is_core("core.fail") {
                    fails.push((span.start, span.end));
                }
                continue;
            };
            sites.push(TripwireSite {
                kind,
                start: span.start,
                end: span.end,
            });
        }
        sites.sort_by_key(|site| site.start);
        (sites, fails)
    }

    /// Direct tripwire sites in every checked function, and the explicit
    /// `fail` calls that a source decision may guard.
    pub fn tripwires(
        &self,
        mut fail_calls: impl FnMut(&hirsel_core_ids::DefPath, Vec<(u32, u32)>),
    ) -> Tripwires {
        let mut all = Tripwires::default();
        for f in self.fns.base_len()..self.fns.len() {
            let (sites, calls) = self.tripwire_sites(f);
            let path = &self.fns[f].path;
            all.define(path.clone(), sites);
            if !calls.is_empty() {
                fail_calls(path, calls);
            }
        }
        all
    }
}
