use super::*;

use hirsel_core_layout::{FRAME_LIST_BYTES, FRAME_LIST_LINK_BYTES};

fn frame_field_is_plain(m: &Module, field: &hirsel_core_layout::FieldTy, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    match field {
        hirsel_core_layout::FieldTy::Scalar(_) | hirsel_core_layout::FieldTy::Vector(_) => true,
        hirsel_core_layout::FieldTy::Array(inner, _) => frame_field_is_plain(m, inner, depth + 1),
        hirsel_core_layout::FieldTy::Inline(id) => frame_row_is_plain(m, TypeId(id.0), depth + 1),
        _ => false,
    }
}

fn frame_row_is_plain(m: &Module, id: TypeId, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    let Some(shape) = m.types.get(id.index()) else {
        return false;
    };
    if !matches!(
        shape.repr,
        hirsel_core_layout::Repr::Own | hirsel_core_layout::Repr::Scoped
    ) {
        return false;
    }
    match &shape.body {
        hirsel_core_layout::Body::Record(fields) => fields
            .iter()
            .all(|f| frame_field_is_plain(m, &f.ty, depth + 1)),
        hirsel_core_layout::Body::Variant(cases) => cases.iter().all(|c| {
            c.fields
                .iter()
                .all(|f| frame_field_is_plain(m, &f.ty, depth + 1))
        }),
    }
}

const IN_PLACE: [&str; 6] = [
    "list.push",
    "list.pop",
    "list.set",
    "list.swap",
    "list.clear",
    "list.reserve",
];

