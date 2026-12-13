use super::*;

#[derive(Clone, Copy)]
pub(super) enum Owner {
    Slot(u32),
    Temp(Temp),
    Drain {
        header: ValueId,
        carrier: TypeId,
        next: AddressId,
        end: ValueId,
        elem: TypeId,
    },
    Pop {
        header: ValueId,
        carrier: TypeId,
        elem: TypeId,
    },
    Free {
        block: FreeBlock,
        charge: ValueId,
        constant_only: Option<ValueId>,
    },
}
#[derive(Clone, Copy)]
pub(super) enum FreeBlock {
    Value(ValueId),
    Holder(AddressId, Ty),
}
#[derive(Clone, Copy)]
pub(super) struct Temp {
    pub value: ValueId,
    pub source: NodeId,
    pub id: TypeId,
    pub avail: Avail,
    pub flag: Option<AddressId>,
    pub reached: u32,
}
#[derive(Clone, Copy)]
pub(super) struct Edge {
    pub from: usize,
    pub keep: Option<ValueId>,
    cleanup: EdgeCleanup,
    pub scopes: usize,
    pub pending: Option<(AddressBase, TypeId)>,
    pub retained: PoolRange<usize>,
}

#[derive(Clone, Copy)]
enum EdgeCleanup {
    Unwind,
    EndOwners { temps: bool },
    Temporaries,
}

#[derive(Clone, Copy)]
pub(super) struct Saved {
    address: AddressId,
    id: TypeId,
    flag: Option<ValueId>,
}

#[derive(Clone, Copy)]
pub(super) struct Own {
    pub address: AddressId,
    pub id: TypeId,
    pub flag: AddressId,
    pub literal_strings: Option<u64>,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn drop_id(&mut self, ty: TyId) -> Option<TypeId> {
        crate::cost_scope!("phase", "cleanup emission");
        if ty <= HOLE {
            return None;
        }
        if self.is_view(ty) {
            return None;
        }
        match self.rep(ty) {
            Ok(Rep::Place(id))
                if self.e.needs_drop(id)
                    && (!self.e.generic_names.contains_key(&id)
                        || self.type_kind(ty) != Kind::Plain
                        || self.e.runs_known_code(id)) =>
            {
                self.drop_types.entry(id).or_insert(ty);
                Some(id)
            }
            _ => None,
        }
    }
    pub(super) fn is_view(&self, mut ty: TyId) -> bool {
        loop {
            match self.t.kind(ty) {
                TyKind::Anchored(x, _) => ty = *x,
                TyKind::View(_) => return true,
                _ => return false,
            }
        }
    }
    pub(super) fn owner_mark(&self) -> usize {
        self.owners.len()
    }
    pub(super) fn changed(&mut self) {
        self.epoch += 1;
    }

    pub(super) fn temp(&mut self, ty: TyId, v: Option<ValueId>) {
        if let (Some(value), true) = (v, self.live())
            && let Some(id) = self.drop_id(ty)
        {
            self.owners.push(Owner::Temp(Temp {
                value,
                source: self.node,
                id,
                avail: Avail::Live,
                flag: None,
                reached: 0,
            }));
            self.changed();
        }
    }
    pub(super) fn temp_index(&self, v: Option<ValueId>) -> Option<usize> {
        let v = v?;
        self.owners
            .iter()
            .rposition(|o| matches!(o, Owner::Temp(t) if t.value == v && matches!(t.avail,Avail::Live|Avail::Maybe)))
    }
    pub(super) fn consume(&mut self, v: Option<ValueId>, n: NodeId) {
        crate::cost_scope!("phase", "cleanup emission");
        if let Some(i) = self.temp_index(v) {
            self.take_temp(i, n);
        }
    }
    pub(super) fn take_temp(&mut self, i: usize, n: NodeId) {
        let Owner::Temp(t) = &mut self.owners[i] else {
            return;
        };
        t.avail = Avail::Moved;
        let flag = t.flag;
        self.changed();
        if let Some(flag) = flag {
            self.store_flag(flag, false, n);
        }
    }
    pub(super) fn set_temp(&mut self, i: usize, avail: Avail) {
        if let Owner::Temp(t) = &mut self.owners[i] {
            t.avail = avail;
        }
        self.changed();
    }
    pub(super) fn flag_temp(&mut self, i: usize, n: NodeId) {
        let flag = self.new_flag(true, n);
        if let Owner::Temp(t) = &mut self.owners[i] {
            t.flag = flag;
        }
    }

