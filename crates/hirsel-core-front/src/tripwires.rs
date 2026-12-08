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
        let item = self.item(function.at);
        let tree = item.tree;
        let body_span = tree.node(body).origin.span;
        let start_idx = item.range.nodes.start as usize;
        let end_idx = item.range.nodes.end as usize;
        let mut sites = Vec::new();
        let mut fails = Vec::new();
        let mut uses_ready = false;
        for idx in start_idx..end_idx {
            let node_data = &tree.nodes[idx];
            let kind = node_data.kind;
            if kind != NodeKind::Call && kind != NodeKind::LoopLimit {
                continue;
            }
            let span = node_data.origin.span;
            if span.start < body_span.start || span.end > body_span.end {
                continue;
            }
            if kind == NodeKind::LoopLimit {
                sites.push(TripwireSite {
                    kind: Tripwire::Loop,
                    start: span.start,
                    end: span.end,
                });
                continue;
            }
            let node = hirsel_core_syntax::NodeId(idx as u32);
            let Some(&callee) = tree.children(node).first() else {
                continue;
            };
            let (callee, _) = tree.callee_parts(callee);
            if tree.node(callee).kind != NodeKind::Path {
                continue;
            }
            if !uses_ready {
                self.prepare_item_uses(function.at);
                uses_ready = true;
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
            let flags = self.fn_flags(callee as usize);
            let kind = if flags & crate::FN_CORE_ASSERT != 0 {
                Tripwire::Assert
            } else if flags & crate::FN_CORE_UNWRAP != 0 {
                Tripwire::Unwrap
            } else {
                if flags & crate::FN_CORE_FAIL != 0 {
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