#[derive(Clone, Copy)]
pub(super) struct FrameList {
    pub bytes: AddressId,
    pub item: TyId,
    pub lent: bool,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    fn is_list_new(&self, value: NodeId) -> bool {
        self.kind(value) == NodeKind::Call
            && self.kids(value).len() == 1
            && self
                .named_callee(self.kids(value)[0])
                .is_some_and(|f| self.p.fns[f].path.is_core("list.new"))
    }
    fn frame_candidates(&self) -> HashMap<u32, bool> {
        let tree = self.item.tree;
        let nodes = self.item.range.nodes.clone();
        let start = nodes.start;
        let mut parent = vec![u32::MAX; (nodes.end - start) as usize];
        let mut lets = Vec::new();
        for id in nodes {
            let n = NodeId(id);
            match tree.node(n).kind {
                NodeKind::Bound => return HashMap::default(),
                NodeKind::LetMut => lets.push(n),
                _ => {}
            }
            for k in tree.children(n) {
                if let Some(p) = parent.get_mut(k.0.wrapping_sub(start) as usize) {
                    *p = id;
                }
            }
        }
        let up = |n: NodeId| {
            parent
                .get(n.0.wrapping_sub(start) as usize)
                .filter(|&&p| p != u32::MAX)
                .map(|&p| NodeId(p))
        };
        let enclosing = |mut n: NodeId, kinds: &[NodeKind]| {
            while let Some(p) = up(n) {
                if kinds.contains(&self.kind(p)) {
                    return Some(p);
                }
                n = p;
            }
            None
        };
        let in_closure = |n| enclosing(n, &[NodeKind::Closure, NodeKind::ScopedClosure]).is_some();
        let enclosing_loop = |n| {
            enclosing(
                n,
                &[
                    NodeKind::Loop,
                    NodeKind::While,
                    NodeKind::For,
                    NodeKind::ForTake,
                ],
            )
        };
        let dynamic_loop = |n| {
            if self.kind(n) != NodeKind::For {
                return true;
            }
            let mut source = self.kids(n)[1];
            while self.kind(source) == NodeKind::Group {
                source = self.kids(source)[0];
            }
            !(self.kind(source) == NodeKind::Binary
                && matches!(self.token_text(source), ".." | "..=")
                && self
                    .kids(source)
                    .iter()
                    .all(|&n| self.token_kind(n) == Some(TokenKind::Integer)))
        };
        let mut found = HashMap::default();
        for s in lets {
            let kids = self.kids(s);
            if self.kind(kids[0]) == NodeKind::BindPattern
                && let Some(b) = self.binder(kids[0])
                && kids.len() > 1
                && self.is_list_new(kids[kids.len() - 1])
                && !in_closure(s)
            {
                found.insert(b, false);
            }
        }
        if found.is_empty() {
            return found;
        }
        let info = &self.p.items[self.at.module as usize][self.at.item as usize];
        let mut stack_ops = HashMap::default();
        let mut backing = |b: u32, u: NodeId| {
            let p = up(u)?;
            let kids = self.kids(p);
            match self.kind(p) {
                NodeKind::Index if kids[0] == u => Some(false),
                NodeKind::Call if kids[0] != u => {
                    let Target::Definition(id) = self.call_target(kids[0])? else {
                        return None;
                    };
                    let Some(Def::Fn(f)) = self.p.by_definition[id.0 as usize] else {
                        return None;
                    };
                    let arg = kids[1..].iter().position(|&arg| arg == u)?;
                    let param = self.p.fns[f as usize].params.get(arg)?;
                    (param.mode == Mode::View && !param.bytes).then_some(false)
                }
                NodeKind::For if kids[1] == u => Some(false),
                NodeKind::Unary => match self.token_text(p) {
                    "view" => Some(false),
                    "mut" => {
                        let c = up(p)?;
                        if self.kind(c) != NodeKind::Call {
                            return None;
                        }
                        let args = self.kids(c);
                        if args.get(1) == Some(&p)
                            && let Some(f) = self.named_callee(args[0])
                        {
                            let callee = &self.p.fns[f];
                            let path = &callee.path;
                            if callee.body.is_none() {
                                if path.is_core("list.fill")
                                    || (path.is_core("list.append") && enclosing_loop(c).is_some())
                                {
                                    return None;
                                }
                                let push = path.is_core("list.push");
                                if (push || path.is_core("list.pop"))
                                    && let Some(loop_node) = enclosing_loop(c)
                                    && dynamic_loop(loop_node)
                                    && info.resolution.binders[b as usize].site.span.start
                                        < tree.node(loop_node).origin.span.start
                                    && stack_ops
                                        .insert((b, loop_node), push)
                                        .is_some_and(|earlier| earlier != push)
                                {
                                    return None;
                                }
                                if IN_PLACE.iter().any(|op| path.is_core(op))
                                    || path.is_core("list.append")
                                    || path.is_core("list.put_word_le")
                                    || path.is_core("list.put_word_be")
                                {
                                    return Some(false);
                                }
                            }
                        }
                        (args[0] != p).then_some(true)
                    }
                    _ => None,
                },
                _ => None,
            }
        };
        for name in &info.resolution.names {
            if let Target::Binder(b) = name.target
                && let Some(lent) = found.get_mut(&b)
            {
                if name.projections.start == name.projections.end
                    && !in_closure(name.node)
                    && let Some(loaned) = backing(b, name.node)
                {
                    *lent |= loaned;
                } else {
                    found.remove(&b);
                }
            }
        }
        found
    }

    pub(super) fn frame_binder(&mut self, b: u32, value: NodeId) -> Option<bool> {
        if !self.is_list_new(value) {
            return None;
        }
        if self.frame_binders.is_none() {
            self.frame_binders = Some(self.frame_candidates());
        }
        self.frame_binders.as_ref()?.get(&b).copied()
    }

    pub(super) fn begin_frame_list(&mut self, ty: TyId, address: AddressId, lent: bool, n: NodeId) {
        let TyKind::Adt(d, args) = self.t.kind(ty) else {
            return;
        };
        if self.p.decls[d.index()].role != Some(Role::List) {
            return;
        }
        let item = args[0];
        let plain = match self.rep(item) {
            Ok(Rep::Scalar(Ty::Scalar(_) | Ty::Vector(_))) => true,
            Ok(Rep::Place(id)) if !self.e.generic_names.contains_key(&id) => {
                self.e.size(id) != 0 && frame_row_is_plain(&self.e.module, id, 0)
            }
            _ => false,
        };
        if !plain || self.drop_id(item).is_some() {
            return;
        }
        let AddressBase::Slot(slot) = self.b.addresses[address.index()].base else {
            return;
        };
        let size = FRAME_LIST_BYTES + if lent { FRAME_LIST_LINK_BYTES } else { 0 };
        let words = self.t.mk(TyKind::Array(scalar(Scalar::U64), size / 8));
        let Some(row) = self.place_row(words, "frame list bytes without a place", n) else {
            return;
        };
        let bytes = self.entry_slot(PlaceTy::Declared(row), n);
        self.frame_slots
            .insert(slot, FrameList { bytes, item, lent });
    }

