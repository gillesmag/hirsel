use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum FrameKind {
    Loop,
    While { condition: Option<NodeId> },
    Block,
}
pub(super) struct Frame {
    pub(super) label: Option<String>,
    pub(super) kind: FrameKind,
    pub(super) header: Option<BlockId>,
    pub(super) exit: usize,
    pub(super) ty: Option<TyId>,
    pub(super) hint: Option<Want>,
    pub(super) left: bool,
    pub(super) mark: usize,
    pub(super) born: u32,
    pub(super) exits: usize,
    pub(super) scopes: usize,
    pub(super) slots: usize,
    pub(super) owners: usize,
    pub(super) carried: Vec<cleanup::Owner>,
    pub(super) body: Option<NodeId>,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn arm_want(&self, want: Option<Want>, first: Option<TyId>) -> Option<Want> {
        want.filter(|w| self.fixed_want(*w) && !(w.view && first.is_some()))
            .or(first.and_then(expect))
            .or(want)
    }
    pub(super) fn push_frame(
        &mut self,
        label: Option<String>,
        kind: FrameKind,
        hint: Option<Want>,
    ) {
        let exit = self.new_join();
        let ty = hint
            .filter(|w| self.fixed_want(*w) && !w.view)
            .map(|w| w.ty);
        self.frames.push(Frame {
            label,
            kind,
            header: None,
            exit,
            ty,
            hint,
            left: false,
            mark: self.log.len(),
            born: self.born,
            exits: self.exits.len(),
            scopes: self.pattern_scope_mark(),
            slots: self.scope_slots.len(),
            owners: self.owner_mark(),
            carried: vec![],
            body: None,
        });
    }
    pub(super) fn pop_frame(&mut self, n: NodeId) -> Frame {
        let fi = self.frames.len() - 1;
        self.merge_exits(fi, n);
        self.frames.pop().unwrap()
    }
    pub(super) fn land_frame(&mut self, f: &mut Frame) -> Option<ValueId> {
        let v = self.land(f.exit);
        if self.live() && !f.carried.is_empty() {
            self.owners.append(&mut f.carried);
            self.epoch += 1;
        }
        v
    }

    pub(super) fn frame_of(&mut self, n: NodeId) -> Option<usize> {
        let label = self.item.tree.node(n).token.map(|_| self.token_text(n));
        let i = self.frames.iter().rposition(|f| match label {
            Some(l) => f.label.as_deref() == Some(l),
            None => f.kind != FrameKind::Block,
        });
        if i.is_none() {
            self.halt();
        }
        i
    }

    pub(super) fn break_(&mut self, n: NodeId) -> (TyId, Option<ValueId>) {
        let value = self.kids(n).first().copied();
        let Some(i) = self.frame_of(n) else {
            return (NEVER, None);
        };
        if matches!(self.frames[i].kind, FrameKind::While { .. }) && value.is_some() {
            self.halt();
            return (NEVER, None);
        }
        let fixed = self.frames[i].ty;
        let (t, v) = match value {
            Some(e) => self.expr(e, self.arm_want(self.frames[i].hint, fixed)),
            None => {
                if let Some(f) = fixed {
                    self.coerce(UNIT, Want::new(f), n);
                }
                (UNIT, None)
            }
        };
        if let Some(e) = value
            && self.opened_region_in(t, self.frames[i].slots).is_some()
        {
            self.refuse(
                "MEM-7",
                e,
                "a value whose type names a region opened in the loop cannot leave it",
            );
        }
        let f = &mut self.frames[i];
        f.left = true;
        let frame_ty_set = f.ty.is_none() && t != NEVER;
        if frame_ty_set {
            f.ty = Some(t);
        }
        let (exit, ty) = (f.exit, f.ty.unwrap_or(t));
        if frame_ty_set {
            self.discovery.open.clear();
        }
        self.consume(v, n);
        if let (Some(v), Some(id)) = (v, self.drop_id(ty))
            && self.e.runs_code(id)
        {
            self.pending = Some((AddressBase::Value(v), id));
        }
        self.break_owners(i, value, t, n);
        self.goto(exit, ty, v, n);
        self.exit_edge(i);
        self.dead = true;
        (NEVER, None)
    }

    fn break_owners(&mut self, i: usize, value: Option<NodeId>, t: TyId, n: NodeId) {
        let (owners, scopes) = (self.frames[i].owners, self.frames[i].scopes);
        let fact = self.anchors.last;
        let reach = match value {
            Some(_) if fact != 0 && t != NEVER && self.type_kind(t) == Kind::Scoped => fact,
            _ => 0,
        };
        if reach == 0 {
            self.unwind(owners, scopes, n);
            return;
        }
        if let Some(e) = value
            && let Some(s) = self.local_place_anchor(reach, self.frames[i].slots, t)
        {
            let name = self.slot_name(s);
            let cause = Cause {
                site: self.cause(e),
                role: CausalRole::ViewedHere,
            };
            let site = self.frames[i]
                .body
                .map_or(self.span(n), |b| self.close_brace(b));
            self.refuse_from("OWN-10", site, vec![cause], format!("`{name}` is viewed"));
        }
        let start = self.retained_owners.len();
        self.retain_anchor_owners(reach);
        let mut kept = start;
        for k in start..self.retained_owners.len() {
            let o = self.retained_owners[k];
            if o >= owners && !self.retained_owners[start..kept].contains(&o) {
                self.retained_owners[kept] = o;
                kept += 1;
            }
        }
        self.retained_owners.truncate(kept);
        for k in start..kept {
            let o = self.retained_owners[k];
            let cleanup::Owner::Temp(t) = self.owners[o] else {
                continue;
            };
            let shared = self.frames[i].carried.iter().find_map(|c| match c {
                cleanup::Owner::Temp(c) if c.value == t.value => Some(*c),
                _ => None,
            });
            match shared {
                Some(c) => self.carry_into(o, c, n),
                None => {
                    if let Some(carried) = self.carry_temporary(o, n) {
                        self.frames[i].carried.push(carried);
                    }
                }
            }
        }
        let retained = PoolRange::new(start as u32, (kept - start) as u32);
        self.unwind_keeping(owners, scopes, retained, n);
        self.retained_owners.truncate(start);
    }

    pub(super) fn continue_(&mut self, n: NodeId) -> (TyId, Option<ValueId>) {
        let Some(i) = self.frame_of(n) else {
            return (NEVER, None);
        };
        if self.frames[i].kind == FrameKind::Block {
            self.halt();
            return (NEVER, None);
        }
        self.complete_iteration(n);
        self.unwind(self.frames[i].owners, self.frames[i].scopes, n);
        if let Some(h) = self.frames[i].header {
            self.jump(h, &[], n);
        }
        self.cur = None;
        self.back_edge(i, self.span(n));
        self.dead = true;
        (NEVER, None)
    }
}