    pub(super) fn own(&mut self, b: u32, n: NodeId) {
        crate::cost_scope!("phase", "cleanup emission");
        let v = self.var(b);
        if v.own.is_some()
            || !matches!(v.origin, Origin::Let | Origin::LetMut | Origin::TakeParam)
            || !self.live()
        {
            return;
        }
        let Some(id) = self.drop_id(v.ty) else {
            return;
        };
        let address = match v.binding {
            Binding::Value(Some(p)) => {
                self.address(AddressBase::Value(p), &[], PlaceTy::Declared(id), n)
            }
            Binding::Slot(Some(a)) => a,
            _ => return,
        };
        let Some(flag) = self.new_flag(v.avail == Avail::Live, n) else {
            return;
        };
        self.vars[b as usize].as_mut().unwrap().own = Some(Own {
            address,
            id,
            flag,
            literal_strings: None,
        });
        self.owners.push(Owner::Slot(b));
        self.changed();
    }
    pub(super) fn own_binding(
        &mut self,
        b: u32,
        pat: NodeId,
        value: NodeId,
        ty: TyId,
        origin: Origin,
    ) {
        self.own(b, pat);
        if origin == Origin::Let
            && let Some(count) = self.static_strings(value, ty)
            && let Some(own) = self.vars[b as usize].as_mut().and_then(|v| v.own.as_mut())
        {
            own.literal_strings = Some(count);
        }
    }

    pub(super) fn static_strings(&self, value: NodeId, ty: TyId) -> Option<u64> {
        match self.t.kind(ty) {
            TyKind::Array(elem, _) if self.kind(value) == NodeKind::Array => {
                self.kids(value).iter().try_fold(0u64, |sum, &child| {
                    sum.checked_add(self.static_strings(child, *elem)?)
                })
            }
            TyKind::Adt(d, args)
                if args.is_empty() && self.p.decls[d.index()].role == Some(Role::String) =>
            {
                let literal = match self.kind(value) {
                    NodeKind::Literal => self
                        .token_kind(value)
                        .is_some_and(TokenKind::is_string_literal),
                    NodeKind::Path => self.resolved(value).is_some_and(|use_| {
                        use_.projections.is_empty()
                            && matches!(use_.target, Target::Definition(id)
                                if self.p.constant_ids[id.0 as usize].is_some())
                    }),
                    _ => false,
                };
                literal.then_some(1)
            }
            _ => None,
        }
    }
    pub(super) fn moved(&mut self, s: u32, n: NodeId) {
        crate::cost_scope!("phase", "cleanup emission");
        if let Some(own) = self.var(s).own {
            self.store_flag(own.flag, false, n);
        }
    }
    pub(super) fn installed(&mut self, s: u32, n: NodeId) {
        crate::cost_scope!("phase", "cleanup emission");
        if let Some(own) = self.var(s).own {
            self.store_flag(own.flag, true, n);
        }
    }
    pub(super) fn drop_old(&mut self, s: u32, n: NodeId) {
        self.clean(Owner::Slot(s), n);
    }