    pub(super) fn frame_list(&self, header: ValueId) -> Option<FrameList> {
        if self.frame_slots.is_empty() {
            return None;
        }
        let chain = self.place_chain(header);
        match chain.root {
            AddressBase::Slot(s) if chain.steps.is_empty() => self.frame_slots.get(&s).copied(),
            _ => None,
        }
    }

    pub(super) fn frame_list_at(&self, address: AddressId) -> Option<FrameList> {
        match self.b.addresses[address.index()].base {
            AddressBase::Slot(s) if self.b.addresses[address.index()].steps.len == 0 => {
                self.frame_slots.get(&s).copied()
            }
            _ => None,
        }
    }

    pub(super) fn frame_admit(
        &mut self,
        storage: AddressId,
        charge: ValueId,
        overflow: Option<ValueId>,
        replace: bool,
        n: NodeId,
    ) -> (ValueId, ValueId) {
        let admitted = self.value(Ty::Scalar(Scalar::Bool));
        let available = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::FrameAdmit {
                storage,
                admitted,
                available,
                charge,
                overflow,
                replace,
            },
            n,
        );
        (admitted, available)
    }

    pub(super) fn frame_active(&mut self, storage: AddressId, n: NodeId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(Inst::FrameActive { storage, result }, n);
        result
    }

    pub(super) fn drop_frame_list(
        &mut self,
        f: FrameList,
        address: AddressId,
        id: TypeId,
        n: NodeId,
    ) {
        if f.lent {
            self.emit_drop(AddressBase::Address(address), id, n);
            return;
        }
        let (refund, heap, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        let framed = self.frame_active(f.bytes, n);
        self.list_branch(framed, refund, heap, n);
        self.start(refund);
        self.inst(Inst::FrameRefund { storage: f.bytes }, n);
        self.jump(done, &[], n);
        self.start(heap);
        self.emit_drop(AddressBase::Address(address), id, n);
        self.jump(done, &[], n);
        self.start(done);
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn frame_growth(
        &mut self,
        f: FrameList,
        header: ValueId,
        carrier: TypeId,
        plan: &super::lists::ListPlan,
        [new_cap, len, moved]: [ValueId; 3],
        owned: ValueId,
        [like, current]: [BlockId; 2],
        success: BlockId,
        error: BlockId,
        n: NodeId,
    ) -> Option<()> {
        let frame = self.pointer(f.bytes, n);
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        let storage_ty = self.b.values[data.index()];
        let field = self.edge_field(f.item, n)?;
        let room = self.layout_word(LayoutQuery::FrameCapacity(field), n);
        let fits = self.list_compare(CompareOp::Le, new_cap, room, n);
        let null = self.konst(storage_ty, 0, n)?;
        let header_addr = self.address(
            AddressBase::Value(header),
            &[],
            PlaceTy::Declared(carrier),
            n,
        );
        let [unowned, first] = [(); 2].map(|_| self.new_block(&[]));
        let inside = if f.lent {
            None
        } else {
            let [inside, heap] = [(); 2].map(|_| self.new_block(&[]));
            let framed = self.frame_active(f.bytes, n);
            self.list_branch(framed, inside, heap, n);
            self.start(heap);
            Some(inside)
        };
        self.list_branch(owned, like, unowned, n);
        self.start(unowned);
        self.list_branch(fits, first, current, n);
        self.start(first);
        let (lent_block, ok, available) = if f.lent {
            let (block, available) = self.list_allocate(plan, AllocPlace::LentFrame(f.bytes), n);
            (
                Some(block),
                self.list_compare(CompareOp::Ne, block, null, n),
                available,
            )
        } else {
            let (ok, available) =
                self.frame_admit(f.bytes, plan.charge, Some(plan.overflow), false, n);
            (None, ok, available)
        };
        let (copy, refused) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(ok, copy, refused, n);
        self.start(refused);
        self.jump(error, &[plan.charge, available], n);
        self.start(copy);
        let fits_new = self.list_compare(CompareOp::Le, len, new_cap, n);
        self.require_invariant(fits_new, n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let new_c = self.new_slot(PlaceTy::Declared(carrier), n);
        let kind = match lent_block {
            Some(block) => hirsel_core_ir::CarrierKind::Block {
                block,
                len,
                capacity: new_cap,
            },
            None => hirsel_core_ir::CarrierKind::Frame {
                storage: f.bytes,
                len,
                capacity: new_cap,
            },
        };
        self.inst(Inst::Carrier { to: new_c, kind }, n);
        let nonempty = self.list_compare(CompareOp::Ne, len, zero, n);
        let (fill, commit) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(nonempty, fill, commit, n);
        self.start(fill);
        if let Some(elem_place) = self.rep_at(f.item, n)?.stored() {
            let from = self.carrier_deref_index(header, carrier, zero, elem_place, n);
            let to = self.address(
                AddressBase::Address(new_c),
                &[Step::Deref, Step::Index(zero)],
                elem_place,
                n,
            );
            self.inst(
                Inst::Copy {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Elements(len),
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        self.jump(commit, &[], n);
        self.start(commit);
        self.move_carrier(header_addr, new_c, n);
        self.jump(success, &[], n);
        let Some(inside) = inside else {
            return Some(());
        };
        let [regrow, spill] = [(); 2].map(|_| self.new_block(&[]));
        self.start(inside);
        self.list_branch(fits, regrow, spill, n);
        self.start(regrow);
        let (ok, available) = self.frame_admit(f.bytes, plan.charge, Some(plan.overflow), true, n);
        let (grown, refused) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(ok, grown, refused, n);
        self.start(refused);
        self.jump(error, &[plan.charge, available], n);
        self.start(grown);
        let fits_regrow = self.list_compare(CompareOp::Le, len, new_cap, n);
        self.require_invariant(fits_regrow, n);
        self.inst(
            Inst::Carrier {
                to: header_addr,
                kind: hirsel_core_ir::CarrierKind::Frame {
                    storage: f.bytes,
                    len,
                    capacity: new_cap,
                },
            },
            n,
        );
        self.jump(success, &[], n);
        self.start(spill);
        let (block, available) = self.list_allocate(plan, AllocPlace::Current, n);
        let ok = self.list_compare(CompareOp::Ne, block, null, n);
        let (moved_out, refused) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(ok, moved_out, refused, n);
        self.start(refused);
        self.jump(error, &[plan.charge, available], n);
        self.start(moved_out);
        let fits_spill = self.list_compare(CompareOp::Le, len, new_cap, n);
        self.require_invariant(fits_spill, n);
        let spill_zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let new_c = self.new_slot(PlaceTy::Declared(carrier), n);
        self.inst(
            Inst::Carrier {
                to: new_c,
                kind: hirsel_core_ir::CarrierKind::Block {
                    block,
                    len,
                    capacity: new_cap,
                },
            },
            n,
        );
        let spill_nonempty = self.list_compare(CompareOp::Ne, len, spill_zero, n);
        let (spill_copy, spill_commit) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(spill_nonempty, spill_copy, spill_commit, n);
        self.start(spill_copy);
        if let Some(elem_place) = self.rep_at(f.item, n)?.stored() {
            let from = self.carrier_deref_index(header, carrier, spill_zero, elem_place, n);
            let to = self.address(
                AddressBase::Address(new_c),
                &[Step::Deref, Step::Index(spill_zero)],
                elem_place,
                n,
            );
            self.inst(
                Inst::Copy {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Elements(len),
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        self.jump(spill_commit, &[], n);
        self.start(spill_commit);
        self.move_carrier(header_addr, new_c, n);
        self.inst(Inst::FrameRefund { storage: f.bytes }, n);
        self.jump(success, &[], n);
        let _ = (frame, moved);
        Some(())
    }

    pub(super) fn move_carrier(&mut self, to: AddressId, from: AddressId, n: NodeId) {
        self.inst(
            Inst::Copy {
                to,
                from,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: Transfer::Move,
            },
            n,
        );
    }
}
