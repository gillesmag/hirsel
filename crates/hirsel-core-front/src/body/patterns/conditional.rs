//! The refutable conditions, `if let`, `while let` and `let .. else`, and the scrutinee
//! selection every refutable pattern shares (OWN-8, LANG-6).
use super::*;

impl Cx<'_, '_, '_> {
    /// OWN-8: what a scrutinee views stays frozen while its patterns and guards are
    /// tested. In the arm chosen, and on the path where the pattern did not match, the
    /// selection's records freeze nothing: a binding that reaches the view freezes its
    /// anchors by its own record. They hold again for the next arm's tests.
    pub(super) fn selection_released<R>(&mut self, arm: impl FnOnce(&mut Self) -> R) -> R {
        let (from, to) = self.patterns.selection;
        let held: Vec<Hold> = (from..to)
            .map(|i| std::mem::replace(&mut self.freezes[i].hold, Hold::Released))
            .collect();
        let result = arm(self);
        for (i, hold) in (from..to).zip(held) {
            debug_assert_eq!(self.freezes[i].hold, Hold::Released);
            self.freezes[i].hold = hold;
        }
        result
    }
    /// Every path through the construct chose an arm or did not match, so the
    /// selection's records end with it (OWN-8).
    pub(super) fn end_selection(&mut self) {
        let (from, to) = self.patterns.selection;
        for f in self.freezes.drain(from..to).collect::<Vec<_>>() {
            self.vars[f.place.slot as usize].as_mut().unwrap().holds -= 1;
        }
    }
    pub(in crate::body) fn if_let(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        let c = self.kids(n);
        let condition = self.kids(c[0]);
        let cond = self.owner_mark();
        let selection = self.freezes.len();
        let subject = self.subject(condition[1], SubjectUse::Inspect, None);
        let id = self.pattern(condition[0], subject.ty);
        self.check_lends(id, true);
        let selection = std::mem::replace(
            &mut self.patterns.selection,
            (selection, self.freezes.len()),
        );
        let mark = self.log.len();
        let was_dead = self.dead;
        let no_block = self.live().then(|| self.new_block(&[]));
        let escape_mark = self.patterns.escaping.len();
        let join = self.new_result_join();
        self.pattern_tests(id, subject, no_block);
        // The condition's temporaries, the scrutinee unless the pattern takes it,
        // end before either branch runs (LANG-6).
        let mismatch = no_block;
        let no_block = no_block.map(|no| {
            let other = self.new_block(&[]);
            self.side(no, |cx| {
                cx.clean_temps(cond, n);
                cx.jump(other, &[], n);
            });
            other
        });
        self.depth += 1;
        let (scope, holds) = (self.scope_slots.len(), self.freezes.len());
        let arm_want = if c.len() == 2 { expect(UNIT) } else { want };
        let (yt, yv) = self.bind_chosen_arm(
            id,
            subject,
            condition[0],
            condition.get(2).copied(),
            mismatch,
            |cx| {
                cx.end_owners(cond, None, true, condition[0]);
                let (yt, yv) = cx.arm_expr(n, c[1], arm_want);
                cx.pattern_scope_end(scope, holds, cond, c[1], yt, yv);
                (yt, yv)
            },
        );
        self.depth -= 1;
        let yes = self.arm_edge(mark);
        self.goto(join, yt, yv, c[1]);
        if let Some(no) = no_block {
            self.start(no);
        }
        let (ot, ov) = if let Some(&other) = c.get(2) {
            let other_want = self.arm_want(want, (yt != NEVER).then_some(yt));
            self.selection_released(|cx| cx.arm_expr(n, other, other_want))
        } else {
            (UNIT, None)
        };
        self.end_selection();
        self.patterns.selection = selection;
        let no = self.arm_edge(mark);
        let ty = if c.len() == 2 {
            UNIT
        } else if yt == NEVER {
            ot
        } else {
            yt
        };
        self.goto(join, ty, ov, n);
        let v = self.land(join);
        self.merge_arms(mark, [yes, no], was_dead, n);
        self.pattern_escapes(escape_mark);
        (ty, v)
    }
    pub(in crate::body) fn while_let(
        &mut self,
        n: NodeId,
        label: Option<String>,
    ) -> (TyId, Option<ValueId>) {
        let c = self.kids(n);
        let condition = self.kids(c[0]);
        let (body, limit) = self.bounded(n, &c[1..]);
        self.push_frame(label, FrameKind::While { condition: None }, expect(UNIT));
        let fi = self.frames.len() - 1;
        let header = self.live().then(|| self.new_block(&[]));
        if let Some(h) = header {
            self.jump(h, &[], n);
            self.start(h);
        }
        self.frames[fi].header = header;
        let freezes = self.freezes.len();
        let cond = self.owner_mark();
        let selection = self.freezes.len();
        let subject = self.subject(condition[1], SubjectUse::Inspect, None);
        let id = self.pattern(condition[0], subject.ty);
        self.check_lends(id, true);
        let selection = std::mem::replace(
            &mut self.patterns.selection,
            (selection, self.freezes.len()),
        );
        self.exit_edge(fi);
        let out = self.live().then(|| self.new_block(&[]));
        if let Some(out) = out {
            self.joins[self.frames[fi].exit].block = Some(out);
        }
        // The condition's temporaries end before the body runs or the loop exits.
        let no = out.map(|out| {
            let no = self.new_block(&[]);
            self.side(no, |cx| {
                cx.clean_temps(cond, n);
                cx.jump(out, &[], n);
            });
            no
        });
        self.pattern_tests(id, subject, no);
        self.depth += 1;
        let scope = self.scope_slots.len();
        self.selection_released(|cx| {
            let chosen = cx.chosen_pattern(id, subject, condition[0]);
            cx.bind_pattern(id, chosen, false);
            cx.end_owners(cond, None, true, condition[0]);
            cx.loop_body(body, limit);
            cx.close_scope(scope, freezes, body, UNIT);
        });
        self.end_selection();
        self.patterns.selection = selection;
        self.end_owners(cond, None, false, body);
        self.depth -= 1;
        self.complete_iteration(n);
        if let Some(h) = header {
            self.jump(h, &[], body);
        }
        self.back_edge(fi, self.close_brace(body));
        let f = self.pop_frame(n);
        self.land(f.exit);
        (UNIT, None)
    }
    pub(super) fn let_else(&mut self, pat: NodeId, subject: Subject, id: u32, other: NodeId) {
        let mark = self.log.len();
        let was_dead = self.dead;
        let no = self.live().then(|| self.new_block(&[]));
        self.pattern_tests(id, subject, no);
        let yes = self.live().then(|| self.new_block(&[]));
        if let Some(yes) = yes {
            self.jump(yes, &[], pat);
        }
        if let Some(no) = no {
            self.start(no);
        }
        let (t, _) = self.selection_released(|cx| cx.expr(other, None));
        if t != NEVER && t != ERROR {
            self.refuse("LANG-17", other, "a let-else block must have type Never");
        }
        self.undo(mark);
        self.dead = was_dead;
        if let Some(yes) = yes {
            self.start(yes);
        }
    }
}
