//! LANG-16 loop limits: `loop limit n`, `while c limit n` and `forever`.
use super::*;

/// A limited loop's evaluated limit and its body-entry counter.
#[derive(Clone, Copy)]
pub(in crate::body) struct LoopLimit {
    site: NodeId,
    limit: ValueId,
    count: AddressId,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// Loop `n`'s body, and its `limit` evaluated once before the first condition test.
    /// `forever` and no bound evaluate nothing; no bound is refused in a package
    /// whose manifest sets `stated_loops`.
    pub(in crate::body) fn bounded(
        &mut self,
        n: NodeId,
        kids: &[NodeId],
    ) -> (NodeId, Option<LoopLimit>) {
        match *kids {
            [bound, body] if self.kind(bound) == NodeKind::LoopLimit => {
                (body, self.loop_limit(bound))
            }
            [_, _] => (kids[1], None),
            _ => {
                self.stated(n);
                (kids[0], None)
            }
        }
    }

    /// A bare `loop` or `while` in a package that states its loops is refused at
    /// its keyword.
    fn stated(&mut self, n: NodeId) {
        let module = self.p.modules[self.at.module as usize].id;
        if !self.p.index.stated_loops(module) {
            return;
        }
        let word = if self.kind(n) == NodeKind::Loop {
            "loop"
        } else {
            "while"
        };
        let start = self.span(n).start;
        self.refuse_at(
            "LANG-16",
            Span {
                start,
                end: start + word.len() as u32,
            },
            format!(
                "this package sets `stated_loops`, so this `{word}` states `limit n` or `forever`"
            ),
        );
    }

    /// A loop body is checked against unit (LANG-15, LANG-11). A limited loop counts
    /// the entry first; the body's first expression could fail at the same point.
    pub(in crate::body) fn loop_body(&mut self, body: NodeId, limit: Option<LoopLimit>) {
        self.limit_entry(limit);
        let _ = self.expr(body, expect(UNIT));
    }

    /// Evaluate a `limit` once; its temporaries end there.
    fn loop_limit(&mut self, site: NodeId) -> Option<LoopLimit> {
        let e = self.kids(site)[0];
        let freezes = self.freezes.len();
        let owners = self.owner_mark();
        let u64t = scalar(Scalar::U64);
        let (_, limit) = self.expr(e, expect(u64t));
        self.unfreeze(freezes, |h| (h != Hold::View(Extent::Temp)).then_some(h));
        self.end_owners(owners, None, true, e);
        let limit = limit.filter(|_| self.live())?;
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, site)?;
        let count = self.slot(u64t, Some(zero), site)?;
        Some(LoopLimit { site, limit, count })
    }

    /// One body entry: when the count has reached the limit the body does not
    /// run and the loop fails with `Fail("loop limit")` at its `limit`. The
    /// entry test is also the loop's reach site (`hirsel_core_ir::law::reach`):
    /// an observed build reports `entered` there, before the branch.
    fn limit_entry(&mut self, l: Option<LoopLimit>) {
        let Some(LoopLimit { site, limit, count }) = l else {
            return;
        };
        if !self.live() {
            return;
        }
        let u64t = Ty::Scalar(Scalar::U64);
        let entered = self.read_bits(count, u64t, site);
        let under = self.test(CompareOp::Lt, entered, limit, site);
        let (go, stop) = (self.new_block(&[]), self.new_block(&[]));
        let (ye, ne) = (self.edge(go, &[]), self.edge(stop, &[]));
        // The failure edge is cold in every backend (core-ir Edge::cold).
        self.b.edges[ne.index()].cold = true;
        self.end(
            Terminator::Branch {
                condition: under,
                yes: ye,
                no: ne,
            },
            Some(site),
        );
        self.start(stop);
        self.raise_loop_limit(site);
        self.start(go);
        let Some(one) = self.konst(u64t, 1, site) else {
            return;
        };
        let next = self.value(u64t);
        // `entered < limit`, so the increment cannot wrap.
        self.inst(
            Inst::IntArith {
                result: next,
                flag: None,
                op: hirsel_core_ir::ArithOp::Add,
                mode: hirsel_core_ir::ArithMode::Wrapping,
                left: entered,
                right: one,
            },
            site,
        );
        self.inst(
            Inst::Store {
                address: count,
                value: next,
            },
            site,
        );
    }

    fn raise_loop_limit(&mut self, site: NodeId) {
        let Some(string) = self.p.core_decl("String") else {
            self.gap(
                site,
                "a loop limit without the prelude's String is not built",
            );
            return;
        };
        let string = self.t.mk(TyKind::Adt(string, vec![]));
        let Some(id) = self.place_row(string, "a loop limit's cause has no place", site) else {
            return;
        };
        let Some(msg) = self.static_string(b"loop limit", string, true, site) else {
            return;
        };
        let address = self.address(AddressBase::Value(msg), &[], PlaceTy::Declared(id), site);
        let cleanup = self.fail_to(site);
        self.end(
            Terminator::Raise {
                cause: hirsel_core_ir::RaiseCause::Fail(address),
                cleanup,
            },
            Some(site),
        );
    }
}
