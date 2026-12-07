//! Steps (W8): native's batching plan over a local window.
//!
//! A body with steps keeps the remaining account in `hirsel.step.counter`, an
//! entry alloca LLVM promotes. It is loaded from `hirsel_steps_now` at entry,
//! which is also every F resume, and written back before each return and
//! around each call that can spend steps. Native's groups and regions test the
//! window once and run a paid copy, which debits each step unchecked, or the
//! checked copy, which takes them one at a time: the window is exact at every
//! exit either way.

use super::*;
use crate::core::steps::{self, Group, Region};

const WINDOW: Local = Local::Named("hirsel.step.counter");

/// The body's window and the copy being lowered.
#[derive(Default)]
pub(super) struct Window {
    /// Whether the body has steps, and so a window.
    open: bool,
    /// Lowering a paid copy: each step is a debit.
    paid: bool,
    /// In a region's copy, the copies of its blocks other than its header.
    labels: BTreeMap<usize, Label>,
}

fn region_label(number: usize, blocks: usize, block: usize) -> Label {
    Label::new("step_region", number * blocks + block)
}

impl Dfn<'_, '_> {
    /// Opens the window at entry, before any resume point.
    pub(super) fn open_window(&mut self) {
        if !self
            .body
            .insts
            .iter()
            .any(|i| matches!(i, Inst::Step { .. }))
        {
            return;
        }
        self.code.sink.alloca(WINDOW, &Type::I64, 8);
        self.window.open = true;
        self.reload_steps();
    }
    /// Writes the window back to the account.
    pub(super) fn flush_steps(&mut self) {
        if self.window.open {
            let c = self.load(&Type::I64, &WINDOW.into(), 8);
            let now = Value::global(compute_rt::STEPS_NOW);
            self.store(&Type::I64, &c, &now, 8);
        }
    }
    /// Reads the account into the window.
    pub(super) fn reload_steps(&mut self) {
        if self.window.open {
            let now = Value::global(compute_rt::STEPS_NOW);
            let c = self.load(&Type::I64, &now, 8);
            self.store(&Type::I64, &c, &WINDOW.into(), 8);
        }
    }
    /// Whether a call of runtime entry `name` can spend steps (W8.4).
    pub(super) fn spends(name: &str) -> bool {
        !compute_rt::ENTRIES
            .iter()
            .find(|e| e.function.name == name)
            .is_some_and(|e| e.neutral)
    }

    /// One step: a debit in a paid copy, else one step from the window or
    /// OutOfTime at the site.
    pub(super) fn step(&mut self, fail: Option<BlockId>) {
        let c = self.load(&Type::I64, &WINDOW.into(), 8);
        let left = self.bin(Binary::Sub, &Type::I64, &c, &int(1));
        if self.window.paid {
            self.store(&Type::I64, &left, &WINDOW.into(), 8);
            return;
        }
        let out = self.cmp(Predicate::Eq, &Type::I64, &c, &int(0));
        let (spent, ok) = (self.label("spent"), self.label("step"));
        self.cond(&out, spent, ok);
        self.block(spent);
        let site = self.site.clone();
        self.rt("hirsel_rt_steps_out", &[(site, Type::I64)]);
        self.propagate_to(fail);
        self.block(ok);
        self.store(&Type::I64, &left, &WINDOW.into(), 8);
    }
    /// `StepRoom`: whether the window holds more than `cost` steps, unsigned
    /// (W8.5).
    fn room(&mut self, cost: u64) -> Value {
        let c = self.load(&Type::I64, &WINDOW.into(), 8);
        self.cmp(Predicate::Ugt, &Type::I64, &c, &int(cost))
    }

    /// Native's plan for this body, less what Wasm32 cannot batch: a group or
    /// region with an instruction that runs the drop worklist or transfers.
    pub(super) fn batch(&self) -> (Vec<Region>, Vec<BTreeMap<usize, Group>>) {
        let body = self.body;
        let (mut regions, mut groups) = steps::batch(self.module(), body, &self.plan.neutral, true);
        let unbatched = |i: usize| {
            let inst = &body.insts[i];
            frame::drops(self.module(), self.input.recipes, inst) || self.transfers(i, inst)
        };
        let block = |b: usize| {
            let range = body.blocks[b].insts;
            (range.start as usize..(range.start + range.len) as usize).any(unbatched)
        };
        regions.retain(|r| !r.nodes.iter().any(|&b| block(b)));
        for row in &mut groups {
            row.retain(|_, g| !(g.start..g.end).any(unbatched));
        }
        (regions, groups)
    }

    /// The jump target of an edge to `block`: its copy within a region's.
    pub(super) fn target(&self, block: usize) -> Label {
        self.window
            .labels
            .get(&block)
            .copied()
            .unwrap_or_else(|| Label::block(block))
    }

    /// Block `bi`'s instructions, a group at a time where `groups` has one,
    /// then its terminator.
    pub(super) fn block_body(&mut self, bi: usize, groups: &BTreeMap<usize, Group>) -> Lower<()> {
        let range = self.body.blocks[bi].insts;
        let mut i = range.start as usize;
        while i < (range.start + range.len) as usize {
            match groups.get(&i) {
                Some(group) => {
                    self.group(*group)?;
                    i = group.end;
                }
                None => {
                    self.inst_at(i)?;
                    i += 1;
                }
            }
        }
        self.site = self.site_of(self.body.blocks[bi].anchor);
        self.terminator(bi)
    }
    fn inst_at(&mut self, i: usize) -> Lower<()> {
        let body = self.body;
        self.at = i;
        self.site = self.site_of(body.inst_anchors[i]);
        self.inst(&body.insts[i])
    }
    /// A group's paid copy when the window holds it, else its checked copy.
    fn group(&mut self, group: Group) -> Lower<()> {
        let room = self.room(group.cost);
        let (paid, checked, ready) = (
            self.label("steps_paid"),
            self.label("steps_checked"),
            self.label("steps_ready"),
        );
        self.cond(&room, paid, checked);
        for (label, copy) in [(paid, true), (checked, false)] {
            self.block(label);
            self.window.paid = copy;
            for i in group.start..group.end {
                self.inst_at(i)?;
            }
            self.window.paid = false;
            self.br(ready);
        }
        self.block(ready);
        Ok(())
    }
    /// At a region's header: its copy when the window holds the region's
    /// longest path, else on into the header itself.
    pub(super) fn region_dispatch(&mut self, region: &Region, number: usize) {
        let room = self.room(region.cost);
        let checked = self.label("steps_region_checked");
        let copy = region_label(number, self.body.blocks.len(), region.header);
        self.cond(&room, copy, checked);
        self.block(checked);
    }
    /// A region's paid copy. An edge back to the header tests the window
    /// again; an edge out of the region leaves for the block itself.
    pub(super) fn region_copy(&mut self, region: &Region, number: usize) -> Lower<()> {
        let blocks = self.body.blocks.len();
        self.window.labels = region
            .nodes
            .iter()
            .filter(|&&b| b != region.header)
            .map(|&b| (b, region_label(number, blocks, b)))
            .collect();
        self.window.paid = true;
        for &b in &region.nodes {
            self.block(region_label(number, blocks, b));
            self.block_body(b, &BTreeMap::new())?;
        }
        self.window.paid = false;
        self.window.labels.clear();
        Ok(())
    }
}