    pub(super) fn save_old(
        &mut self,
        q: u32,
        whole: bool,
        address: AddressId,
        ty: TyId,
        n: NodeId,
    ) -> Option<Option<Saved>> {
        let id = self.drop_id(ty)?;
        if !self.live() || !self.e.runs_code(id) {
            return None;
        }
        let v = self.var(q);
        let flag = match (whole, v.own) {
            (true, Some(own)) => match v.avail {
                Avail::Live => None,
                Avail::Maybe => {
                    let on = self.value(Ty::Scalar(Scalar::Bool));
                    self.inst(
                        Inst::Read {
                            result: on,
                            address: own.flag,
                            mode: ReadMode::Bits,
                        },
                        n,
                    );
                    Some(on)
                }
                _ => return Some(None),
            },
            _ if v.avail == Avail::Live => None,
            _ => return Some(None),
        };
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.inst(
            Inst::Copy {
                to,
                from: address,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: Transfer::Move,
            },
            n,
        );
        Some(Some(Saved {
            address: to,
            id,
            flag,
        }))
    }
    pub(super) fn finalize_old(&mut self, saved: Saved, n: NodeId) {
        if !self.live() {
            return;
        }
        let base = AddressBase::Address(saved.address);
        let Some(on) = saved.flag else {
            self.emit_drop(base, saved.id, n);
            return;
        };
        let yes = self.new_block(&[]);
        let next = self.new_block(&[]);
        let (ye, ne) = (self.edge(yes, &[]), self.edge(next, &[]));
        self.end(
            Terminator::Branch {
                condition: on,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
        self.start(yes);
        self.emit_drop(base, saved.id, n);
        self.jump(next, &[], n);
        self.start(next);
    }

    fn new_flag(&mut self, on: bool, n: NodeId) -> Option<AddressId> {
        if !self.live() {
            return None;
        }
        let a = self.new_slot(PlaceTy::Value(Ty::Scalar(Scalar::Bool)), n);
        self.store_flag(a, on, n);
        Some(a)
    }
    fn store_flag(&mut self, address: AddressId, on: bool, n: NodeId) {
        if let Some(value) = self.konst(Ty::Scalar(Scalar::Bool), u64::from(on), n) {
            self.inst(Inst::Store { address, value }, n);
        }
    }

    fn clean(&mut self, o: Owner, n: NodeId) {
        crate::cost_scope!("phase", "cleanup emission");
        if !self.live() {
            return;
        }
        let mut frame = None;
        let mut literals = None;
        let (base, id, avail, flag) = match o {
            Owner::Slot(s) => {
                let v = self.var(s);
                let Some(own) = v.own else { return };
                frame = self.frame_list_at(own.address);
                literals = own.literal_strings;
                (
                    AddressBase::Address(own.address),
                    own.id,
                    v.avail,
                    Some(own.flag),
                )
            }
            Owner::Temp(t) => (
                self.temporary_storage(t)
                    .map_or(AddressBase::Value(t.value), AddressBase::Address),
                t.id,
                t.avail,
                t.flag,
            ),

            Owner::Drain {
                header,
                carrier,
                next,
                end,
                elem,
            } => {
                self.clean_drain(header, carrier, next, end, elem, n);
                return;
            }
            Owner::Pop {
                header,
                carrier,
                elem,
            } => {
                self.clean_pop(header, carrier, elem, n);
                return;
            }
            Owner::Free {
                block,
                charge,
                constant_only,
            } => {
                let block = match block {
                    FreeBlock::Value(v) => v,
                    FreeBlock::Holder(at, t) => self.read_mode_word(at, t, ReadMode::Take, n),
                };
                if let Some(available) = constant_only {
                    self.refund_literal_charge(block, charge, available, n);
                } else {
                    self.inst(Inst::Free { block, charge }, n);
                }
                return;
            }
        };
        match (avail, flag) {
            (Avail::Live, _) => self.drop_owner(base, id, frame, literals, n),
            (Avail::Maybe, Some(flag)) => {
                let on = self.read_bits(flag, Ty::Scalar(Scalar::Bool), n);
                let yes = self.new_block(&[]);
                let next = self.new_block(&[]);
                let (ye, ne) = (self.edge(yes, &[]), self.edge(next, &[]));
                self.end(
                    Terminator::Branch {
                        condition: on,
                        yes: ye,
                        no: ne,
                    },
                    Some(n),
                );
                self.start(yes);
                if matches!(o,Owner::Temp(t) if self.temporary_storage(t).is_some()) {
                    self.store_flag(flag, false, n);
                }
                self.drop_owner(base, id, frame, literals, n);
                self.jump(next, &[], n);
                self.start(next);
            }
            _ => {}
        }
    }
    pub(super) fn free_owner(&mut self, value: Option<ValueId>, ty: TyId, n: NodeId) {
        if let (Some(value), Ok(Rep::Place(id))) = (value, self.rep(ty))
            && self.e.is_resource(id)
            && self.live()
        {
            let node_ty = self.e.node_ptr(hirsel_core_layout::FieldTy::Inline(
                hirsel_core_layout::TypeRef(id.0),
            ));
            let holder = self.address(AddressBase::Value(value), &[], PlaceTy::Value(node_ty), n);
            if let Some(charge) = self.e.resource_charge(id)
                && let Some(charge) = self.konst(Ty::Scalar(Scalar::U64), charge, n)
            {
                self.owners.push(Owner::Free {
                    block: FreeBlock::Holder(holder, node_ty),
                    charge,
                    constant_only: None,
                });
                self.changed();
            }
        }
    }
    pub(super) fn drain_owner(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        next: AddressId,
        end: ValueId,
        elem: TyId,
    ) {
        if let Some(elem) = self.drop_id(elem) {
            self.owners.push(Owner::Drain {
                header,
                carrier,
                next,
                end,
                elem,
            });
            self.changed();
        }
    }
    pub(super) fn pop_owner(&mut self, header: ValueId, carrier: TypeId, elem: TypeId) {
        self.owners.push(Owner::Pop {
            header,
            carrier,
            elem,
        });
        self.changed();
    }
    fn clean_pop(&mut self, header: ValueId, carrier: TypeId, elem: TypeId, n: NodeId) {
        let head = self.new_block(&[]);
        let body = self.new_block(&[]);
        let out = self.new_block(&[]);
        self.jump(head, &[], n);
        self.start(head);
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n).unwrap();
        let condition = self.list_compare(CompareOp::Ne, len, zero, n);
        let yes = self.edge(body, &[]);
        let no = self.edge(out, &[]);
        self.end(Terminator::Branch { condition, yes, no }, Some(n));
        self.start(body);
        let to = self.new_slot(PlaceTy::Declared(elem), n);
        let root = self.seq_carrier_root(header, carrier, n);
        self.inst(Inst::SeqPop { carrier: root, to }, n);
        self.emit_drop(AddressBase::Address(to), elem, n);
        self.jump(head, &[], n);
        self.start(out);
    }
    fn clean_drain(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        next: AddressId,
        end: ValueId,
        elem: TypeId,
        n: NodeId,
    ) {
        let head = self.new_block(&[]);
        let body = self.new_block(&[]);
        let out = self.new_block(&[]);
        self.jump(head, &[], n);
        self.start(head);
        let index = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Read {
                result: index,
                address: next,
                mode: ReadMode::Bits,
            },
            n,
        );
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let lt_end = self.list_compare(CompareOp::Lt, index, end, n);
        let lt_cap = self.list_compare(CompareOp::Lt, index, cap, n);
        let condition = self.list_bool(BinaryOp::BitAnd, lt_end, lt_cap, n);
        let yes = self.edge(body, &[]);
        let no = self.edge(out, &[]);
        self.end(Terminator::Branch { condition, yes, no }, Some(n));
        self.start(body);
        let address = self.carrier_deref_index(header, carrier, index, PlaceTy::Declared(elem), n);
        let one = self.konst(Ty::Scalar(Scalar::U64), 1, n).unwrap();
        let after = self.value(Ty::Scalar(Scalar::U64));
        // The head's `index < end` proves this fits; a failing add would be
        // an implicit failure inside a caller's live frame obligation.
        self.inst(
            Inst::IntArith {
                result: after,
                flag: None,
                op: hirsel_core_ir::ArithOp::Add,
                mode: hirsel_core_ir::ArithMode::Wrapping,
                left: index,
                right: one,
            },
            n,
        );
        self.inst(
            Inst::Store {
                address: next,
                value: after,
            },
            n,
        );
        self.emit_drop(AddressBase::Address(address), elem, n);
        self.jump(head, &[], n);
        self.start(out);
    }
    fn drop_owner(
        &mut self,
        base: AddressBase,
        id: TypeId,
        frame: Option<frame_lists::FrameList>,
        literals: Option<u64>,
        n: NodeId,
    ) {
        if let (Some(count), AddressBase::Address(at)) = (literals, base) {
            let carriers = self.pointer(at, n);
            let count = self
                .konst(Ty::Scalar(Scalar::U64), count, n)
                .expect("live drop");
            self.runtime_row(
                hirsel_core_ir::RtOp::DropStaticStrings,
                &[Arg::Value(carriers), Arg::Value(count)],
                n,
            );
            return;
        }
        match (frame, base) {
            (Some(f), AddressBase::Address(address)) => {
                self.drop_frame_list(f, address, id, n);
            }
            _ => self.emit_drop(base, id, n),
        }
    }
    pub(super) fn emit_drop(&mut self, base: AddressBase, id: TypeId, n: NodeId) {
        self.emit_drop_with_refund(base, id, None, n);
    }

    pub(super) fn emit_drop_with_refund(
        &mut self,
        base: AddressBase,
        id: TypeId,
        refund: Option<AddressId>,
        n: NodeId,
    ) {
        crate::cost_scope!("phase", "cleanup emission");
        let address = match base {
            AddressBase::Address(a) => a,
            base => self.address(base, &[], PlaceTy::Declared(id), n),
        };
        if !self.e.runs_code(id) {
            self.inst(
                Inst::Drop {
                    address,
                    ty: id,
                    fail: None,
                },
                n,
            );
            if let Some(storage) = refund {
                self.inst(Inst::FrameRefund { storage }, n);
            }
            return;
        }
        self.may_admit_drop(id, n);
        if !self.live() {
            return;
        }
        let fail = if self.failing {
            self.new_block(&[])
        } else {
            self.drop_failure(refund, n)
        };
        self.inst(
            Inst::Drop {
                address,
                ty: id,
                fail: Some(fail),
            },
            n,
        );
        if self.failing {
            self.jump(fail, &[], n);
            self.start(fail);
        }
        if let Some(storage) = refund {
            self.inst(Inst::FrameRefund { storage }, n);
        }
    }
    pub(super) fn emit_truncate(
        &mut self,
        carrier: AddressId,
        to: ValueId,
        elem: TypeId,
        n: NodeId,
    ) {
        if !self.e.runs_code(elem) {
            self.inst(
                Inst::SeqTruncate {
                    carrier,
                    to,
                    ty: elem,
                    fail: None,
                },
                n,
            );
            return;
        }
        self.may_admit_drop(elem, n);
        if !self.live() {
            return;
        }
        let fail = if self.failing {
            self.new_block(&[])
        } else {
            self.drop_failure(None, n)
        };
        self.inst(
            Inst::SeqTruncate {
                carrier,
                to,
                ty: elem,
                fail: Some(fail),
            },
            n,
        );
        if self.failing {
            self.jump(fail, &[], n);
            self.start(fail);
        }
    }
    fn drop_failure(&mut self, refund: Option<AddressId>, n: NodeId) -> BlockId {
        let edge = self.edge.unwrap_or(Edge {
            from: self.owners.len(),
            keep: None,
            cleanup: EdgeCleanup::Unwind,
            scopes: self.patterns_len(),
            pending: None,
            retained: PoolRange::EMPTY,
        });
        let blk = self.new_block(&[]);
        self.side(blk, |cx| {
            let saved = std::mem::replace(&mut cx.failing, true);
            if let Some(storage) = refund {
                cx.inst(Inst::FrameRefund { storage }, n);
            }
            if let Some((base, id)) = edge.pending {
                cx.emit_drop(base, id, n);
            }
            let (skip_slots, held_temps) = match edge.cleanup {
                EdgeCleanup::Unwind => (false, None),
                EdgeCleanup::EndOwners { temps } => (temps, Some(temps)),
                EdgeCleanup::Temporaries => (true, None),
            };
            let done = |cx: &Self, i: usize| match cx.owners[i] {
                Owner::Temp(t) if Some(t.value) == edge.keep => edge.pending.is_some(),
                Owner::Slot(_) if skip_slots => false,
                Owner::Temp(t) if held_temps.is_some_and(|temps| cx.temporary_held(t, temps)) => {
                    false
                }
                _ if edge.retained.get(&cx.retained_owners).unwrap().contains(&i) => false,
                Owner::Drain { .. } | Owner::Pop { .. } => {
                    i > edge.from && !matches!(edge.cleanup, EdgeCleanup::Temporaries)
                }
                _ => i >= edge.from,
            };
            let mut top = cx.owners.len();
            for s in (0..edge.scopes).rev() {
                let at = cx.scope_owners(s).min(top);
                for i in (at..top).rev() {
                    if !done(cx, i) {
                        cx.clean(cx.owners[i], n);
                    }
                }
                top = at;
                cx.pattern_scope_exits_one(s, n);
            }
            for i in (0..top).rev() {
                if !done(cx, i) {
                    cx.clean(cx.owners[i], n);
                }
            }
            cx.end(Terminator::Propagate, Some(n));
            cx.failing = saved;
        });
        blk
    }
    pub(super) fn drop_at(&mut self, address: AddressId, ty: TyId, n: NodeId) {
        if self.live()
            && let Some(id) = self.drop_id(ty)
        {
            self.emit_drop(AddressBase::Address(address), id, n);
        }
    }
    pub(super) fn drop_map_key(&mut self, address: AddressId, ty: TyId, n: NodeId) {
        if self.live()
            && let Some(id) = self.drop_id(ty)
        {
            self.inst(
                Inst::Drop {
                    address,
                    ty: id,
                    fail: None,
                },
                n,
            );
        }
    }
    pub(super) fn drop_field(&mut self, value: Option<ValueId>, ty: TyId, n: NodeId) {
        if let (Some(value), true) = (value, self.live())
            && let Some(id) = self.drop_id(ty)
        {
            self.emit_drop(AddressBase::Value(value), id, n);
        }
    }

    pub(super) fn end_owners(
        &mut self,
        mark: usize,
        keep: Option<ValueId>,
        temps: bool,
        n: NodeId,
    ) {
        if self.owners.len() != mark {
            self.end_reached_owners::<false>(mark, keep, temps, 0, n);
        }
    }
    pub(super) fn end_reached_owners<const REACHED: bool>(
        &mut self,
        mark: usize,
        keep: Option<ValueId>,
        temps: bool,
        reach: anchors::Fact,
        n: NodeId,
    ) {
        crate::cost_scope!("phase", "cleanup emission");
        if self.owners.len() == mark {
            return;
        }
        let mut kept = std::mem::take(&mut self.owner_buf);
        let retained_start = self.retained_owners.len();
        let retained = if REACHED {
            self.retain_anchor_owners(reach);
            PoolRange::new(
                retained_start as u32,
                (self.retained_owners.len() - retained_start) as u32,
            )
        } else {
            PoolRange::EMPTY
        };
        let saved = self.edge;
        let pending = keep.and_then(|v| {
            let i = self.temp_index(Some(v))?;
            let Owner::Temp(t) = self.owners[i] else {
                return None;
            };
            (i >= mark && self.e.runs_code(t.id)).then_some((AddressBase::Value(v), t.id))
        });
        for i in (mark..self.owners.len()).rev() {
            let o = self.owners[i];
            match o {
                Owner::Temp(t) if Some(t.value) == keep && t.avail == Avail::Live => kept.push(o),
                Owner::Slot(_) if temps => kept.push(o),
                Owner::Temp(t) if self.temporary_held(t, temps) => kept.push(o),
                _ if REACHED && retained.get(&self.retained_owners).unwrap().contains(&i) => {
                    kept.push(o)
                }
                _ => {
                    self.edge = Some(Edge {
                        from: i,
                        keep,
                        cleanup: EdgeCleanup::EndOwners { temps },
                        scopes: self.patterns_len(),
                        pending,
                        retained,
                    });
                    self.clean(o, n);
                }
            }
        }
        self.edge = saved;
        self.owners.truncate(mark);
        self.owners.extend(kept.drain(..).rev());
        self.owner_buf = kept;
        if REACHED {
            self.retained_owners.truncate(retained_start);
        }
        self.changed();
    }
    pub(super) fn unwind(&mut self, owners: usize, scopes: usize, n: NodeId) {
        self.unwind_keeping(owners, scopes, PoolRange::EMPTY, n);
    }
    pub(super) fn unwind_keeping(
        &mut self,
        owners: usize,
        scopes: usize,
        retained: PoolRange<usize>,
        n: NodeId,
    ) {
        crate::cost_scope!("phase", "cleanup emission");
        if !self.live() {
            return;
        }
        let saved = self.edge;
        let pending = self.pending.take();
        let mut top = self.owners.len();
        for s in (scopes..self.patterns_len()).rev() {
            let at = self.scope_owners(s).max(owners).min(top);
            for i in (at..top).rev() {
                if retained.get(&self.retained_owners).unwrap().contains(&i) {
                    continue;
                }
                self.edge = Some(Edge {
                    from: i,
                    keep: None,
                    cleanup: EdgeCleanup::Unwind,
                    scopes: s + 1,
                    pending,
                    retained,
                });
                self.clean(self.owners[i], n);
            }
            top = at;
            self.pattern_scope_exits_one(s, n);
        }
        for i in (owners..top).rev() {
            if retained.get(&self.retained_owners).unwrap().contains(&i) {
                continue;
            }
            self.edge = Some(Edge {
                from: i,
                keep: None,
                cleanup: EdgeCleanup::Unwind,
                scopes,
                pending,
                retained,
            });
            self.clean(self.owners[i], n);
        }
        self.edge = saved;
    }
    pub(super) fn fail_to(&mut self, n: NodeId) -> Option<BlockId> {
        crate::cost_scope!("phase", "cleanup emission");
        if !self.live() {
            return None;
        }
        let state = (self.epoch, self.owners.len(), self.patterns_len());
        if let Some((s, b)) = self.fail_cache
            && s == state
        {
            return Some(b);
        }
        let any = self.owners.iter().any(|&o| match o {
            Owner::Slot(s) => matches!(self.var(s).avail, Avail::Live | Avail::Maybe),
            Owner::Temp(t) => matches!(t.avail, Avail::Live | Avail::Maybe),
            Owner::Drain { .. } | Owner::Pop { .. } | Owner::Free { .. } => true,
        });
        if !any && !self.open_scopes() {
            return None;
        }
        let blk = self.new_block(&[]);
        self.side(blk, |cx| {
            let saved = std::mem::replace(&mut cx.failing, true);
            cx.unwind(0, 0, n);
            cx.failing = saved;
            cx.end(Terminator::Propagate, Some(n));
        });
        self.fail_cache = Some((state, blk));
        Some(blk)
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn temp_live(&self, i: usize) -> bool {
        matches!(self.owners[i], Owner::Temp(t) if t.avail == Avail::Live)
    }
    pub(super) fn side(&mut self, blk: BlockId, f: impl FnOnce(&mut Self)) {
        if !self.live() {
            return;
        }
        let cur = self.cur.take();
        let (insts, anchors) = std::mem::take(&mut self.side_buffers);
        let open = std::mem::replace(&mut self.open, insts);
        let open_anchors = std::mem::replace(&mut self.open_anchors, anchors);
        self.start(blk);
        f(self);
        self.cur = cur;
        self.open.clear();
        self.open_anchors.clear();
        self.side_buffers = (
            std::mem::replace(&mut self.open, open),
            std::mem::replace(&mut self.open_anchors, open_anchors),
        );
    }
    pub(super) fn clean_temps(&mut self, mark: usize, n: NodeId) {
        let saved = self.edge;
        for i in (mark..self.owners.len()).rev() {
            if let o @ (Owner::Temp(_)
            | Owner::Free {
                constant_only: Some(_),
                ..
            }) = self.owners[i]
            {
                self.edge = Some(Edge {
                    from: i,
                    keep: None,
                    cleanup: EdgeCleanup::Temporaries,
                    scopes: self.patterns_len(),
                    pending: None,
                    retained: PoolRange::EMPTY,
                });
                self.clean(o, n);
            }
        }
        self.edge = saved;
    }
}
